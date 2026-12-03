# Wave 23 Lane 9 — Unified Formal Verification Proof Runner

- **Date**: 2026-12-02
- **Branch**: `next-wave/w23-l9-formal-gate-runner`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l9-kvm-scoreboard`
- **Scope**: `scripts/run_formal_proofs.py`, `docs/perf/FORMAL_PROOFS.md`, `docs/handoff/ledger/2026-12-02-w23-l9-formal-gate-runner.md`

## Summary

Added the unified stdlib-only formal verification proof runner `scripts/run_formal_proofs.py` covering all 8 Wave 22 formal verification proof suites:

- Compiles the 5 standalone `rustc --edition=2021 --test` suites into a `tempfile.TemporaryDirectory` that is automatically cleaned up after execution.
- Runs the 3 `cargo test` integration proof suites (`collar`, `sex-web`, `sex-wasm`).
- Parses exact `passed`, `failed`, and `ignored` counts from Rust libtest output alongside per-suite and total wall-clock durations.
- Returns exit code `0` iff all 8/8 suites compile, execute, report `passed > 0`, and have `0` failures.
- Emits a clean Markdown report when `--markdown-out` is specified (plus optional `--json-out`, `--suite`, and `--list` flags).

## Verification Results

Command:

```sh
python3 scripts/run_formal_proofs.py --markdown-out docs/perf/FORMAL_PROOFS.md
```

- **Overall Gate**: **PASS** (exit code `0`)
- **Suites**: **8 / 8 PASS** (`0` failed)
- **Total Proofs**: **162 passed, 0 failed, 0 ignored** (`32.07s` wall-clock)

| Suite | Runner | Source | Passed | Failed | Ignored | Duration (s) |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| `kernel-invariants` | `rustc --edition=2021 --test` | `tests/formal_kernel_invariants.rs` | 5 | 0 | 0 | 1.10 |
| `zc-transport` | `rustc --edition=2021 --test` | `tests/formal_zc_transport.rs` | 20 | 0 | 0 | 0.38 |
| `sexfiles-aead-btree` | `rustc --edition=2021 --test` | `tests/formal_sexfiles_aead_btree.rs` | 43 | 0 | 0 | 0.58 |
| `patchwork-delta-trust` | `rustc --edition=2021 --test` | `tests/formal_patchwork_delta_trust.rs` | 34 | 0 | 0 | 0.51 |
| `sexnet-security` | `rustc --edition=2021 --test` | `tests/formal_sexnet_security.rs` | 30 | 0 | 0 | 0.42 |
| `collar-zero-trust` | `cargo test` | `servers/collar/tests/formal_zero_trust.rs` | 7 | 0 | 0 | 0.56 |
| `web-origin-isolation` | `cargo test` | `crates/sex-web/tests/formal_origin_isolation.rs` | 16 | 0 | 0 | 18.85 |
| `wasm-guard-elision` | `cargo test` | `crates/sex-wasm/tests/formal_guard_elision.rs` | 7 | 0 | 0 | 9.66 |
| **Total** | | **8 suites** | **162** | **0** | **0** | **32.07** |
