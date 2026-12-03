# W28-L7: Weft 240 Hz Spring Motion Presets & Liquid-Glass DnD Overlay

- **Branch**: `next-wave/w28-l7-weft-glass-motion`
- **Scope**: `crates/weft` (`#![no_std]` + `alloc`, `#[forbid(unsafe_code)]`)

## Summary

1. **`crates/weft/src/motion_presets.rs`**
   - Implemented 240 Hz critically-damped and under-damped spring choreography presets (`SpringSpec`, `MotionPolicy::{Full, ReducedMotion}`, `substep_240hz`, `MOTION_HZ`, `FRAME_DT_SECS`, `FRAME_DT_MS`) built on `SpringAnimator`'s exact analytical harmonic oscillator.
   - Added `WindowTransition` (`Open`, `Close`, `MinimizeToDock`, `WorkspaceSlide`) advancing at 240 Hz (`step_240hz`) or arbitrary sub-stepped `advance_ms` with settle thresholds, mid-flight retargeting, and Lyapunov mechanical-energy telemetry.
   - Added `SheetPresenter` (modal sheet slide-up spring, backdrop scrim opacity fade, and parent scale-back / vertical depth offset) with `Hidden -> Presenting -> Presented -> Dismissing -> Hidden` lifecycle events.
   - Added `ToastStack` (multi-toast vertical stack choreography: `push`, auto-dismiss TTL, per-toast and stack-wide hover-pause, manual dismiss, collapse reflow springs, and `max_visible` oldest-toast eviction).
   - Verified `MotionPolicy::ReducedMotion` immediately snaps geometry to target values with zero oscillation while preserving lifecycle state transitions and completion events.

2. **`crates/weft/src/dnd_overlay.rs`**
   - Implemented `DndOverlay` UI state & layout model (`DndOverlayState`, `DndOverlayEvent`):
     - Pointer-attached translucent liquid-glass ghost preview card (`GhostCardLayout`, `LiquidGlassStyle`) with smooth 240 Hz spring lag, velocity-coupled tilt, and multi-item count badge (`item_count > 1`, formatted up to `"99+"`).
     - Z-ordered drop-target hit-testing and animated highlight ring computation (`DropZone`, `DropEffect::{Copy, Move, Link, Forbidden}`, `HighlightRing`) with wildcard MIME/kind filtering and forbidden-zone visual feedback.
     - Scrollable viewport edge auto-scroll calculation (`AutoScrollConfig`, `AutoScrollDelta`, `AutoScrollEdges`, `compute_auto_scroll`).
     - Cancel and forbidden-drop snap-back animation returning the ghost card smoothly to `origin_rect` (or snapping immediately under `ReducedMotion`).

3. **`crates/weft/src/lib.rs`**
   - Wired `pub mod motion_presets;` and `pub mod dnd_overlay;` with `#[forbid(unsafe_code)]` and public re-exports.

## Verification

- `cargo test -p weft --lib`: **102 passed, 0 failed, 0 warnings** (including 10 new unit tests across `motion_presets::tests` and `dnd_overlay::tests`).
- `cargo check -p weft --no-default-features`: **PASS (0 warnings in `weft`)**.
