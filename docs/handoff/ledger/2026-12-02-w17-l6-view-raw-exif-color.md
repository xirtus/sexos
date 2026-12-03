# Wave 17, Lane 6 — View Pro Color Histogram, Non-Destructive Edit Stack & Batch Export

- **Branch**: `next-wave/w17-l6-view-raw-exif-color`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/view/src/color_hist.rs`, `apps/view/src/batch_export.rs`, `apps/view/src/main.rs`, `docs/handoff/ledger/2026-12-02-w17-l6-view-raw-exif-color.md`

## Summary of Changes

1. **Color Histogram & Non-Destructive Edit Stack (`apps/view/src/color_hist.rs`)**:
   - Implemented `#![no_std]` + `alloc` 256-bin RGB + Rec.709 luminance `ColorHistogram` (`from_rgba`, `from_rgba_alpha_threshold`, `rec709_luma_u8`, `mean_luma`).
   - Added shadow/highlight clipping percentage analysis (`ClipPercentages`, `clip_percentages`) and percentile auto-levels stretch (`AutoLevels`, `auto_levels` defaulting to `1%..=99%`, `build_levels_lut`, `apply_auto_levels_rgba`).
   - Implemented non-destructive `ImageEditStack` (exposure EV, contrast, vibrance, saturation, temperature/tint, crop rect, straighten angle, unsharp-mask strength) with fused 256-entry per-channel `ToneLuts` + pixel pipeline evaluation (`apply_edits_rgba`) and pure-`core` math helpers (`exp2_f32`, `sin_cos_f32`).
   - Added 8 host unit tests covering histogram bins, Rec.709 luma, clipping ratios, 1%..=99% auto-levels, identity passthrough, exposure EV, crop & invalid crop, desaturation, unsharp mask, white balance, and straighten rotation.

2. **Batch Export & Contact-Sheet Planner (`apps/view/src/batch_export.rs`)**:
   - Implemented `ResizePolicy::{FitBox, FillCrop, Exact, Percent}` with exact aspect-ratio-preserving dimension and centered source-crop computation (`compute_output_dimensions`).
   - Implemented 9-point `WatermarkAnchor` placement, `ExportFormat::{Jpeg, Png, WebP, Bmp}` byte-budget estimation, and `BatchExportPlan` with template rendering, path-safety checks, and case-insensitive filename uniqueness validation.
   - Implemented multi-page `ContactSheetLayout` (`ContactSheetConfig`, `ContactSheetCell`) generating exact grid cell and aspect-fitted image coordinates plus output byte estimates.
   - Added 6 host unit tests covering resize policies, filename uniqueness & unsafe template rejection, watermark anchors, contact-sheet pagination/coordinates, and invalid policy/layout error handling.

3. **Module Wiring (`apps/view/src/main.rs`)**:
   - Registered `mod batch_export;` and `mod color_hist;` in `apps/view/src/main.rs`.

## Verification Results

- `rustc --edition=2021 --test apps/view/src/color_hist.rs`: **PASS** (8/8 passed)
- `rustc --edition=2021 --test apps/view/src/batch_export.rs`: **PASS** (6/6 passed)
- `rustc --edition=2021 --test apps/view/src/transforms.rs`: **PASS** (7/7 passed)
- `cargo check -p view --target x86_64-sex.json -Z build-std=core,alloc`: **PASS** (0 warnings in `view`)
