# Wave 3, Lane 1 — Kernel SMP Work-Stealing & Load-Balance

- **Branch**: `next-wave/w3-l1-kernel-smp`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `kernel/src/scheduler_balance.rs`, `kernel/src/scheduler.rs`, `tests/scheduler_balance.rs`

## Changes

1. **`kernel/src/scheduler_balance.rs`** (68 non-blank lines, `#![no_std]`, pure/host-testable, mounted as `pub mod balance;` in `kernel/src/scheduler.rs`):
   - `CoreLoad { runnable: u16, has_deadline: bool, pinned_only: bool }` with `CoreLoad::new` and `CoreLoad::IDLE`.
   - `pick_wake_core(home: usize, loads: &[CoreLoad]) -> usize`: prefers cache-hot `home` when idle and non-deadline, else least-loaded non-deadline core, else least-loaded core overall (ties prefer `home`, then lowest core index).
   - `pick_steal_victim(me: usize, loads: &[CoreLoad]) -> Option<usize>`: selects the most overloaded movable victim (`runnable >= 2`, skipping `pinned_only`) when `me` is idle and non-deadline; ties prefer relieving a deadline-busy core first.
   - `should_migrate(src: CoreLoad, dst: CoreLoad, age_us: u32) -> bool`: hysteresis-gated migration predicate requiring `!src.pinned_only`, `!dst.has_deadline`, `age_us >= 500`, and `src.runnable - dst.runnable >= 2`.
2. **`tests/scheduler_balance.rs`**: 12 host unit tests covering cache-hot home preference, deadline-core avoidance, tie-breaking, all-deadline fallback, empty/single/out-of-range edge cases, steal victim selection, pinned/busy/deadline exclusions, age & imbalance hysteresis, and 1..=16 core scaling.

## Verification

- **Kernel line budget**: `24,654 / 24,700` non-blank lines (`+70` lines total: `68` in `scheduler_balance.rs` + `2` in `scheduler.rs`; **46 lines of headroom**).
- **`cargo check -p sex-kernel --target x86_64-unknown-none`**: PASS (0 errors, 0 warnings in `scheduler_balance.rs`).
- **`rustc --edition=2021 --test tests/scheduler_balance.rs`**: PASS (`12 passed; 0 failed`).
- **`python3 -m unittest scripts/tests/test_kernel_design_guardrails.py scripts/tests/test_self_wait_source.py scripts/tests/test_runtime_proof.py`**: PASS (`Ran 64 tests ... OK`).
