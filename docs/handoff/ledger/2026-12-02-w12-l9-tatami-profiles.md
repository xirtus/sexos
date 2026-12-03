# Wave 12, Lane 9 — Tatami Settings Profiles & OS Accessibility Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w12-l9-tatami-profiles`
- **Worktree**: `.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope**: `apps/settings/src/profile_sync.rs`, `apps/settings/src/a11y_settings.rs`, `apps/settings/src/main.rs`, `scripts/settings_host_gate.sh`, `docs/handoff/ledger/2026-12-02-w12-l9-tatami-profiles.md`

## Summary of Changes

1. **Atomic Settings Profile Sync & Rollback (`apps/settings/src/profile_sync.rs`)**:
   - Added `no_std` + `alloc` atomic key=value serializer/deserializer (`SettingsProfile::serialize_atomic`, `SettingsProfile::parse_atomic`) covering all 7 canonical sections (`display`, `audio`, `input`, `theme`, `power`, `collar`, `a11y`) with header metadata (`# tatami-profile v1`, `@name`, `@revision`) and 64-bit FNV-1a `@checksum` integrity verification to reject truncated or corrupted payloads.
   - Added semantic diff engine (`ProfileDiff`, `DiffEntry`, `DiffChange`) with `compute`, `apply`, `invert`, and `format_summary` reporting added, removed, and changed keys.
   - Added preset switcher (`ProfilePreset`: `Workstation`, `Cinema`, `BatterySaver`, `HighContrast`) using canonical SexOS terminology (`graft`, `prune`, `hotswap`, `Reboot`; zero banned UI strings).
   - Added `ProfileManager` with non-mutating preset diff preview, all-or-nothing `apply_atomic`, and a bounded rollback snapshot stack (`push_snapshot`, `rollback`, `rollback_steps`).
   - Added 6 host unit tests.

2. **OS-Wide Accessibility Configuration (`apps/settings/src/a11y_settings.rs`)**:
   - Added `no_std` + `alloc` `A11yConfig` model with clamped UI font scale (`75%..=200%`), high-contrast mode, reduced-motion flag, colorblind simulation/compensation filter modes (`ColorFilterMode`: `None`, `Protanopia`, `Deuteranopia`, `Tritanopia`, `Monochrome` with fixed-point 3x3 RGB transform matrices), cursor scale (`100%..=400%`), sticky/slow/bounce keyboard assist timing (`KeyboardAssistTiming`), and screen-reader verbosity (`ScreenReaderVerbosity`: `Off`, `Terse`, `Normal`, `Verbose`).
   - Added `validate()`, `clamped()`, `scaled_px()`, and `[a11y]` key-value serialization (`to_kv_pairs` / `apply_kv`).
   - Added 6 host unit tests.

3. **Wiring & Host Gate**:
   - Wired `mod a11y_settings;` and `mod profile_sync;` into `apps/settings/src/main.rs`.
   - Registered both standalone test targets in `scripts/settings_host_gate.sh`.

## Verification Results

- Standalone unit tests (`rustc --edition 2021 --test` on `profile_sync.rs` and `a11y_settings.rs`): **PASS** (6 + 6 = 12 passed, 0 failed)
- Tatami host gate (`bash scripts/settings_host_gate.sh`): **PASS** (94 passed, 0 failed across all suites)
- SexOS target check (`cargo check -p settings --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec`): **PASS** (0 errors, 0 new warnings)
- UI naming guardrails (`python3 scripts/tests/test_ui_naming_guardrails.py`): **PASS** (6 passed, 0 failed)
