# Wave 29, Lane 6 — Formal Proof Runner Registration for Wave 24–28 Invariants

- **Branch**: `next-wave/w29-l6-formal-proof-runner`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `scripts/run_formal_proofs.py`, `scripts/tests/test_run_formal_proofs.py`, `docs/handoff/ledger/2026-12-02-w29-l6-formal-proof-runner.md`

## Summary of Changes

1. **9th Formal Proof Suite Registration (`scripts/run_formal_proofs.py`)**:
   - Registered `w24-w28-invariants` (`Wave 24-28 Security Boundaries`) in `FORMAL_SUITES` pointing to `tests/formal_w24_w28_invariants.rs` with `runner="rustc"` (matching `tests/formal_sexfiles_aead_btree.rs`) and full Wave 24–28 security boundary description (`sex-archive` Zip-Slip/Zip-Bomb, `sex-wasm` WASI Preview 2 jail & Component Model linear handles, `sexfiles` FDE PCR & MirrorPool bit-rot healing, `collar` AiAgentGuard taint firewall, `pdf_redact` cryptographic zero-residue redaction).
   - Updated module docstring and CLI help text from 8 suites (5 `rustc` + 3 `cargo`) to 9 suites (6 `rustc` + 3 `cargo`).
   - Preserved existing `--list`, `--suite`, `--markdown-out`, `--json-out`, `--timeout`, and `--root` flags while deduplicating repeated `--suite` selections in insertion order.

2. **Unit Test Coverage (`scripts/tests/test_run_formal_proofs.py`)**:
   - Added 15 unit tests verifying:
     - All 9 formal suites are registered with unique IDs (6 `rustc`, 3 `cargo`), exact `w24-w28-invariants` metadata, and disk presence of the 8 pre-existing suites (allowing clean execution prior to W29-L5 merging `tests/formal_w24_w28_invariants.rs`).
     - `--list` output, `--suite` unknown-ID exit code 2, and duplicate `--suite` deduplication.
     - `parse_rust_test_output()` single/multi-line `ok` and `FAILED` summary parsing.
     - `run_suite()` missing-file handling, mocked `rustc` compile+execute success, and compile failure error/tail capture.
     - `render_markdown()`, `build_json_payload()`, and end-to-end CLI `--markdown-out` / `--json-out` report generation for 9 suites (all-pass and failure cases).

## Verification Results

- `python3 -m unittest scripts/tests/test_run_formal_proofs.py`: **PASS** (15/15 tests OK)
- `python3 scripts/run_formal_proofs.py --list`: **PASS** (lists all 9 suites including `w24-w28-invariants [rustc] tests/formal_w24_w28_invariants.rs`)
