# Wave 24, Lane 8 — SexCanvas CSS Filter Chain & OffscreenCanvas Blend Modes

- **Branch**: `next-wave/w24-l8-sexcanvas-filters-offscreen`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `crates/sex-canvas/src/{canvas_filters.rs,offscreen_canvas.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w24-l8-sexcanvas-filters-offscreen.md`

## Summary of Changes

1. **HTML5 Canvas2D CSS Filter Chain (`crates/sex-canvas/src/canvas_filters.rs`)**:
   - Implemented `#![no_std]` + `alloc` CSS filter parser (`parse_css_filter_list`) supporting `"none"` and all 10 filter functions (`CanvasFilter::{Blur, Brightness, Contrast, Grayscale, Saturate, Sepia, HueRotate, Invert, Opacity, DropShadow}`) with number/percentage, `px` length, angle (`deg`/`rad`/`grad`/`turn`), and CSS color (`#rgb`/`#rgba`/`#rrggbb`/`#rrggbbaa`/`rgb()`/`rgba()`/named) parsing plus structured `FilterParseError` validation.
   - Implemented `ColorMatrix` 3×3 RGB + bias + alpha-scale fusion (`ColorMatrix::compose`, `from_filter`, `apply_pixel`, `apply_buffer`) so consecutive color filters (`Brightness`, `Contrast`, `Grayscale`, `Saturate`, `Sepia`, `HueRotate`, `Invert`, `Opacity`) fuse into a single pass in `apply_filter_chain`.
   - Implemented separable 1D Gaussian blur (`gaussian_blur`) in premultiplied `0xAARRGGBB` space (exact Gaussian kernel for `sigma <= 16.0`, O(1)-per-pixel 3-pass separable sliding-window box blur for larger radii) and offset blurred drop-shadow compositing (`source_over` original foreground over shifted/blurred tinted alpha mask).
   - Added 5 unit tests covering CSS filter parsing & error rejection, color-matrix identities & fusion, exact + 3-pass box blur smoothness, and offset drop-shadow compositing.

2. **OffscreenCanvas, Transferable ImageBitmap & W3C Blend Modes (`crates/sex-canvas/src/offscreen_canvas.rs`)**:
   - Implemented `#![no_std]` + `alloc` `OffscreenCanvas` and transferable `ImageBitmap` where `transfer_to_image_bitmap()` performs a zero-copy `Option<Vec<u32>>::take()` ownership move and leaves the source canvas guarded against post-transfer access (`OffscreenCanvasError::BufferDetached`) until `reallocate()` is called; closing an `ImageBitmap` enforces `OffscreenCanvasError::BitmapClosed`.
   - Implemented all 15 `GlobalCompositeOperation` modes (`SourceOver`, `SourceIn`, `SourceOut`, `SourceAtop`, `DestinationOver`, `DestinationIn`, `DestinationOut`, `Xor`, `Copy`, `Lighter`, `Multiply`, `Screen`, `Overlay`, `Darken`, `Lighten`) via `composite_pixel` and strided/clipped `composite_buffer`, wired into `OffscreenCanvas::{fill_rect, draw_image_bitmap}` with `global_alpha` and active CSS filter chains.
   - Added 4 unit tests covering zero-copy pointer-identical `transfer_to_image_bitmap` + detached/closed guards, all 10 Porter-Duff modes, all 5 W3C separable blend modes (opaque & semi-transparent), and end-to-end filtered `OffscreenCanvas` compositing.

3. **Module Wiring (`crates/sex-canvas/src/lib.rs`)**:
   - Exported `pub mod canvas_filters;` and `pub mod offscreen_canvas;` with top-level re-exports.

## Verification Results

- `cargo check --locked -p sex-canvas` (`#![no_std]` + `alloc`): **PASS** (0 warnings in `sex-canvas`).
- `cargo test --locked -p sex-canvas`: **PASS**
  - **39/39 passed**, 0 failed, 0 ignored (9 new tests: 5 in `canvas_filters`, 4 in `offscreen_canvas`), 0 warnings in `sex-canvas`.
