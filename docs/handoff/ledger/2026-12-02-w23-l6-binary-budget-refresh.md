# Wave 23 Lane 6 — Binary Size Budget Expansion & Post-Font-Dedup Ceilings

- **Date**: 2026-12-02
- **Branch**: `next-wave/w23-l6-binary-budget-refresh`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `docs/perf/binary_budgets.json`, `scripts/tests/test_binary_size_budget.py`, `docs/handoff/ledger/2026-12-02-w23-l6-binary-budget-refresh.md`

## Summary

Expanded the declarative ELF binary size budget manifest (`docs/perf/binary_budgets.json`, schema v1) from **19** to **31** tracked binaries (**1** kernel, **14** servers, **16** apps), preserving all existing entries and regression thresholds (`+5.0%`):

1. **Core Servers Added (+4 -> 14 total)**:
   - `sexdrive` (2 MiB — completes all 8 core servers audited in `EFFICIENCY_REPORT.md`), `sexacpi` (2 MiB), `sexusb` (4 MiB), `sexstore` (4 MiB).
2. **Post-Wave-19 Flagship Apps Added (+8 -> 16 total)**:
   - `kaleidoscope` (16 MiB total / 4 MiB `.rodata`), `splicy` (16 MiB / 4 MiB `.rodata`), `polyamour` (16 MiB / 4 MiB `.rodata`), `moan` (12 MiB / 3 MiB `.rodata`), `play` (8 MiB / 2 MiB `.rodata`, `SharedFontPool`), `brootlite` (8 MiB / 2 MiB `.rodata`, `SharedFontPool`), `tether` (6 MiB / 1.5 MiB `.rodata`, `SharedFontPool`), `store` (6 MiB / 1.5 MiB `.rodata`, `SharedFontPool`).
   - Each new flagship app enforces a `max_rodata_bytes` ceiling strictly below the legacy ~8.75 MiB (`9,172,552` B) static `sex-font` bundle so accidental re-embedding of bundled fonts fails the budget gate.
3. **Contract Test Coverage (`scripts/tests/test_binary_size_budget.py`)**:
   - Added `test_expanded_manifest_covers_flagship_apps_and_core_servers` validating schema v1 fields across all 31 entries, coverage of all 14 core servers and 14 flagship apps, post-font-dedup `.rodata` caps, and live `evaluate_budgets()` parsing.

## Verification

- `python3 -m unittest scripts/tests/test_binary_size_budget.py scripts/tests/test_wave_readiness_audit.py`: **22/22 PASS** (`9` binary size budget + `13` wave readiness audit)
- `python3 scripts/binary_size_budget.py --help` and live smoke run: **PASS** (31 budgeted binaries rendered cleanly)
