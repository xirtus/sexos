# 2026-12-02 Wave 5 Lane 9 — Unified Next-Wave Gate Runner

- **Branch**: `next-wave/w5-l9-gate-runner` (from Wave 4 integrated @ `8bfa5ef7c`)
- **Scope**: `scripts/run_next_wave_gates.py`, `scripts/tests/test_run_next_wave_gates.py`, `docs/perf/NEXT_WAVE_GATES.md`, `docs/handoff/ledger/2026-12-02-w5-l9-gate-runner.md`

## Summary of Changes

1. **Unified Next-Wave Gate Runner (`scripts/run_next_wave_gates.py`)**:
   - Built a stdlib-only CLI runner that executes all 13 core SexOS Python gate suites in one command:
     - **Guardrails**: `kernel-guardrails` (`test_kernel_design_guardrails.py`), `dependency-identity` (`test_guardrail_dependency_identity.py`)
     - **Proofs**: `self-wait-source` (`test_self_wait_source.py`, slow), `self-wait-log` (`test_self_wait_log.py`), `runtime-proof` (`test_runtime_proof.py`, slow)
     - **Perf / Scoreboard / Binary Budgets / Trends**: `scoreboard` (`test_scoreboard.py`), `binary-budget` (`test_binary_size_budget.py`), `trend-tracker` (`test_perf_trend_tracker.py`)
     - **Hardware / Resilience / Readiness / Assurance**: `x17-proof` (`test_x17_tether_proof.py`), `crash-recovery` (`test_service_recovery_matrix.py`), `readiness-audit` (`test_wave_readiness_audit.py`), `ui-naming` (`test_ui_naming_guardrails.py`), `license-bridge` (`test_license_and_bridge_guardrails.py`)
   - Configures subprocess `PYTHONPATH` automatically (`scripts/tests` + `scripts`) so sibling test-helper imports work consistently regardless of caller environment.
   - Records per-suite status (`pass` / `fail` / `skipped` / `missing`), exit code, test count, failure/error/skipped counts, `duration_ms`, and failure output tails.
   - Supports `--fast` (skips slow ~30s proof suites `self-wait-source` and `runtime-proof` while preserving them as `SKIPPED` in the report), `--suite` filtering (by suite ID, category, or filename, repeatable or comma-separated), `--list`, `--fail-fast`, `--timeout`, `--json-out` (schema v1), and `--markdown-out`.

2. **Unit Tests (`scripts/tests/test_run_next_wave_gates.py`)**:
   - Added 12 unit tests across 3 test classes verifying live-repo and empty-root suite discovery, `--fast` vs full filtering, `--suite` ID/category/filename filtering and unknown selector error handling, `unittest` output parsing, pass/fail/skipped aggregation, real subprocess execution with `--fail-fast`, timeout handling, JSON schema v1 output, Markdown report rendering (including `## Failures` blocks), and CLI `--list` / exit-code behavior.

3. **Live Gate Snapshot (`docs/perf/NEXT_WAVE_GATES.md`)**:
   - Generated initial fast-mode gate report showing **PASS** across all 11 fast suites (`105/105` tests passed in `2,928.8 ms`, `2` slow proof suites skipped under `--fast`).

## Verification

- `python3 -m unittest -v scripts/tests/test_run_next_wave_gates.py`: **12/12 passed** (`OK` in `0.323s`).
- `python3 scripts/run_next_wave_gates.py --fast --markdown-out docs/perf/NEXT_WAVE_GATES.md`: exited `0`, **OVERALL=PASS**, `11/11` executed suites passed (`105/105` tests), `2` slow suites skipped, `0` missing, `2928.8 ms`.
