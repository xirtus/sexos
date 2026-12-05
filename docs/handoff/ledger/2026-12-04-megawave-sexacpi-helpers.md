# Megawave port: sexacpi standalone power helpers

2026-12-04. From Gemini's `backup/megawave/integrated` branch (fork point
`236e25a3`), servers phase. Needs an x17 proof before merge.

What came over (new files):
- `power_profile.rs` (wave 3, `7a78f981c`): Performance/Balanced/Quiet policy
  table, AC/battery auto-switching with a low-battery drop to Quiet, and an
  EWMA (alpha 1/8) battery rate smoother for time-to-empty/full.
- `fan_curve.rs`, `sleep_state.rs` (wave 13, `bf42e5d7f`): piecewise-linear
  fan curves with hysteresis, slew limiting and a critical override; an
  S0ix/S3/S4 quiesce/resume ordering state machine with abort rollback and a
  resume watchdog.
- `power_governor.rs` (wave 18, `1e0e1db8a`): ties the three together into one
  policy step.

All zero-heap and pure (no MMIO, no AML). Declared in `main.rs` with
`#[allow(dead_code)]`; nothing calls them yet, so fan, sleep and profile
behaviour on the machine is unchanged. The wiring of `PowerProfileEngine` into
`laptop::read`/`laptop::controls` is a separate live-path PR.

Self-wait gate: `main.rs` is one of `ACPI_AUX_SOURCES`, so
`scripts/check_self_wait.py` gains one reviewed cohort (new `main.rs` SHA,
unchanged `power.rs`); the wait loop is untouched.
`test_self_wait_acpi` copies the real sources and admits them.

`scripts/tests/test_sexacpi_helper_modules.py` runs each module's
`rustc --test` suite (power_governor's pulls in the other three by `#[path]`).

Review fix (Codex on #1064): `sleep_state.rs` dropped a failed rollback
`on_resume`, counted it as rolled back and went back to `Working` with the
device still suspended. Now devices that refuse to resume stay on the
quiesced stack, the machine stays in `Aborting`, `QuiesceAborted` reports
`rollback_failed`, telemetry counts `rollback_failures`, and the new
`retry_rollback` resumes the rest (test
`failed_rollback_keeps_device_suspended_until_retried`). `power_governor`'s
`SleepAborted` carries `rollback_failed` too.

Reworded: "rock-steady `minutes_remaining`" -> "smoothed".

Left out:
- Fuzz target `fuzz_collar_enforcer_acpi`: it also pulls in servers/collar
  modules from another slice.

Tests: module suites (6, 7, 6 and 25 tests, no warnings);
`test_sexacpi_helper_modules.py`, `test_self_wait_acpi`,
`test_self_wait_source`, `test_hw_report`, `test_kernel_design_guardrails`,
`test_passive_wait_observer`, `test_self_wait_log`. Image build for
`x86_64-sex.json` (`rustflags = ""` in the build spec): builds, no warnings.
