# Wave 25, Lane 8 — Laptop ALS Auto-Brightness, Battery Longevity & Orientation Sensor

- **Branch**: `next-wave/w25-l8-laptop-sensors-lid`
- **Exclusive write scope**: `crates/sex-laptop/`, `docs/handoff/ledger/2026-12-02-w25-l8-laptop-sensors-lid.md`
- **Status**: COMPLETE

---

## 1. ALS Perceptual Auto-Brightness & 3-Axis Orientation (`crates/sex-laptop/src/als_autobright.rs`)

- Pure `#![no_std]` integer arithmetic (zero floats, zero heap allocation).
- **`AlsBrightnessController`**:
  - Maps ambient illuminance (`0..=100_000` lux) via a Weber-Fechner piecewise-logarithmic curve (`log2_q16`, `lux_to_bps`, `bps_to_percent`, `bps_to_nits`) to display backlight percentage and panel nits.
  - Asymmetric hysteresis (`+20%` brighten / `-35%` dim with minimum lux deadband and asymmetric `400 ms` up / `1200 ms` down debounce) plus smooth asymmetric slew-rate ramping (`2500 bps/s` up, `1200 bps/s` down) to eliminate flicker under passing clouds or shadows.
  - User manual-override bias preservation (`set_manual_percent`, `clear_manual_bias`): remembers the offset from the base curve across moderate ambient shifts and automatically clears once ambient light shifts beyond `2.5` log2 stops (~5.66x).
- **`OrientationSensor`**:
  - 3-axis accelerometer (`AccelSample` in milli-g) tablet-mode orientation state machine (`Orientation::{Normal, Rotate90, Rotate180, Rotate270}`).
  - Flatness deadzone (`flat_z_max_mg`, `min_plane_mg`), diagonal tilt deadzone hysteresis (`axis_hysteresis_permille = 1500`), dwell debounce (`250 ms`), and rotation-lock override (`set_rotation_lock`, `lock_to`).

## 2. Smart Battery Charge-Limit & Longevity Advisor (`crates/sex-laptop/src/battery_health.rs`)

- Pure `#![no_std]` integer state machine.
- **`BatteryHealthManager`** & **`ChargePolicy`**:
  - Supports `Full100` (95%/100%), `Balanced80` (75%/80%), `DeskDocked60` (55%/60%), and one-shot `TravelBoostOnce` (charges to 100% once, then automatically reverts to the saved base policy).
  - Enforces start/stop hysteresis (`ChargeAction::{NotOnAc, AllowCharge, HoldAtLimit, PauseThermal}`) to avoid micro-charge thrashing.
  - Tracks state-of-health percentage (`state_of_health_percent`) from full-charge vs design capacity and classifies `WearTier::{Healthy, Aging, ReplaceSoon}` from both SoH and cycle count.
  - Safe high-temperature charging pause at `>= 45.0°C` (`450` deci-°C) with hysteresis resume at `<= 42.0°C` (`420` deci-°C).

## 3. Exports (`crates/sex-laptop/src/lib.rs`)

- Exported `pub mod als_autobright;` and `pub mod battery_health;`.

---

## Verification

- `cargo check --locked -p sex-laptop` (`no_std`): **0 warnings**.
- `cargo test --locked -p sex-laptop`: **63 passed, 0 failed, 0 new warnings** (52 unit tests including 8 new ALS/orientation/battery-health tests, plus 7 `awcc_aml`, 2 `tpad_crs_aml`, and 2 `x17_trackpad_acpi_sweep` integration tests).
