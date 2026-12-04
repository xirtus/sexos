# Wave 40 Lane 10 Handoff Ledger — GA Wire & Chaos Recovery Fuzzing

- **Date**: 2026-12-03
- **Lane**: Wave 40 Lane 10 (`W40-L10`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Branch**: `next-wave/w40-l10-fuzz-w39-ga-artifacts`

## Summary of Changes

Added 2 new libFuzzer targets covering SexOS 1.0 GA wire protocols and cross-service adversarial fault-recovery paths, increasing CI fuzz bins from `85 -> 87` and seeded fuzz targets from `111 -> 113` (`100%` seeded, zero `fuzz/Cargo.lock` churn):

1. **`fuzz/fuzz_targets/fuzz_ga_wire_protocols.rs`** (5 seeds in `fuzz/seeds/fuzz_ga_wire_protocols/`):
   - Cross-protocol raw byte confusion across all 4 GA wire decoders.
   - `SXTP` (`apps/kaleidoscope/src/x9_tab_teleport.rs`): encode/decode round-trip, Collar attestation/replay refusal, zero-leakage invariant for `Password` drafts and `HttpOnly` cookies, tampered digest refusal, re-signed SHA-256 deep field mutation, and truncation/trailing-byte checks.
   - `SXTH` (`apps/brootlite/src/theater_handoff.rs`): encode/decode round-trip, Collar MAC verification, tampered CRC-32 refusal, re-signed IEEE CRC-32 deep mutation, and truncation checks.
   - `SXCD` (`apps/spindle/src/crash_dump_analyzer.rs`): fault classification, bounded frame-pointer unwinding (`<= 64` frames), privacy redaction (`sanitize_crash_report`), encode/decode round-trip, tampered & re-signed CRC-32 mutation, and truncation checks.
   - `SEXAIR01` (`crates/sex-pkg/src/registry_mirror.rs`): `AirGapBundle` export/import round-trip, tampered SHA-256 trailer refusal, re-signed SHA-256 deep lockfile/blob mutation, and truncation checks.

2. **`fuzz/fuzz_targets/fuzz_chaos_recovery_paths.rs`** (5 seeds in `fuzz/seeds/fuzz_chaos_recovery_paths/`):
   - `SexDisplay` (`servers/sexdisplay/src/webgpu_surface_bridge.rs`): randomized swapchain create/acquire/present/retire, per-client quota enforcement, non-monotonic fence & double-present refusal, VRR tier switching, client crash (`destroy_surface`), and simulated compositor restart.
   - `SexBell` (`servers/sexbell/src/webrtc_voice_bridge.rs`): randomized tab open/close, extreme Q15 render mixing, hardware Collar mic shutter lock/unlock, simulated daemon restart, and strict zero-leakage invariant (`gated_mic_q15 == SILENT_QUANTUM` and `near_end_mic_q15 == SILENT_QUANTUM` whenever shutter is closed).
   - `SexFiles` (`servers/sexfiles/src/web_storage_store.rs`): randomized multi-bucket `put`/`get`/`delete`, tight-capacity LRU eviction preserving `PersistentStorage` origins, AEAD tamper rejection, cryptographic `clear_site_data` key-epoch shredding, and simulated vault remount.
   - `SexNet` (`servers/sexnet/src/kaleidoscope_transport.rs`): randomized DoH/DoQ positive/negative DNS caching, strict SSRF & cloud-metadata (`169.254.169.254`, `::ffff:127.0.0.1`, `fd00:ec2::254`) blocking, flow-control backpressure & `WINDOW_UPDATE` validation, CoDel/DRR egress scheduling, and simulated daemon restart.

3. **CI & Manifest Registration**:
   - Registered `fuzz_ga_wire_protocols` and `fuzz_chaos_recovery_paths` in `fuzz/Cargo.toml`.
   - Registered both targets in `.github/workflows/assurance.yml` (`cargo check --locked` and time-capped fuzz smoke loop).

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings on both new targets; `fuzz/Cargo.lock` untouched).
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS** (`YAML OK`).
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py scripts/tests/test_wave29_rc_gate.py scripts/tests/test_wave39_ga_gate.py`: **PASS** (`Ran 25 tests — OK`).
- Counts verified: **87** CI fuzz bins (`check` and `smoke`), **113 / 113** seeded targets (`100%`).
