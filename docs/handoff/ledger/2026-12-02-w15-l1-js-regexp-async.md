# Wave 15 Lane 1 — Kaleidoscope JS Linear-Time RegExp & Promise/Async Microtask Engine

- **Date**: 2026-12-02
- **Branch**: `next-wave/w15-l1-js-regexp-async`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `crates/sex-js/`

## Summary

Added two `#![no_std]` + `alloc` modules to `crates/sex-js` and exported them from `crates/sex-js/src/lib.rs`:

1. **Linear-Time Thompson NFA RegExp Engine (`crates/sex-js/src/regexp_engine.rs`)**:
   - Pure-Rust PikeVM compiler and simulator (`RegExp`, `RegExpFlags` `i/m/g/s`, `RegExpMatch`, `RegExpError`) with guaranteed `O(N * M)` worst-case runtime and zero catastrophic backtracking even on adversarial patterns (`(a+)+b`, `(a|aa)+b`).
   - Supports literals, escapes, `.` (with `s` / `dotAll`), `^`/`$` (with `m` / `multiline`), `\b`/`\B`, character classes `[a-z]`, negated `[^...]`, shorthands `\d`/`\D`/`\w`/`\W`/`\s`/`\S`, alternation `|`, greedy & lazy quantifiers (`*`, `+`, `?`, `{m,n}`, `*?`, `+?`, `??`, `{m,n}?`), capturing `(...)` and non-capturing `(?:...)` groups, stateful global `exec`, `find_all`, and `$&`/`$1`..`$9`/`$$` template `replace`/`replace_all`.
2. **Promise/A+ State Machine & Async/Await Microtask Scheduler (`crates/sex-js/src/promise_microtask.rs`)**:
   - ECMAScript Promise/A+ state machine (`PromiseState::{Pending, Fulfilled, Rejected}`, `PromiseId`, `PromiseValue`, `PromiseRuntime`) backed by a strict FIFO `MicrotaskQueue`.
   - Full `.then`, `.catch`, `.finally` chaining with Promise/A+ 2.3.1 cycle detection and 2.3.2 promise adoption, plus `Promise::resolve`, `Promise::reject`, `Promise::all`, `Promise::race`, and `Promise::all_settled`.
   - Unhandled rejection tracking (`unhandled_rejections`, `handled_after_rejection`, `take_unhandled_rejections`).
   - `AsyncTaskRunner` resumable `async`/`await` state-machine driver with synchronous preamble execution, per-`await` microtask suspension, and rejection propagation into `try`/`catch` states.

## Verification

- `cargo test --locked -p sex-js` (0 warnings in `sex-js`): **141 passed, 0 failed**
  - `src/lib.rs` unit tests: **33 passed, 0 failed** (13 new: 8 in `regexp_engine::tests`, 5 in `promise_microtask::tests`)
  - Integration tests (`capture`, `display_media`, `dom`, `extensions`, `parser`, `recorder`, `rtc`, `storage`, `webaudio`, `worlds`): **108 passed, 0 failed**
