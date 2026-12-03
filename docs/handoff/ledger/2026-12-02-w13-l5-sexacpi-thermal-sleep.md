# Wave 13 Lane 5 — SexACPI Thermal Fan Curves & Suspend/Hibernate State Machine

- **Date**: 2026-12-02
- **Branch**: `next-wave/w13-l5-sexacpi-thermal-sleep`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope**: `servers/sexacpi/`

## Summary

Added two zero-heap, `#![no_std]`-compatible modules to `servers/sexacpi/src/` and wired them into `servers/sexacpi/src/main.rs`:

1. **Thermal Fan Curves (`servers/sexacpi/src/fan_curve.rs`)**:
   - `FanCurve` & `ControlPoint`: validated, strictly ascending `(temp_mc, duty_pct)` piecewise-linear transfer function with binary-search segment lookup, endpoint clamping, and deterministic fixed-point integer interpolation (milli-percent precision).
   - `FanPreset`: built-in `Silent`, `Balanced`, and `Performance` curves and thermal/acoustic policies.
   - `FanController` & `FanControllerConfig`: cooling hysteresis latch (immediate tracking on rising temperatures, configurable °C deadband on cooling to eliminate fan hunting), asymmetric ramp-up / ramp-down acoustic slew-rate limiter in milli-percent (smooth across sub-second ticks), and immediate 100% PWM emergency critical-temperature override (bypassing slew limiting, releasing with hysteresis).
2. **ACPI Sleep State Machine (`servers/sexacpi/src/sleep_state.rs`)**:
   - `PowerStateMachine`, `SleepTarget` (`S0ix`, `S3`, `S4`), and `PowerState` (`Working`, `Quiescing`, `Sleeping`, `Resuming`, `Aborting`, `WatchdogRecovery`).
   - Strict topological device quiesce ordering (`Apps -> NetUsb -> Storage -> Display -> Platform`) and exact reverse resume ordering (`Platform -> Display -> Storage -> NetUsb -> Apps`), with failed-device abort rollback that resumes only already-quiesced devices in reverse order back to `Working`.
   - `WakeSource` & `WakeSourceMask` (`LidOpen`, `PowerButton`, `UsbHid`, `RtcAlarm`, `WakeOnLan`) with per-target defaults, custom overrides, and ignored masked-wake counting.
   - Resume watchdog (`check_resume_watchdog`) detecting stalled resumes past `resume_watchdog_timeout_ms`, identifying the stalled device, forcing reverse-order recovery back to `Working`, and recording `SleepTelemetry` counters.

## Verification

- `rustc --edition=2021 --test servers/sexacpi/src/fan_curve.rs`: **6 passed, 0 failed**
- `rustc --edition=2021 --test servers/sexacpi/src/sleep_state.rs`: **5 passed, 0 failed**
- `cargo check -p sexacpi --target x86_64-sex.json -Zbuild-std=core,alloc -Zbuild-std-features=compiler-builtins-mem`: **passed (0 warnings in `sexacpi`)**
