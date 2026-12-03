# W29-L7: SexOS 1.0 RC Release Gate & 18-Suite Unified Gate Runner

- **Branch**: `next-wave/w29-l7-rc-release-gate`
- **Scope**: `scripts/tests/test_wave29_rc_gate.py`, `scripts/run_next_wave_gates.py`, `scripts/tests/test_run_next_wave_gates.py`

## Summary

1. **`scripts/tests/test_wave29_rc_gate.py`**
   - Created the fast Wave 29 SexOS 1.0 RC release gate unittest suite (`TestWave29RcReleaseGate`, 6 tests) enforcing live RC release invariants:
     - **`EFFICIENCY_REPORT` live audit 3/3 ALL-GREEN**: verifies `overall_status == "green"`, `Monoliths=GREEN` (`0` monoliths, `0` watchlist files), `Kernel=GREEN` (`23,455 <= 24,700` non-blank lines), and `Fonts=GREEN` (`0` direct font embeds, `0` static `sex-font` consumers, `28 >= 28` `SharedFontPool` clients).
     - **CI fuzzing assurance**: verifies `.github/workflows/assurance.yml` runs `>= 63` CI fuzz bins (`63` live) and `fuzz/` has 100% seeded targets (`89/89` targets seeded, `279` seed files).
     - **Binary size budget registry (`docs/perf/binary_budgets.json`)**: verifies valid schema and coverage of `>= 31` binaries (`31` live) spanning all three required categories (`kernel`, `server`, `app`), each with non-empty ELF paths and positive `max_total_bytes`.
     - **Formal verification proof suites (`tests/formal_*.rs` + `docs/perf/FORMAL_PROOFS.md`)**: verifies `>= 5` standalone `tests/formal_*.rs` files, `Overall Gate: PASS` in `FORMAL_PROOFS.md`, `>= 8` suites PASS (`8/8`, `162` proofs passed, `0` failed), and confirms every proof source file referenced in the report exists and is non-empty on disk.
     - **Optional W29 RC artifacts (`docs/perf/LIVE_ISO_MANIFEST.json`, `docs/perf/elf_baselines_w29.json`, `docs/perf/benchmarks_w29.json`)**: skip-tolerant when not yet merged on the current branch, and strictly validated as non-empty passing JSON with zero failure/regression/violation counters once present on disk (backed by a synthetic strictness self-test).

2. **`scripts/run_next_wave_gates.py`**
   - Registered `rc-release-gate` (`category="release"`, `path="scripts/tests/test_wave29_rc_gate.py"`, `slow=False`) as the **18th unified gate suite** in `DEFAULT_SUITES`.
   - Updated module/suite/executive-summary descriptions from 17 to 18 suites.

3. **`scripts/tests/test_run_next_wave_gates.py`**
   - Updated live suite discovery and `--fast` filter assertions to expect **18 registered suites** (`16` fast + `2` slow), verified `rc-release-gate` metadata, and added `release` category selector coverage.

## Verification

- `python3 -m unittest -v scripts/tests/test_wave29_rc_gate.py scripts/tests/test_run_next_wave_gates.py`: **21 tests PASS (0 failed)** in `1.105s`.
- `python3 scripts/run_next_wave_gates.py --fast`: **OVERALL=PASS** — `16/16` fast suites passed (`2` slow skipped, `0` missing), **`155/155` tests** in `3812.3 ms` (including `rc-release-gate`: `6` tests PASS in `196.5 ms`).
