# W16-L6 Handoff Ledger — Weft Zero-Alloc Frame Layout Arena & Critically-Damped Spring Animator

- **Date:** 2026-12-02
- **Lane / Branch:** `next-wave/w16-l6-weft-virtual-layout`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope:** Zero-allocation frame-reset bump `LayoutArena` (`arena_layout.rs`) and analytical harmonic `SpringAnimator` + cubic-bezier `MotionCurve` (`spring_anim.rs`) in `crates/weft` (`#![no_std]` + `alloc`, `#[forbid(unsafe_code)]`).

## Deliverables

1. **`crates/weft/src/arena_layout.rs`** (`#[forbid(unsafe_code)]`)
   - `LayoutArena`, `ArenaNodeId`, `LayoutNode`, `LayoutStyle`, `FlexDirection`, `JustifyContent`, `AlignItems`, `EdgeInsets`, and `SolveStats`.
   - Contiguous flat `Vec<LayoutNode>` + `Vec<Rect>` with intrusive sibling links (`first_child` / `last_child` / `next_sibling`) — zero per-node child `Vec` allocations.
   - O(1) `reset()` clears lengths while retaining backing heap capacities (`nodes_capacity()`, `rects_capacity()`), achieving zero heap churn across frames.
   - O(N) flexbox row/column solver supporting padding, gap, `flex_grow`, `flex_shrink`, `min`/`max` clamping, `JustifyContent::{Start, Center, End, SpaceBetween, SpaceAround, SpaceEvenly}`, and `AlignItems::{Start, Center, End, Stretch}`.
   - Dirty-ancestor propagation (`mark_dirty`, `set_style`, `set_intrinsic_size`) with O(1) clean-subtree skipping when assigned bounds are unchanged.
2. **`crates/weft/src/spring_anim.rs`** (`#[forbid(unsafe_code)]`)
   - `SpringAnimator` and `SpringConfig::{Snappy, MacSheet, Gentle, Bouncy, ReducedMotionInstant, Custom}`.
   - Exact closed-form `f64` analytical harmonic oscillator integration via `libm` across critically-damped ($\zeta = 1$), underdamped ($\zeta < 1$), and overdamped ($\zeta > 1$) regimes — unconditionally stable at any frame rate (30–360 Hz) or hitch `dt` with zero Euler explosion.
   - Velocity-preserving mid-flight retargeting (`set_target`), impulse injection (`add_velocity`), configurable settle epsilons (`is_settled`), and instant snap for `ReducedMotionInstant`.
   - Cubic-bezier `MotionCurve::{Linear, EaseOutExpo, EaseInOutCubic, CubicBezier}` with safeguarded Newton-Raphson + bisection solver and `lerp`.
3. **Module Exports (`crates/weft/src/lib.rs`)**
   - Exported `#[forbid(unsafe_code)] pub mod arena_layout;` and `#[forbid(unsafe_code)] pub mod spring_anim;` along with top-level re-exports.

## Verification

| Check | Command | Result |
|---|---|---|
| Weft unit + integration tests | `cargo test --locked -p weft` | **95/95 PASS** (82 unit + 13 integration; 11 new tests: 5 `arena_layout`, 6 `spring_anim`; 0 new warnings) |
| Weft library build check | `cargo check --locked -p weft` | **PASS** (0 warnings in `weft`) |

## Guardrail Confirmation

- Exclusive write scope respected: only `crates/weft/src/{arena_layout.rs,spring_anim.rs,lib.rs}` and this ledger were touched.
- Main repo `/Users/xmacbookm5/Projects/Sex` and `servers/sexgpu-nv/` untouched.
