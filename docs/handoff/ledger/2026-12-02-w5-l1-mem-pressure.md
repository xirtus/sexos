# Wave 5, Lane 1 — Kernel Graceful Memory Pressure Coordinator

- **Branch**: `next-wave/w5-l1-mem-pressure` (from `8bfa5ef7c`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `kernel/src/memory_pressure.rs`, `kernel/src/lib.rs`, `tests/memory_pressure.rs`, `docs/handoff/ledger/2026-12-02-w5-l1-mem-pressure.md`

## Deliverables

1. **Graceful Memory Pressure Coordinator** (`kernel/src/memory_pressure.rs`, mounted in `kernel/src/lib.rs`)
   - Pure `#![no_std]`, zero-heap, architecture-independent module (`97` non-blank lines).
   - `PressureLevel { Normal, Elevated, High, Critical }` with asymmetric enter/exit hysteresis thresholds (`<20%` / `>=25%` for `Elevated`, `<10%` / `>=14%` for `High`, `<4%` / `>=7%` for `Critical`) and overflow-safe `u128` percentage math (`free_percent`), treating `total == 0` fail-safe as `Normal`.
   - `PressureCoordinator` tracking `level`, `reclaim_epoch`, rate-limited `should_notify(now_ms, cooldown_ms)` / `poll_advisory(now_ms, cooldown_ms)` advisories (with immediate bypass on escalation to a strictly higher pressure level), and staged `ReclaimTarget` (`PageCache | DisplayGlass | BrowserTabs | AllCaches`) so userland servers gracefully shed caches before OOM.

2. **Host Unit Tests** (`tests/memory_pressure.rs`)
   - 5 comprehensive tests covering hysteresis across all deadbands, zero-total and `u64::MAX` bounds, exhaustive monotonic escalation (stepwise and direct), rate-limited advisory cooldown + escalation bypass + target progression, and full recovery / episode reset.

## Kernel Budget & Verification

- **`kernel/src/` non-blank lines**: `24,408` / `24,700` budget (`292` lines headroom; `+98` lines total including `pub mod memory_pressure;`).

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test tests/memory_pressure.rs` | PASS (5/5) |
| `cargo check -p sex-kernel --target x86_64-unknown-none` | PASS (0 errors, 0 new warnings) |
| `python3 -m unittest scripts/tests/test_kernel_design_guardrails.py scripts/tests/test_self_wait_source.py scripts/tests/test_runtime_proof.py` | PASS (64/64) |
