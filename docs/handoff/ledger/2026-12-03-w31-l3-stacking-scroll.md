# Wave 31, Lane 3 — CSS Positioning, Stacking Contexts, Scroll Containers & CSS Table Layout

- **Branch**: `next-wave/w31-l3-stacking-scroll`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Write Scope**: `crates/sex-html/src/stacking_scroll.rs`, `docs/handoff/ledger/2026-12-03-w31-l3-stacking-scroll.md` (`crates/sex-html/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **CSS Positioning, Stacking Contexts, Scroll Containers & Table Layout (`crates/sex-html/src/stacking_scroll.rs`, 2,450 lines)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies.
   - **CSS Positioning (`Position`, `PositionInput`, `resolve_positioned_rect`)**:
     - Implements `Static`, `Relative`, `Absolute`, `Fixed`, and `Sticky` box resolution.
     - Resolves `Absolute` against the nearest positioned ancestor's containing block and `Fixed` against the viewport, supporting single-side insets, dual-side auto-stretching, margins, and static-position fallback.
     - Implements exact CSS Positioned Layout Level 3 `position: sticky` clamping along both vertical (`top`/`bottom`) and horizontal (`left`/`right`) axes against both the nearest scroll container viewport and the parent containing block bounds (before activation, while pinned, and after parent exit).
   - **CSS 2.1 Appendix E Stacking Context Tree (`StackingContextTree`, `PaintOrder`, `PaintPhase`)**:
     - Detects stacking context roots (`is_root`, `position: fixed/sticky`, positioned `z-index != auto`, `opacity < 1.0`, `has_transform`, `isolation: isolate`).
     - Emits exact 7-phase CSS paint order: background/borders -> negative `z-index` child contexts (ascending) -> in-flow block descendants -> floats -> inline -> `z-index: 0` / positioned `z-index: auto` -> positive `z-index` child contexts (ascending), preserving tree order for ties and trapping descendants inside child stacking contexts (e.g., `isolation: isolate`).
     - Provides reverse-paint-order `hit_test(x, y)` and `hit_test_all(x, y)` respecting visibility, `pointer-events: none`, and inherited overflow clip rectangles.
   - **Overflow Scroll Containers & Scroll-Snap (`ScrollContainer`, `OverflowMode`, `ScrollSnapType`, `ScrollSnapAlign`)**:
     - Handles `Visible`, `Hidden`, `Scroll`, `Auto`, and `Clip` overflow modes, clamping scroll offsets to `[0, max_scroll]`.
     - Provides unconditionally stable `no_std` momentum decay physics (`fling`, `step_momentum`), `visible_scrollport` integration for `position: sticky`, and `scroll-snap-type: mandatory | proximity` snapping to `Start` / `Center` / `End` snap targets with `scroll-padding`.
   - **CSS Table Layout Engine (`TableLayoutEngine`, `TableLayoutMode`, `BorderCollapse`)**:
     - Builds a dynamic 2D `colspan`/`rowspan` occupancy matrix guaranteeing zero overlapping cells.
     - Implements `TableLayoutMode::Fixed` (`<col>` + first-row sizing) and `TableLayoutMode::Auto` (min/max-content column sizing with proportional span deficit redistribution and shrink-to-fit / proportional flex interpolation).
     - Computes row heights (including `rowspan` deficit distribution), `BorderCollapse::Collapse` vs `BorderCollapse::Separate` spacing, and final cell rectangles.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-html/src/stacking_scroll.rs -o /tmp/w31_l3_test && /tmp/w31_l3_test`: **PASS**
  - **13/13 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `extern crate alloc` submodule lib check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `#![no_std]` + `extern crate alloc` submodule test check (`rustc --edition=2021 --test -D warnings`): **PASS** (13/13 passed, 0 warnings).
- `crates/sex-html/src/lib.rs` left untouched; ready for clean integration (`pub mod stacking_scroll;`).
