# Wave 30, Lane 8 — WHATWG HTML Event Loop, Timers, AbortSignal & Rejection Tracker

- **Branch**: `next-wave/w30-l8-event-loop-timers`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `crates/sex-js/src/event_loop_timers.rs`, `docs/handoff/ledger/2026-12-03-w30-l8-event-loop-timers.md` (`crates/sex-js/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **WHATWG HTML Event Loop, Timers & Rejection Tracker (`crates/sex-js/src/event_loop_timers.rs`)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies.
   - **Priority Task Queues & Fair Scheduler (`TaskSource`, `EventLoop::queue_task`, `EventLoop::run_next_task`, `EventLoop::run_until_idle`)**:
     - Five FIFO task source queues ordered by base priority: `UserInteraction`, `DomManipulation`, `Networking`, `Timer`, `Idle`.
     - Deterministic fair scheduler combining per-source burst quanta with age-based starvation promotion (`DEFAULT_STARVATION_LIMIT = 4`) so timers, networking, DOM, and idle tasks are never starved under heavy user input.
   - **Microtask Checkpoint Draining (`EventLoop::queue_microtask`, `EventLoop::perform_microtask_checkpoint`)**:
     - Re-entrancy guarded checkpoint automatically executed after every macrotask and timer turn.
     - Drains FIFO microtasks including re-entrantly queued microtasks, bounded by `MAX_MICROTASKS_PER_CHECKPOINT = 10_000` (configurable) to prevent infinite `Promise.resolve().then(loop)` lockups without dropping remaining microtasks.
   - **HTML Living Standard Timers (`set_timeout`, `set_interval`, `clear_timeout`, `clear_interval`, `advance_time_ms`)**:
     - Exact HTML §8.6 nested-timer clamping: `nesting_level > 5` forces minimum delay `>= 4 ms` for both nested `setTimeout` chains and repeating `setInterval` ticks.
     - Monotonic virtual clock (`advance_time_ms`) firing due timers in deterministic `(fire_at_ms, timer_id)` order, anchoring child timers to the firing timestamp, supporting self-cancellation inside `setInterval` callbacks, and rescheduling intervals at `fire_at_ms + effective_interval` without cumulative drift.
   - **`AbortController` / `AbortSignal` (`AbortController`, `AbortSignal`, `AbortReason`, `AbortSignal::timeout`, `AbortSignal::any`)**:
     - Synchronous abort propagation to listeners in registration order, idempotent first-abort reason preservation, `throw_if_aborted`, timer-backed `AbortSignal::timeout(ms)` (`AbortReason::TimeoutError`), and composable `AbortSignal::any(&[...])` supporting both live and pre-aborted signals.
   - **Unhandled Promise Rejection Tracker (`RejectionTracker`, `RejectionEvent`)**:
     - Tracks rejected promises across microtask checkpoints: suppresses reporting when caught before checkpoint, emits `RejectionEvent::UnhandledRejection` at checkpoint end in FIFO order when uncaught, and emits `RejectionEvent::RejectionHandled` if a handler attaches later.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-js/src/event_loop_timers.rs -o /tmp/w30_l8_test && /tmp/w30_l8_test`: **PASS**
  - **13/13 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-js/src/lib.rs` left untouched; ready for clean integration (`pub mod event_loop_timers;`).
