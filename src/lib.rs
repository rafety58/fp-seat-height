use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use pengvin_mod::input::{
    PAD_DPAD_DOWN, PAD_DPAD_LEFT, PAD_DPAD_RIGHT, PAD_DPAD_UP, PAD_RIGHT_SHOULDER, PAD_RIGHT_THUMB,
    Pad, VK_END, VK_HOME, VK_NEXT, VK_PRIOR, VK_RMENU,
};
use pengvin_mod::{Host, LogLevel, NativeMod, declare_mod};

const EXPECTED_IMAGE_SIZE: u32 = 0x0b06_d000;

const UPDATE_RVA: usize = 0x020b_7ac0;
const UPDATE_VTABLE_SLOT_RVA: usize = 0x065b_88c8;
const CAMERA_VTABLE_RVA: usize = 0x065b_5f10;

const VERSION_SIGNATURE_RVA: usize = 0x0420_c5a1;
const VERSION_SIGNATURE: [u8; 5] = [0xe8, 0xca, 0x09, 0xdb, 0xfc];

const LOCAL_PLAYER_RVA: usize = 0x0ab5_6e38;
const PED_COMP_STRIDE_RVA: usize = 0x0abb_eecc;
const PED_COMP_MAP_RVA: usize = 0x0abb_eed8;
const PED_COMP_POOLS_RVA: usize = 0x0abb_eee8;

const PED_COMP_VEHICLE: usize = 0x47;
const PED_IN_VEHICLE_BIT: u32 = 0x20;

// Build 1.0.2.1: resolves the archetype index to its model-info record.
const MODEL_INFO_LOOKUP_RVA: usize = 0x04e9_29d0;
const MAX_PROFILE_FILE_SIZE: u64 = 1_048_576;

const CAMERA_FROM_ANCHOR: usize = 0x920;
const ANCHOR_CURRENT_POS: usize = 0x10;
const ANCHOR_TARGET_POS: usize = 0x60;
const PACKED_SECTOR_SIZE: f32 = 32.0;

static HOST: OnceLock<Host> = OnceLock::new();
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static HEIGHT_BITS: AtomicU32 = AtomicU32::new(0.0_f32.to_bits());
static FORWARD_BITS: AtomicU32 = AtomicU32::new(0.0_f32.to_bits());

static CURRENT_MODEL: AtomicU64 = AtomicU64::new(0);
static LAST_VEHICLE: AtomicUsize = AtomicUsize::new(0);

static PROFILES: OnceLock<Mutex<HashMap<u64, VehicleProfile>>> = OnceLock::new();
static PROFILE_PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy, Default)]
struct VehicleProfile {
    height: f32,
    forward: f32,
}

static HOOK_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);

struct FpSeatHeight {
    host: Host,
    right_alt_down: AtomicBool,
    gamepad_buttons: Mutex<HashMap<u32, u32>>,
}

impl NativeMod for FpSeatHeight {
    const HAS_KEY_LISTENER: bool = true;
    const HAS_GAMEPAD_LISTENER: bool = true;

    fn init(host: Host) -> Result<Self, String> {
        validate_title(host)?;

        let data_dir = PathBuf::from(host.data_dir());
        if data_dir.as_os_str().is_empty() {
            return Err("PengVIn supplied an empty mod data directory.".to_owned());
        }

        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Could not create mod data directory: {e}"))?;

        let profile_path = data_dir.join("vehicle_profiles.txt");
        let profiles = load_profiles(&profile_path);
        let profile_count = profiles.len();

        PROFILE_PATH
            .set(profile_path)
            .map_err(|_| "Profile path was already initialized.".to_owned())?;

        PROFILES
            .set(Mutex::new(profiles))
            .map_err(|_| "Vehicle profiles were already initialized.".to_owned())?;

        HOST.set(host)
            .map_err(|_| "FP Seat Height initialized more than once".to_owned())?;

        host.log(
            LogLevel::Info,
            &format!("FP Seat Height initialized; loaded {profile_count} vehicle profiles."),
        );

        Ok(Self {
            host,
            right_alt_down: AtomicBool::new(false),
            gamepad_buttons: Mutex::new(HashMap::new()),
        })
    }

    fn tick(&self, _frame: u32, _dt: f64, player_ready: bool) {
        if player_ready && !HOOK_ATTEMPTED.swap(true, Ordering::AcqRel) {
            self.install_hook();
        }

        let vehicle = if player_ready {
            player_vehicle(self.host).unwrap_or(0)
        } else {
            0
        };

        let previous_vehicle = LAST_VEHICLE.swap(vehicle, Ordering::AcqRel);
        let current_model = CURRENT_MODEL.load(Ordering::Acquire);

        let model = if vehicle == 0 {
            0
        } else if vehicle != previous_vehicle || current_model == 0 {
            vehicle_model_hash(self.host, vehicle).unwrap_or(0)
        } else {
            current_model
        };

        let previous_model = CURRENT_MODEL.swap(model, Ordering::AcqRel);

        if model != previous_model {
            let profile = profile_for_model(model);

            HEIGHT_BITS.store(profile.height.to_bits(), Ordering::Release);
            FORWARD_BITS.store(profile.forward.to_bits(), Ordering::Release);

            if model != 0 {
                let message = format!(
                    "Vehicle profile: height {:+.2} m | forward {:+.2} m",
                    profile.height, profile.forward
                );
                self.host.toast(&message, 1800);
            }
        }
    }

    fn on_key(&self, vk: u8, down: bool, _repeats: u16, _modifiers: u8) -> bool {
        // Track Right Alt itself, not generic Alt.
        if vk == VK_RMENU {
            self.right_alt_down.store(down, Ordering::Release);
            return false;
        }

        if !self.right_alt_down.load(Ordering::Acquire) {
            return false;
        }

        let (height_step, forward_step) = match vk {
            VK_PRIOR => (0.01_f32, 0.0_f32),
            VK_NEXT => (-0.01_f32, 0.0_f32),
            VK_HOME => (0.0_f32, 0.01_f32),
            VK_END => (0.0_f32, -0.01_f32),
            _ => return false,
        };

        if !down {
            return true;
        }

        self.adjust_profile(height_step, forward_step);
        true
    }

    fn on_gamepad(&self, slot: u32, connected: bool, pad: &mut Pad) -> u32 {
        if !connected {
            self.gamepad_buttons
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&slot);
            return 0;
        }

        let buttons = pad.buttons;
        let previous = {
            let mut states = self
                .gamepad_buttons
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            states.insert(slot, buttons).unwrap_or(0)
        };

        const MODIFIER_MASK: u32 = PAD_RIGHT_SHOULDER | PAD_RIGHT_THUMB;
        const DPAD_MASK: u32 = PAD_DPAD_UP | PAD_DPAD_DOWN | PAD_DPAD_LEFT | PAD_DPAD_RIGHT;

        if buttons & MODIFIER_MASK != MODIFIER_MASK {
            return 0;
        }

        let newly_pressed = buttons & !previous & DPAD_MASK;

        let height_step = if newly_pressed & PAD_DPAD_UP != 0 && newly_pressed & PAD_DPAD_DOWN == 0
        {
            0.01_f32
        } else if newly_pressed & PAD_DPAD_DOWN != 0 && newly_pressed & PAD_DPAD_UP == 0 {
            -0.01_f32
        } else {
            0.0_f32
        };

        let forward_step =
            if newly_pressed & PAD_DPAD_RIGHT != 0 && newly_pressed & PAD_DPAD_LEFT == 0 {
                0.01_f32
            } else if newly_pressed & PAD_DPAD_LEFT != 0 && newly_pressed & PAD_DPAD_RIGHT == 0 {
                -0.01_f32
            } else {
                0.0_f32
            };

        if height_step != 0.0 || forward_step != 0.0 {
            self.adjust_profile(height_step, forward_step);
        }

        MODIFIER_MASK | (buttons & DPAD_MASK)
    }

    fn shutdown(&self) {
        // Restore the original vtable entry if this mod is being unloaded.
        if HOOK_INSTALLED.swap(false, Ordering::AcqRel) {
            let slot = self.host.title_base() + UPDATE_VTABLE_SLOT_RVA;
            let replacement = (anchor_update as *const () as usize as u64).to_ne_bytes();
            let original = (ORIGINAL.load(Ordering::Acquire) as u64).to_ne_bytes();

            let restored = unsafe {
                self.host
                    .memory_ext()
                    .patch_live(slot, Some(&replacement), &original)
            };

            if restored {
                ORIGINAL.store(0, Ordering::Release);
                self.host.log(
                    LogLevel::Info,
                    "FP Seat Height restored the camera vtable entry.",
                );
            } else {
                self.host.log(
                    LogLevel::Error,
                    "FP Seat Height could not restore its camera vtable entry.",
                );
            }
        }
    }
}

impl FpSeatHeight {
    fn install_hook(&self) {
        let base = self.host.title_base();
        let target = base + UPDATE_RVA;
        let slot = base + UPDATE_VTABLE_SLOT_RVA;

        let Some(current_target) = read_val::<u64>(self.host, slot) else {
            self.log_error("Could not read the camera updater vtable slot.");
            return;
        };

        if current_target != target as u64 {
            self.log_error("Camera updater vtable entry did not match the expected function.");
            return;
        }

        ORIGINAL.store(current_target as usize, Ordering::Release);

        let replacement = (anchor_update as *const () as usize as u64).to_ne_bytes();
        let expected = current_target.to_ne_bytes();

        let installed = unsafe {
            self.host
                .memory_ext()
                .patch_live(slot, Some(&expected), &replacement)
        };

        if installed {
            HOOK_INSTALLED.store(true, Ordering::Release);
            self.host.log(
                LogLevel::Info,
                "FP Seat Height installed its first-person camera hook.",
            );
        } else {
            ORIGINAL.store(0, Ordering::Release);
            self.log_error("Could not patch the first-person camera vtable entry.");
        }
    }

    fn log_error(&self, message: &str) {
        self.host.log(LogLevel::Error, message);
    }

    fn adjust_profile(&self, height_step: f32, forward_step: f32) {
        let model = CURRENT_MODEL.load(Ordering::Acquire);
        if model == 0 {
            self.host
                .toast("Enter a vehicle to adjust its seat profile.", 1500);
            return;
        }

        if height_step != 0.0 {
            let current = f32::from_bits(HEIGHT_BITS.load(Ordering::Acquire));
            let next = (current + height_step).clamp(-0.30, 0.30);
            HEIGHT_BITS.store(next.to_bits(), Ordering::Release);
        }

        if forward_step != 0.0 {
            let current = f32::from_bits(FORWARD_BITS.load(Ordering::Acquire));
            let next = (current + forward_step).clamp(-0.30, 0.30);
            FORWARD_BITS.store(next.to_bits(), Ordering::Release);
        }

        let height = f32::from_bits(HEIGHT_BITS.load(Ordering::Acquire));
        let forward = f32::from_bits(FORWARD_BITS.load(Ordering::Acquire));

        if let Err(error) = save_profile(model, VehicleProfile { height, forward }) {
            self.host.log(
                LogLevel::Error,
                &format!("Could not save vehicle profile: {error}"),
            );
        }

        let message = format!("Height: {:+.2} m | Forward: {:+.2} m", height, forward);
        self.host.toast(&message, 1500);
    }
}

fn validate_title(host: Host) -> Result<(), String> {
    let base = host.title_base();

    if base == 0 {
        return Err("Title base address is zero.".to_owned());
    }

    if host.title_image_size() != EXPECTED_IMAGE_SIZE {
        return Err(format!(
            "Unexpected image size: {:#x}",
            host.title_image_size()
        ));
    }

    let mut signature = [0u8; VERSION_SIGNATURE.len()];
    if !host
        .memory()
        .read(base + VERSION_SIGNATURE_RVA, &mut signature)
        || signature != VERSION_SIGNATURE
    {
        return Err("Game executable fingerprint did not match.".to_owned());
    }

    let expected_target = (base + UPDATE_RVA) as u64;
    let slot = base + UPDATE_VTABLE_SLOT_RVA;

    if read_val::<u64>(host, slot) != Some(expected_target) {
        return Err("Camera updater vtable target did not match.".to_owned());
    }

    Ok(())
}

type AnchorUpdateFn = unsafe extern "win64" fn(*mut u8);

unsafe extern "win64" fn anchor_update(component: *mut u8) {
    let original = ORIGINAL.load(Ordering::Acquire);
    if original == 0 {
        return;
    }

    let original_fn: AnchorUpdateFn = unsafe { std::mem::transmute(original) };

    // Let the game perform its normal camera update first.
    unsafe {
        original_fn(component);
    }

    if component.is_null() {
        return;
    }

    let height = f32::from_bits(HEIGHT_BITS.load(Ordering::Acquire));
    let forward_offset = f32::from_bits(FORWARD_BITS.load(Ordering::Acquire));

    if !height.is_finite()
        || !forward_offset.is_finite()
        || (height.abs() < 0.0001 && forward_offset.abs() < 0.0001)
    {
        return;
    }

    let Some(host) = HOST.get().copied() else {
        return;
    };

    let _ = catch_unwind(AssertUnwindSafe(|| {
        apply_height_offset(host, component as usize, height, forward_offset);
    }));
}

fn apply_height_offset(host: Host, component: usize, height: f32, forward_offset: f32) {
    let Some(camera) = component.checked_sub(CAMERA_FROM_ANCHOR) else {
        return;
    };

    if read_val::<u64>(host, camera) != Some((host.title_base() + CAMERA_VTABLE_RVA) as u64) {
        return;
    }

    let Some(vehicle) = player_vehicle(host) else {
        return;
    };

    let Some(forward) = read_vec3(host, vehicle + 0x50).and_then(Vec3::normalized) else {
        return;
    };

    let Some(up) = read_vec3(host, vehicle + 0x60).and_then(Vec3::normalized) else {
        return;
    };

    let delta = forward.scaled(forward_offset).add(up.scaled(height));

    let Some(current) = component.checked_add(ANCHOR_CURRENT_POS) else {
        return;
    };
    let Some(target) = component.checked_add(ANCHOR_TARGET_POS) else {
        return;
    };

    let Some(new_current) = shifted_packed_position(host, current, delta) else {
        return;
    };
    let Some(new_target) = shifted_packed_position(host, target, delta) else {
        return;
    };

    let memory = host.memory();

    if !unsafe { memory.write(current, &new_current) } {
        return;
    }

    let _ = unsafe { memory.write(target, &new_target) };
}

#[derive(Clone, Copy)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    fn normalized(self) -> Option<Self> {
        let length = (self.x * self.x + self.y * self.y + self.z * self.z).sqrt();

        if !length.is_finite() || length < 0.0001 {
            return None;
        }

        Some(Self {
            x: self.x / length,
            y: self.y / length,
            z: self.z / length,
        })
    }

    fn scaled(self, amount: f32) -> Self {
        Self {
            x: self.x * amount,
            y: self.y * amount,
            z: self.z * amount,
        }
    }

    fn add(self, other: Self) -> Self {
        Self {
            x: self.x + other.x,
            y: self.y + other.y,
            z: self.z + other.z,
        }
    }
}

fn read_val<T: Copy>(host: Host, address: usize) -> Option<T> {
    // SAFETY: callers use only plain integer and floating-point values.
    unsafe { host.memory().read_val::<T>(address) }
}

fn read_vec3(host: Host, address: usize) -> Option<Vec3> {
    let value = Vec3 {
        x: read_val::<f32>(host, address)?,
        y: read_val::<f32>(host, address.checked_add(4)?)?,
        z: read_val::<f32>(host, address.checked_add(8)?)?,
    };

    if value.x.is_finite() && value.y.is_finite() && value.z.is_finite() {
        Some(value)
    } else {
        None
    }
}

fn pointer_is_readable(host: Host, address: usize, length: usize) -> bool {
    address >= 0x10000
        && address.checked_add(length).is_some()
        && host.memory().is_readable(address, length)
}

fn load_profiles(path: &Path) -> HashMap<u64, VehicleProfile> {
    let mut profiles = HashMap::new();

    let Ok(metadata) = fs::metadata(path) else {
        return profiles;
    };

    if metadata.len() > MAX_PROFILE_FILE_SIZE {
        return profiles;
    }

    let Ok(contents) = fs::read_to_string(path) else {
        return profiles;
    };

    for line in contents.lines() {
        let mut fields = line.split_whitespace();

        let Some(hash_text) = fields.next() else {
            continue;
        };

        if hash_text.starts_with('#') {
            continue;
        }

        let Some(height_text) = fields.next() else {
            continue;
        };
        let Some(forward_text) = fields.next() else {
            continue;
        };

        let hash_text = hash_text
            .strip_prefix("0x")
            .or_else(|| hash_text.strip_prefix("0X"))
            .unwrap_or(hash_text);

        let Ok(model) = u64::from_str_radix(hash_text, 16) else {
            continue;
        };
        let Ok(height) = height_text.parse::<f32>() else {
            continue;
        };
        let Ok(forward) = forward_text.parse::<f32>() else {
            continue;
        };

        if model != 0
            && height.is_finite()
            && forward.is_finite()
            && height.abs() <= 0.30
            && forward.abs() <= 0.30
        {
            profiles.insert(model, VehicleProfile { height, forward });
        }
    }

    profiles
}

fn profile_for_model(model: u64) -> VehicleProfile {
    if model == 0 {
        return VehicleProfile::default();
    }

    let Some(profiles) = PROFILES.get() else {
        return VehicleProfile::default();
    };

    let profiles = profiles.lock().unwrap_or_else(|e| e.into_inner());
    profiles.get(&model).copied().unwrap_or_default()
}

fn save_profile(model: u64, profile: VehicleProfile) -> Result<(), String> {
    let path = PROFILE_PATH
        .get()
        .ok_or_else(|| "Profile path is unavailable.".to_owned())?;

    let profiles_lock = PROFILES
        .get()
        .ok_or_else(|| "Profile storage is unavailable.".to_owned())?;

    let mut profiles = profiles_lock.lock().unwrap_or_else(|e| e.into_inner());
    profiles.insert(model, profile);

    let save_result = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let temporary_path = path.with_extension("tmp");
        let file = File::create(&temporary_path)?;
        let mut writer = BufWriter::new(file);

        writeln!(writer, "# FP Seat Height vehicle profiles v1")?;
        writeln!(writer, "# model_hash_hex height_m forward_m")?;

        let mut entries: Vec<_> = profiles.iter().collect();
        entries.sort_unstable_by_key(|(hash, _)| **hash);

        for (hash, value) in entries {
            writeln!(
                writer,
                "{:016X} {:.4} {:.4}",
                *hash, value.height, value.forward
            )?;
        }

        writer.flush()?;
        writer.get_ref().sync_all()?;
        drop(writer);

        fs::rename(&temporary_path, path)?;
        Ok(())
    })();

    save_result.map_err(|e| e.to_string())
}

fn player_vehicle(host: Host) -> Option<usize> {
    let base = host.title_base();

    let player = read_val::<u64>(host, base.checked_add(LOCAL_PLAYER_RVA)?)? as usize;
    if !pointer_is_readable(host, player, 0xa0) {
        return None;
    }

    if read_val::<u8>(host, player.checked_add(0x30)?)? != 3 {
        return None;
    }

    let handle = read_val::<u32>(host, player.checked_add(0x9c)?)?;
    let component = ped_component(host, base, handle, PED_COMP_VEHICLE)?;

    let flags = read_val::<u32>(host, component.checked_add(0x10)?)?;
    if flags & PED_IN_VEHICLE_BIT == 0 {
        return None;
    }

    let raw_vehicle = read_val::<u64>(host, component.checked_add(0x898)?)?;
    let vehicle = (raw_vehicle as usize) & !0x0f;

    if !pointer_is_readable(host, vehicle, 0x80) {
        return None;
    }

    if read_val::<u8>(host, vehicle.checked_add(0x30)?)? != 2 {
        return None;
    }

    Some(vehicle)
}

fn vehicle_model_hash(host: Host, vehicle: usize) -> Option<u64> {
    // CEntity + 0x20 points to the model/archetype record.
    let model_record = read_val::<u64>(host, vehicle.checked_add(0x20)?)? as usize;

    if !pointer_is_readable(host, model_record, 0x60) {
        return None;
    }

    // The archetype index is stored at model record + 0x5C.
    let archetype_index = read_val::<u32>(host, model_record.checked_add(0x5c)?)?;

    if archetype_index == 0x003f_ffff {
        return None;
    }

    // Resolve the index to the model-info record using the game's own lookup.
    let lookup = host.title_base().checked_add(MODEL_INFO_LOOKUP_RVA)?;

    let model_info = unsafe {
        host.memory()
            .call_win64(lookup, &[u64::from(archetype_index)])
    }
    .ok()? as usize;

    if !pointer_is_readable(host, model_info, 0x68) {
        return None;
    }

    // CBaseModelInfo + 0x60 contains the 64-bit model hash.
    let hash = read_val::<u64>(host, model_info.checked_add(0x60)?)?;
    (hash != 0).then_some(hash)
}

fn ped_component(host: Host, base: usize, handle: u32, component_id: usize) -> Option<usize> {
    if handle & 0x003e_0000 != 0x0006_0000 {
        return None;
    }

    let entity_index = (handle & 0x0001_ffff) as usize;
    if entity_index == 0x1ffff {
        return None;
    }

    let stride = read_val::<u32>(host, base.checked_add(PED_COMP_STRIDE_RVA)?)? as usize;
    if stride == 0 || stride > 512 || component_id >= stride {
        return None;
    }

    let map = read_val::<u64>(host, base.checked_add(PED_COMP_MAP_RVA)?)? as usize;
    let pools = read_val::<u64>(host, base.checked_add(PED_COMP_POOLS_RVA)?)? as usize;

    let map_index = entity_index
        .checked_mul(stride)?
        .checked_add(component_id)?;
    let slot_address = map.checked_add(map_index.checked_mul(2)?)?;

    if !pointer_is_readable(host, slot_address, 2) {
        return None;
    }

    let slot = read_val::<u16>(host, slot_address)?;
    if slot == 0xffff {
        return None;
    }

    let pool_entry = pools.checked_add(component_id.checked_mul(16)?)?;
    if !pointer_is_readable(host, pool_entry, 16) {
        return None;
    }

    let pool_base = read_val::<u64>(host, pool_entry)? as usize;
    let element_size = usize::try_from(read_val::<u64>(host, pool_entry.checked_add(8)?)?).ok()?;

    if element_size == 0 || element_size > 0x40000 {
        return None;
    }

    let component = pool_base.checked_add((slot as usize).checked_mul(element_size)?)?;

    if !pointer_is_readable(host, component, 0x8a0) {
        return None;
    }

    Some(component)
}

// Adapted from reqlay/fp-drivecam packed-position handling; see LICENSE and README for attribution.
fn shifted_packed_position(host: Host, address: usize, delta: Vec3) -> Option<[u8; 16]> {
    let mut input = [0u8; 16];

    if !host.memory().read(address, &mut input) {
        return None;
    }

    let x = f32::from_ne_bytes(input[0..4].try_into().ok()?);
    let y = f32::from_ne_bytes(input[4..8].try_into().ok()?);
    let z = f32::from_ne_bytes(input[8..12].try_into().ok()?);

    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }

    let x = x + delta.x;
    let y = y + delta.y;
    let z = z + delta.z;

    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }

    // Convert X/Y back into local coordinates and 32-metre sectors.
    let qx = (x / PACKED_SECTOR_SIZE).trunc();
    let qy = (y / PACKED_SECTOR_SIZE).trunc();

    if qx < i16::MIN as f32 || qx > i16::MAX as f32 || qy < i16::MIN as f32 || qy > i16::MAX as f32
    {
        return None;
    }

    let local_x = x - qx * PACKED_SECTOR_SIZE;
    let local_y = y - qy * PACKED_SECTOR_SIZE;

    let old_sector_x = i16::from_ne_bytes([input[12], input[13]]);
    let old_sector_y = i16::from_ne_bytes([input[14], input[15]]);

    let new_sector_x = old_sector_x.wrapping_add(qx as i16);
    let new_sector_y = old_sector_y.wrapping_add(qy as i16);

    let mut output = [0u8; 16];
    output[0..4].copy_from_slice(&local_x.to_ne_bytes());
    output[4..8].copy_from_slice(&local_y.to_ne_bytes());
    output[8..12].copy_from_slice(&z.to_ne_bytes());
    output[12..14].copy_from_slice(&new_sector_x.to_ne_bytes());
    output[14..16].copy_from_slice(&new_sector_y.to_ne_bytes());

    Some(output)
}

declare_mod!(FpSeatHeight);
