# 2026-12-02 Lane 7 — Browser (Kaleidoscope/Web Engine) & Creative Suite Speed

Scope: `crates/sex-html/`, `crates/sex-web/`, `apps/polyamour/`, `apps/splicy/`.

## 1. Web Engine (`crates/sex-html/`, `crates/sex-web/`)

### `crates/sex-html/`
- **Eliminated per-element `Style::clone()` in `styles_at()`** (`crates/sex-html/src/lib.rs`): passed `parent: &Style` directly into `style::compute` instead of cloning `Style` (5 `Vec`s + `Rc`) on every DOM element.
- **Direct-mapped layout text-measurement & metrics cache (`CachingHost`)** (`crates/sex-html/src/layout.rs`): wrapped `Host` inside `layout_in` with a 512-slot FNV-1a direct-mapped `text_width` cache (strings ≤ 64 B) and 32-slot `metrics` cache. Eliminates redundant glyph/kerning walks across repeated tokens (`" "`, common words, intrinsic + line-wrap passes). Also resolved the unused `vertical_bp` warning.
- **Tests** (`crates/sex-html/tests/text_cache.rs`): verified a 40-paragraph flex document drops from 1000+ raw token measurements to `< 40` uncached `Host::text_width` calls and `<= 4` `Host::metrics` calls, plus exactness across fonts and > 64 B bypass.

### `crates/sex-web/`
- **Viewport + dirty-rect culling & clip intersection** (`crates/sex-web/src/lib.rs`):
  - Added `PaintStats` and `paint_stats()` (wrapped by `paint()`).
  - Background clear and item culling now respect `target.bounds()` (the intersection of viewport and `target.clip`), enabling true dirty-rect repaints without clearing or repainting outside pixels.
  - Added horizontal culling alongside vertical culling and intersected per-item overflow clips with `outer` instead of `.or(outer)`, culling items whose effective clip is empty.
- **Zero-redundant-shaping text paint + scratch glyph buffer + per-glyph horizontal culling**:
  - `draw_item` previously called `fonts.text_width(text, *font)` on every `Item::Text` even when neither `underline` nor `strike` was set, doubling text-shaping cost on every frame. `text_run_measured` now returns the advance width directly from the `advances` pass it already runs.
  - Reused `Fonts::glyph_scratch` across runs (eliminating per-run `Vec` allocations) and skipped glyphs outside `[bx0, bx1)` before glyph-cache lookup/rasterization.
  - Added a 512-slot direct-mapped `width_cache` on `Fonts` for `Host::text_width`.
- **Rasterizer fast paths** (`Target::fill`, `Target::coverage`, `image`):
  - `Target::fill`: slice `.fill()` fast path for opaque axis-aligned rects; rounded rects split into corner arcs and flat middle spans/rows so `corner_cover` runs only on corner pixels.
  - `Target::coverage`: pre-clamped `gy`/`gx` bounds and dedicated `smear == 0` fast path with hoisted `premul` check.
  - `image()`: 1:1 scale fast path and exact integer DDA horizontal stepping for scaled images (zero 64-bit divisions per pixel, bit-identical to integer division), with fast opaque store.
- **Bounded in-memory HTTP/asset LRU cache** (`crates/sex-web/src/cache.rs`):
  - `#![no_std]` `AssetCache` with byte-budget LRU eviction, `Cache-Control` (`max-age`, `no-store`, `no-cache`) parsing, ETag storage, and `304 Not Modified` revalidation.
- **Tests** (`crates/sex-web/tests/paint_culling.rs`, `crates/sex-web/src/cache.rs`): verified vertical/horizontal culling counts (120 items -> 6 drawn, 94 vertical culled, 20 horizontal culled), dirty-rect pixel-exactness vs full paint while preserving outside sentinel pixels, scaled image DDA bit-exactness, `Fonts::text_width` cache equivalence, and `AssetCache` LRU/freshness/revalidation.

## 2. Creative Apps (`apps/polyamour/`, `apps/splicy/`)

### `apps/polyamour/`
- **Edit Mode software rasterizer & picker optimization** (`apps/polyamour/src/editors/view3d/raster.rs`):
  - Replaced per-pixel 2D cross products (~23 FP ops/px) in `EditView::tri` with incremental barycentric edge-function stepping (3 FP adds/px), row-sliced depth/face writes, and convex scanline early-exit (`break` once a scanline exits the triangle).
  - Replaced per-vertex/per-face `hypot()` calls in `EditView::pick` with squared-distance early rejection (`dx*dx + dy*dy`).
- **Tests** (`apps/polyamour/src/editors/view3d/raster.rs`): added `incremental_tri_rasterizer_matches_direct_barycentric_reference` verifying exact face-ID and depth equivalence against the direct reference on overlapping CW/CCW triangles.

### `apps/splicy/`
- **CPU video compositor & Ken Burns hot-loop optimization** (`apps/splicy/src/compositor.rs`):
  - `composite_cpu`: pre-clamped `tx_min..tx_max` and `ty_min..ty_max` per layer, hoisted `alpha` and `BlendMode` dispatch outside the inner scanline loop, added a `BlendMode::Normal` opaque fast path (and unit-step slice zip), and replaced per-pixel 64-bit integer division with exact integer DDA stepping.
  - `sample_ken_burns_q16`: hoisted horizontal coordinate calculation into a 1D `x_lut` computed once per frame instead of `out_h` times, eliminating `out_w * (out_h - 1)` 64-bit divisions per frame (~2M divisions/frame at 1080p).
- **Tests** (`apps/splicy/src/compositor.rs`): added `composite_cpu_dda_matches_reference_across_modes_scales_and_offsets` (bit-exact across all 5 blend modes, full/quarter quality, non-unit scales, negative/positive offsets) and `ken_burns_x_lut_preserves_exact_bilinear_sampling`.

## 3. Verification

- `cargo test --locked -p sex-html -p sex-web`: all passed (including 2 new `sex-html` tests, 2 new `sex-web::cache` unit tests, 4 new `sex-web` paint culling/DDA/cache integration tests).
- `cargo test --locked --release -p polyamour --lib`: 182 passed, 0 failed, 1 ignored (including new `editors::view3d::raster::tests::incremental_tri_rasterizer_matches_direct_barycentric_reference`).
- `cargo test --locked --no-default-features --lib -p splicy`: 21 passed, 0 failed (including 2 new `compositor::tests::*`).
