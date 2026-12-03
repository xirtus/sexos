# 2026-12-02 Wave 3 Lane 9 — Unified Release Readiness Dashboard

- **Branch**: `next-wave/w3-l9-readiness` (from Wave 2 integrated @ `88cc61856`)
- **Scope**: `scripts/wave_readiness_audit.py`, `scripts/tests/test_wave_readiness_audit.py`, `docs/perf/RELEASE_READINESS.md`, `docs/handoff/ledger/2026-12-02-w3-l9-readiness.md`

## Summary of Changes

1. **Unified Release Readiness Aggregator (`scripts/wave_readiness_audit.py`)**:
   - Implemented a single-command live-repo audit script (Python stdlib only) that aggregates six release-readiness dimensions:
     1. **Kernel line budget**: counts non-blank `.rs` lines under `kernel/src` vs `KERNEL_LINE_BUDGET` from `scripts/tests/test_kernel_design_guardrails.py` (`green` < 95%, `warn` >= 95%, `fail` > budget).
     2. **Desktop UI & OS-vs-Linux scoreboard**: parses `docs/perf/SCOREBOARD.md` for KVM headline coverage (`measured`/`pending`/TCG baselines) and Wave 1/2 Desktop UI budget pass/fail status.
     3. **Binary size budget coverage**: parses `docs/perf/binary_budgets.json` for schema version, regression threshold, category coverage (`kernel`, `server`, `app`), recorded baselines, and locally built binaries.
     4. **Fuzz target & seed inventory**: parses `fuzz/Cargo.toml` `[[bin]]` targets and `fuzz/seeds/`, tracking seeded targets, total seed files/bytes, missing sources, unseeded targets, and orphan seed directories.
     5. **Handoff ledger & wave milestones**: inventories `docs/handoff/ledger/2026-12-02-*.md` (plus total ledger files), classifies Wave 1 / Wave 2 / Wave 3 milestones, and extracts titles and branches.
     6. **Core guardrail & recovery tests** (optional `--run-tests`): verifies presence and optionally executes `test_kernel_design_guardrails.py`, `test_scoreboard.py`, `test_binary_size_budget.py`, and `test_service_recovery_matrix.py`.
   - Emits both schema-v1 machine-readable JSON (`--json-out`) and an executive Markdown dashboard (`--markdown-out`), with deterministic `green` / `warn` / `fail` rollups and `--strict` CI exit gating.

2. **Generated Live Dashboard (`docs/perf/RELEASE_READINESS.md`)**:
   - Generated against the live Wave 2 integrated tree with `--run-tests`:
     - Kernel line budget: `24,584 / 24,700` non-blank lines (`99.53%`, `116` lines headroom — **WARN** due to tight headroom)
     - Scoreboard: `5/5` Desktop UI budgets **PASS**, `0/15` KVM headline rows measured (`15` pending KVM run, `8` TCG baselines — **WARN**)
     - Binary budgets: `19` binaries budgeted (`app=8, kernel=1, server=10`), `1` recorded baseline — **GREEN**
     - Fuzz inventory: `41/41` targets seeded (`93` seed files) — **GREEN**
     - Handoff ledger: `21` recent wave ledgers (`wave1=10, wave2=10, wave3=1`) — **GREEN**
     - Core tests: `4/4` suites passed (`48` tests executed) — **GREEN**

3. **Unit Tests (`scripts/tests/test_wave_readiness_audit.py`)**:
   - Added 9 unit test methods across 7 test classes covering all six parsers, `rollup_status` (`green`/`warn`/`fail`/`skipped`), JSON schema v1, Markdown rendering, and end-to-end CLI exit codes (`--strict` and default).

## Verification

- `python3 scripts/wave_readiness_audit.py --run-tests --markdown-out docs/perf/RELEASE_READINESS.md`: exit 0, generated live dashboard.
- `python3 -m unittest scripts/tests/test_wave_readiness_audit.py scripts/tests/test_scoreboard.py scripts/tests/test_binary_size_budget.py`: **34/34 passed** (0 failures, 0 errors).
