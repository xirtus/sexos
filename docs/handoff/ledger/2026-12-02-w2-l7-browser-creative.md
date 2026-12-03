# Wave 2, Lane 7 — Browser Incremental Reflow, Find-in-Page & Creative Scrubbing

- **Branch**: `next-wave/w2-l7-browser-creative`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `crates/sex-html/`, `crates/sex-web/`, `apps/polyamour/`, `apps/splicy/`

## Summary of Changes

### 1. Web Engine (`crates/sex-html/`, `crates/sex-web/`)
- **Dirty-subtree & Version-stamped Layout Invalidation** (`crates/sex-html/src/invalidation.rs`, re-exported from `crates/sex-html/src/lib.rs`):
  - Added `InvalidationKind` (`None`, `PaintOnly`, `SubtreeLayout`, `FullLayout`), `classify_style_change(&Style, &Style)`, and `LayoutInvalidation` (`#![no_std]`).
  - `mark_hover_change` / `mark_focus_change` walk ancestor chains and classify style diffs so paint-only transitions (colour, background, border-colour, opacity, underline/strike, shadow, hover/focus ring) keep `layout_version` unchanged and allow `can_skip_layout` to skip full document relayout.
  - `mark_text_mutation` checks single-line advance width via `Host::text_width` so same-width text updates (e.g., counters/clocks) mark `PaintOnly` while geometry-changing edits mark `SubtreeLayout`.
  - `dirty_bounds(&Page)` computes the union bounding rect of dirty nodes for clipped partial repaints.
- **Find-in-Page & Highlight Painting** (`crates/sex-web/src/find_in_page.rs`, re-exported from `crates/sex-web/src/lib.rs`):
  - Added `FindMatch`, `FindState` (ASCII fast path + Unicode-safe case-insensitive search over `Page::items` text runs, exact pixel bounding rects via `Host`, wrapping `next()`/`prev()` cycling, `scroll_target_y()`).
  - Added `paint_find_highlights` and `paint_with_find` to paint translucent yellow highlights for all visible matches and vivid orange fill + 1px border for the active match.
- **Smooth Inertial Scroll Controller** (`crates/sex-web/src/smooth_scroll.rs`, re-exported from `crates/sex-web/src/lib.rs`):
  - Added `#![no_std]` `SmoothScroll` and `SmoothScrollConfig` supporting wheel/trackpad `impulse()`, exact exponential decay coasting, critically-damped spring `scroll_to()` glide and overscroll bounce, optional hard-clamp mode (`SmoothScrollConfig::clamped()`), and instant stop on `jump_to()` / `stop()`.

### 2. Polyamour (`apps/polyamour/src/editors/view3d/raster.rs`)
- Added `CullMode` (`None`, `BackCw`, `BackCcw`) and `RasterStats` (`triangles_submitted`, `triangles_culled`, `triangles_drawn`) to `EditView`.
- Added screen-space frustum/AABB triangle rejection and non-finite vertex checks before signed-area and edge setup, plus backface culling before `1.0 / area` and incremental barycentric stepping.
- Added fast slice-fill buffer clearing (`EditView::clear` and `clear_color_depth`).
- Verified bit-exact raster output against the direct barycentric reference and added unit tests covering culling modes, frustum rejection, stats invariants, and buffer clearing.

### 3. Splicy (`apps/splicy/src/waveform.rs`, re-exported from `apps/splicy/src/lib.rs`)
- Added `no_std`-compatible, `#![forbid(unsafe_code)]` multi-resolution `WaveformMipmap` (power-of-two pyramid of `PeakBucket { min, max, rms }` using integer `isqrt_u64`, up to `MAX_MIP_LEVELS = 12`) with O(`columns`) zoom-level queries (`select_level`, `query_samples`, `query_range`).
- Added dual-budgeted LRU `WaveformPeakCache` (`max_entries`, `max_bytes`, standard and low-memory presets, hit/miss/eviction counters, `evict_media`, `resize`) complementing Splicy's `FrameCache` for 60 fps timeline scrubbing and zooming.

## Verification

| Command | Result |
| --- | --- |
| `cargo test --locked -p sex-html -p sex-web` | PASS (all lib + integration tests; +4 `sex-html` invalidation tests, +5 `sex-web` find/scroll tests) |
| `cargo test --locked --release -p polyamour --lib` | PASS (184 passed, 0 failed, 1 ignored; +2 new `raster` tests) |
| `cargo test --locked --no-default-features --lib -p splicy` | PASS (23 passed, 0 failed; +2 new `waveform` tests) |
