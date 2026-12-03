# Wave 23 Lane 10 — Collar/ACPI & Brootlite/Qupid Fuzz Targets (53 CI Fuzz Bins)

- **Date**: 2026-12-02
- **Branch**: `next-wave/w23-l10-fuzz-studio-collar`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Scope**: `fuzz/fuzz_targets/fuzz_collar_enforcer_acpi.rs`, `fuzz/fuzz_targets/fuzz_brootlite_qupid_cinema.rs`, `fuzz/Cargo.toml`, `.github/workflows/assurance.yml`, `fuzz/seeds/fuzz_collar_enforcer_acpi/*`, `fuzz/seeds/fuzz_brootlite_qupid_cinema/*`

## Summary

Added two new libFuzzer targets using the `#[path = ...]` inclusion pattern, bringing CI fuzz bins from 51 to **53** and total seeded fuzz targets to **79/79**:

1. **`fuzz/fuzz_targets/fuzz_collar_enforcer_acpi.rs`** (4 seeds under `fuzz/seeds/fuzz_collar_enforcer_acpi/`):
   - Fuzzes `servers/collar/src/{app_profiles,audit_ring,live_enforcer}.rs`: arbitrary path normalization & path-jail longest-prefix rules, exact/wildcard domain & port allowlists, one-shot/time-bounded device leases, screen-lock emergency revocation (`revoke_on_lock` / `on_unlock`), streaming vs one-shot SHA-256, `AuditRing<8>` wraparound/eviction anchor, and tamper detection.
   - Fuzzes `servers/sexacpi/src/{fan_curve,power_profile,sleep_state,power_governor}.rs`: `FanCurve` point validation & interpolation, `FanController` hysteresis/slew/critical-override, `PowerStateMachine` S0ix/S3/S4 topological quiesce/abort-rollback/wake-mask/watchdog recovery, and `AcpiPowerGovernor` thermal/battery/lid/idle coordination.
2. **`fuzz/fuzz_targets/fuzz_brootlite_qupid_cinema.rs`** (4 seeds under `fuzz/seeds/fuzz_brootlite_qupid_cinema/`):
   - Fuzzes `apps/brootlite/src/{addon_sandbox,catalog_rank,swarm_sched,smart_subs,cinema_pipeline}.rs`: manifest JSON parsing & `SandboxGate` / `AddonRouter` circuit breakers, `SwarmPieceScheduler` + `TitForTatScheduler`, SRT/WebVTT/ASS subtitle parsing/offset/rational FPS resync, and `BrootliteSession` end-to-end flow including cross-crate `SXCH` v1 handoff verification against Qupid.
   - Fuzzes `apps/play/src/{hls_dash,spatial_audio,cinema_receiver}.rs`: HLS `.m3u8` / DASH `.mpd` manifest parsing & `AbrController`, 2.0/5.1/7.1 `SpatialDownmixer` & `BauerCrossfeed` finite-output guarantees, and `QupidCinemaSession` `SXCH` v1 decode/hydration/security-scope/chapter/playback controls.
3. **CI & Cargo Registration**:
   - Registered both `[[bin]]` targets in `fuzz/Cargo.toml`.
   - Added `servers/sexacpi/**`, `apps/brootlite/**`, and `apps/play/**` path triggers (alongside existing `servers/collar/**`) and registered both targets in `cargo check --locked` and the fuzz smoke loop in `.github/workflows/assurance.yml`.

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings on both new targets)
- `ruby -ryaml -e "YAML.safe_load(File.read('.github/workflows/assurance.yml'))"`: **PASS** (`YAML OK`)
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=53`, `total_fuzz_targets=79`, `seeded_fuzz_targets=79`)
