# FP Seat Height

A native PengVIn mod for Grand Theft Auto VI that adjusts the first-person vehicle camera position.

## Attribution

Portions of FP Seat Height are adapted from fp-drivecam by reqlay (https://github.com/reqlay/fp-drivecam), used under the MIT License. Adapted portions include the camera-anchor layout and packed sector-position handling. FP Seat Height adds PengVIn integration, adjustable height and forward offsets, and persistent per-vehicle-model profiles.

## Features

- Raise or lower the camera in 1 cm increments.
- Move the camera forward or backward in 1 cm increments.
- Offsets are clamped to 30 cm in either direction.
- Saves and restores profiles by vehicle model hash.
- Checks the expected game executable fingerprint before installing its camera hook.

## Controls

Hold **Right Alt** while pressing:

| Key | Action |
|---|---|
| Page Up | Raise camera |
| Page Down | Lower camera |
| Home | Move camera forward |
| End | Move camera backward |

Each press changes the corresponding offset by 0.01 metres.

### Controller

Hold **RB (Right Shoulder) + RSB (Right Stick Button)**, then tap a D-pad direction:

| Combination | Action |
|---|---|
| RB + RSB + D-pad Up | Raise camera |
| RB + RSB + D-pad Down | Lower camera |
| RB + RSB + D-pad Right | Move camera forward |
| RB + RSB + D-pad Left | Move camera backward |

Each tap changes the corresponding offset by 0.01 metres.

**Note:** RB is also used for weapon handling in GTA VI. Holster your weapon or switch to unarmed before using this adjustment combination.

## Vehicle profiles

Profiles are stored in `vehicle_profiles.txt` in this mod's PengVIn data directory. A profile is associated with a vehicle model hash, so vehicles sharing a model also share an adjustment.

## Compatibility

- Grand Theft Auto VI
- PengVIn native mod SDK

The current memory offsets and executable fingerprint target GTA VI build 1.0.2.1. The mod will refuse to initialize if its executable checks do not match. Game updates may require updated offsets.

## Building

This project uses a relative dependency on PengVIn's `pengvin-mod` SDK crate. It must be located at `build/mods/fp-seat-height/` inside the PengVIn checkout.

From the PengVIn `build` directory, run:

```bash
cargo build --release --manifest-path mods/fp-seat-height/Cargo.toml
```

The resulting library is `mods/fp-seat-height/target/release/libfp_seat_height.so`.

## Installation

Copy `libfp_seat_height.so` and `mod.toml` into:

`~/.local/share/PengVIn/mods/fp-seat-height/`

Then enable the mod through PengVIn.

## License

MIT. See [LICENSE](LICENSE).
