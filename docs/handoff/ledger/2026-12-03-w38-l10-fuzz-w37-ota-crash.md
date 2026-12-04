# Wave 38 Lane 10 Handoff Ledger — Wave 37 OTA & Crash-Dump Fuzz Targets

- **Date:** 2026-12-03
- **Wave / Lane:** W38-L10 (`fuzz-ota-hygiene`)
- **Branch:** `next-wave/w38-l10-fuzz-w37-ota-crash`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`

## Summary of Changes

Added 2 new Wave 37 OTA & Crash-Dump libFuzzer harnesses, 10 realistic binary seed files (5 per target), and CI workflow registration, bringing:
- **CI fuzz bins (`.github/workflows/assurance.yml`):** `81` -> **`83`**
- **`fuzz/Cargo.toml` `[[bin]]` targets:** `107` -> **`109`**
- **Seeded fuzz target directories (`fuzz/seeds/`):** `107` -> **`109`**

### New Fuzz Targets

1. **`fuzz/fuzz_targets/fuzz_patchwork_ota_rollback.rs`**
   - Targets `servers/patchwork/src/ota_delta_server.rs` (via `#[path]`).
   - **Mode 0 (Anti-rollback & epoch latching):** Strictly asserts `OtaError::RollbackEpochRefused` on validly signed downgrade manifests (`manifest_epoch < current_epoch`), channel mismatch refusal (`OtaError::ChannelMismatch`), clean promotion to `SlotB` with epoch latching, and post-promotion regression refusal.
   - **Mode 1 (Tampered manifest & chunk rejection):** Exercises 2-of-N quorum verification (`InsufficientSignatures`, `DuplicateSigner`, `KeyRevoked`, `KeyExpired`), strictly asserts `InvalidSignature` on tampered HMAC tags or manifest fields, `PlanDigestMismatch` and `ChunkHashMismatch` on tampered `PatchDeltaBytes` chunks, `TargetHashMismatch`, and `SourceHashMismatch` — verifying `SlotB` remains `SlotState::Unbootable` throughout.
   - **Mode 2 (3-failure automatic rollback):** Stages a signed delta into `SlotB` and records 3 consecutive boot failures (`DEFAULT_MAX_BOOT_ATTEMPTS = 3`), strictly asserting `BootOutcome::RolledBack { failed_slot: SlotB, fallback_slot: SlotA, fallback_epoch }` on the 3rd failure, `SlotB` marked `Unbootable`, `SlotA` active & `Healthy`, and `current_epoch` unlatched.
   - **Mode 3 (Arbitrary `DeltaChunkPlan` & `SlotHealthController` fuzzing):** Exercises bounds/overflow safety of `apply_to_standby` and monotonic `highest_healthy_epoch` across fuzzed slot transitions.
   - **Seeds:** 5 realistic binary seeds in `fuzz/seeds/fuzz_patchwork_ota_rollback/`.

2. **`fuzz/fuzz_targets/fuzz_spindle_crash_dump_sxcd.rs`**
   - Targets `apps/spindle/src/crash_dump_analyzer.rs` (via `#[path]`).
   - **Mode 0 (`SXCD` v1 codec & CRC-32 validation):** Feeds raw bytes into `CrashDump::decode`, asserts round-trip encode/decode fidelity, and strictly asserts `CrashDumpError::ChecksumMismatch` on payload/trailer bitflips, `InvalidMagic`, `UnsupportedVersion`, and `UnexpectedEof` on truncated headers.
   - **Mode 1 (Bounded frame walk `<= 64`):** Drives `walk_frame_pointers` over arbitrary fuzzed pointer graphs (monotonic chains, self-cycles, backward cycles, unaligned pointers, overflow) and guaranteed deep chains (> 64 frames), strictly asserting `1 <= frames.len() <= MAX_FRAMES (64)` and exact cap at 64.
   - **Mode 2 (Privacy redaction):** Constructs dumps with raw stack memory, `/home/<user>/...`, `/Users/<user>/...`, `Bearer <token>`, KV secrets, JWTs, and prefixed tokens; strictly asserts raw stack byte stripping, `/home/<REDACTED>/` & `Bearer <REDACTED>` redaction in both `SanitizedCrashReport` and `format_report()`, and `sanitize_text` idempotence.
   - **Mode 3 (x86_64 fault classification):** Fuzzes `classify_x86_64_fault` across vectors and page-fault error bits (`PkuProtectionKeyViolation`, `NxExecutionFault`, `NullPointerDeref`, `WriteToReadOnly`, `DivideByZero`, `GeneralProtection`, `KernelPanic`).
   - **Seeds:** 5 realistic binary seeds in `fuzz/seeds/fuzz_spindle_crash_dump_sxcd/` (including a valid CRC-32 `SXCD` v1 binary dump).

### CI & Manifest Updates
- Registered both `[[bin]]` targets in `fuzz/Cargo.toml` (`fuzz/Cargo.lock` untouched).
- Registered both targets in `.github/workflows/assurance.yml` (`cargo check --locked` bin list and time-capped fuzz smoke loop) and added `servers/patchwork/**` and `apps/spindle/**` to `pull_request` / `push` trigger paths.

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors; 0 warnings in new targets; `fuzz/Cargo.lock` unmodified)
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS** (`YAML OK`)
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py scripts/tests/test_wave29_rc_gate.py scripts/tests/test_kaleidoscope_conquest_gate.py`: **PASS** (`Ran 24 tests ... OK`)
- Count verification: `assurance.yml` `--bin` count = `83`, `assurance.yml` loop targets = `83`, `fuzz/Cargo.toml` `[[bin]]` = `109`, `fuzz/seeds/` dirs = `109`.
