# Wave 33, Lane 5 — SVG 2.0 DOM Lowering & Hardware-Accelerated `Canvas2D` Command Stream

- **Branch**: `next-wave/w33-l5-svg2-canvas2d-gpu`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `crates/sex-canvas/src/svg2_canvas2d_gpu.rs` (2,028 lines), `docs/handoff/ledger/2026-12-03-w33-l5-svg2-canvas2d-gpu.md` (`crates/sex-canvas/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **SVG 2.0 DOM Lowering & Hardware-Accelerated `Canvas2D` Command Stream (`crates/sex-canvas/src/svg2_canvas2d_gpu.rs`)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies (includes self-contained `core`-only IEEE-754 `sqrt`, `sin`/`cos`, `tan`, `atan2`, and `floor` helpers), 2,028 lines (< 2,500-line guardrail).
   - **`Path2D` Engine (`Path2D`, `PathOp`, `FillRule`, `Transform2D`, `BBox`, `CornerRadii`)**:
     - Implements `move_to`, `line_to`, `quadratic_curve_to`, `bezier_curve_to`, `arc_to`, `ellipse`, `arc`, `rect`, `round_rect` (with W3C Canvas2D / CSS Backgrounds & Borders overlapping corner-radius clamping and negative dimension normalization), `close_path`, and `add_path` with 2D affine matrix `Transform2D`.
     - Adaptive De Casteljau subdivision curve flattening (`flatten(tolerance)`) for quadratic and cubic Beziers, exact analytic Bezier derivative extrema tight bounding box (`bounding_box()`), and exact `is_point_in_path(x, y, fill_rule)` supporting both `FillRule::NonZero` (Dan Sunday winding number) and `FillRule::EvenOdd` (horizontal ray-crossing parity).
   - **Paint Styles, Compositing & `ImageBitmap` (`CanvasStyle`, `LinearGradient`, `RadialGradient`, `ConicGradient`, `CanvasPattern`, `CompositeOp`, `ImageBitmap`, `Canvas2dContext`, `Canvas2dCmd`)**:
     - Evaluates gradient color stops (`sample_gradient(t)` and spatial `sample_at(x, y)`) with `Pad` / `Repeat` / `Reflect` spread modes, clamping, and linear RGBA channel interpolation.
     - Supports Porter-Duff compositing (`SourceOver`, `SourceIn`, `DestinationOut`, `Copy`, etc.) and CSS blend modes (`Multiply`, `Screen`, `Overlay`, etc.) with `Canvas2dContext` `save()`/`restore()` state stack (auto-unwinding clip stack) and validated zero-copy `ImageBitmap` sprite blitting (`validate_blit`, `draw_image`, `close`).
   - **SVG 2.0 Lowering (`Svg2Document`, `Svg2Node`, `Svg2Defs`, `SvgClipPathDef`, `SvgFilterDef`, `SvgFilterPrimitive`)**:
     - Lowers an SVG 2.0 DOM tree into a flat GPU-ready `Vec<Canvas2dCmd>` command list.
     - Computes `viewBox` -> viewport affine transforms (`PreserveAspectRatio`: `None` | `Meet` | `Slice`), resolves `<defs>`/`<use href="#id">` with direct/indirect cycle detection (`SvgLowerError::UseCycleDetected`) and `MAX_USE_DEPTH = 16` enforcement (`SvgLowerError::MaxUseDepthExceeded`), and emits balanced `PushClip`/`PopClip` (`<clipPath>`) and `PushFilter`/`PopFilter` (`<filter>`: `FeGaussianBlur`, `FeColorMatrix`, `FeDropShadow`) render-pass commands.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-canvas/src/svg2_canvas2d_gpu.rs -o /tmp/w33_l5_test && /tmp/w33_l5_test`: **PASS**
  - **12/12 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `#![forbid(unsafe_code)]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-canvas/src/lib.rs` left untouched; ready for clean integration (`pub mod svg2_canvas2d_gpu;`).
