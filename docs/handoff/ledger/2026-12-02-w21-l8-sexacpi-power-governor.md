# Wave 21, Lane 8 — SexACPI Unified Power & Thermal Governor

- **Branch**: `next-wave/w21-l8-sexacpi-power-governor`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `servers/sexacpi/src/{power_governor.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w21-l8-sexacpi-power-governor.md`

## Summary of Changes

1. **Unified Power & Thermal Governor (`servers/sexacpi/src/power_governor.rs`)**:
   - Implemented `#![no_std]`-compatible, zero-heap `AcpiPowerGovernor` coordinating `FanController` (`Silent`/`Balanced`/`Performance`), `PowerStateMachine` (`S0ix`/`S3`/`S4` topological device quiesce/resume), `EwmaRateEstimator` (Q8 `alpha = 1/8` battery drain/charge ETA with AC transition blanking), and thermal-budget `PowerProfile::{BatterySaver, Balanced, Performance}`.
   - Automatic policy coordination:
     - Switching `PowerProfile` updates fan curve preset, CPU turbo/P-state cap % (`65%` / `90%` / `100%`), thermal budget (mW), display dim timeout, and idle-sleep timeout (`300s` / `600s` / `1800s`).
     - Critical thermal override (`>= 95°C`) immediately forces `100%` PWM fan (bypassing slew-rate limiting), disables CPU turbo, and throttles P-state cap to `50%` (and thermal budget to 50%) until temperature cools below the hysteresis band.
     - Low-battery saver (`<= 15%` discharging) auto-drops effective profile to `BatterySaver`; critical low-battery (`<= 3%` discharging, not on AC/charging) automatically initiates a clean `S4` hibernate topological quiesce sequence (`Apps -> NetUsb -> Storage -> Display -> Platform`).
     - Lid-close events initiate configurable `S3` or `S0ix` suspend and lid-open events wake and resume in strict reverse topological order (`Platform -> Display -> Storage -> NetUsb -> Apps`).
     - Emits zero-heap `GovernorSnapshot` for Silk-Shell `QuickSettingsCenter` & System Monitor.
   - Added 6 end-to-end tests covering profile switching, thermal emergency fan+throttle coordination with hysteresis release, critical-battery auto-S4 hibernate trigger & wake masking, lid-close S3/S0ix suspend + resume, idle-timeout quiesce abort rollback, and EWMA ETA / snapshot conversions.

2. **Module Wiring (`servers/sexacpi/src/main.rs`)**:
   - Wired `mod power_governor;` into `servers/sexacpi/src/main.rs`.

## Verification Results

- `rustc --edition=2021 --test servers/sexacpi/src/power_governor.rs`: **PASS**
  - **24/24 passed**, 0 failed, 0 ignored (6 new `power_governor::tests` + 18 wired subsystem tests across `fan_curve`, `power_profile`, `sleep_state`).
- `cargo check -p sexacpi --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`: **PASS** (0 warnings in `sexacpi`).
