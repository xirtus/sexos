# Wave 9, Lane 3 — Kaleidoscope Modern HTML/CSS Grid, Custom Properties & DOM Observers

- **Branch**: `next-wave/w9-l3-html-css-grid`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-html/`

## Summary of Changes

1. **CSS Grid Track Sizer & Auto-Placement (`crates/sex-html/src/grid.rs`)**:
   - `#![no_std]` + `alloc` CSS Grid Level 1 track resolver (`layout_grid`).
   - Track sizing units: `TrackSize::Px(f32)`, `Pct(f32)`, `Fr(f32)`, `Auto`, `MinMax(Box<TrackSize>, Box<TrackSize>)`, `repeat(n, track)` / `repeat_list(n, tracks)` / `TrackTemplate`, plus `parse_track_list`.
   - Handles `col_gap`/`row_gap` (including interior gaps inside spanning items), `sum(fr) < 1.0` fractional sizing, iterative `MinMax` min-clamping during `Fr` distribution, and intrinsic content distribution across spanning `Auto` tracks.
   - Explicit line placement (`GridPlacement`, `GridLine::Line(i32)` positive & negative lines, `GridLine::Span(usize)`, `GridPlacement::parse`) and auto-placement (`AutoFlow::Row`, `Column`, `RowDense`, `ColumnDense`).
   - Re-exported from `crates/sex-html/src/lib.rs`.

2. **Modern CSS Custom Properties, Transforms, Keyframes & DOM Observers (`crates/sex-html/src/css_modern.rs`)**:
   - `VarScope`: O(1) `Rc`-inherited CSS custom property table with `var(--x, fallback)` expansion, nested parens/fallbacks, and cycle detection (`--a: var(--b); --b: var(--a)` -> invalid/fallback).
   - `Transform` & `TransformOp`: 4x4 column-major 2D/3D matrix composer (`translate`, `translate3d`, `scale`, `scale3d`, `rotate`, `rotateX/Y/Z`, `skew`, `skewX/Y`, `matrix`, `matrix3d`, `perspective`) with CSS parser and `no_std` trig helpers (`sin_f32`, `cos_f32`, `tan_f32`).
   - `Keyframes` & `eval_keyframes`: `Linear`, `Ease`, `EaseIn`, `EaseOut`, `EaseInOut`, `CubicBezier(x1, y1, x2, y2)` (Newton-Raphson + bisection solver), and `Steps` interpolation across `Number`, `Pair`, `Color`, and `Matrix`.
   - `IntersectionObserver` (viewport `DomRect` overlap ratio, `root_margin`, threshold bucket crossing detection without duplicate notifications) and `ResizeObserver` (content & border box change detection).
   - Re-exported from `crates/sex-html/src/lib.rs`.

## Verification

Command: `cargo test --locked -p sex-html`
- **Unit tests (`src/lib.rs`)**: `20 passed; 0 failed` (8 new `grid::tests`, 8 new `css_modern::tests`, 4 existing `invalidation::tests`)
- **Integration tests (11 suites)**: `64 passed; 0 failed`
- **Total**: **84 passed; 0 failed; 0 ignored** (zero compiler warnings in `sex-html`).
