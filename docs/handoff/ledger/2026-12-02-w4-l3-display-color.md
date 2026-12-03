# Wave 4, Lane 3 — SexDisplay Night Shift, Accessibility Filters & Theme Wallpaper Cache

- **Branch**: `next-wave/w4-l3-display-color`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `servers/sexdisplay/` and `docs/handoff/ledger/2026-12-02-w4-l3-display-color.md`

## Deliverables

1. **Night Shift / Color Temperature LUT** (`servers/sexdisplay/src/color_temp.rs`)
   - `#![no_std]`, zero-heap `ColorTempLut` generating 256-entry RGB channel LUTs for `2700K..=6500K` via Tanner Helland blackbody approximation normalized to exact D65 identity at `6500K`.
   - Self-contained `#![no_std]` `ln_f32` (`< 1e-6` error, zero `libm` dependency).
   - Fast scanline `apply_span(&mut [u32])` (identity early-exit + 4x unrolled integer LUT loop, preserving upper 8 alpha/X bits) and `apply_rect`.
   - Smooth C1-continuous Q16.16 cubic Hermite dawn/dusk ramp (`smoothstep_q16`, `ramp_kelvin`, `NightShiftSchedule`).

2. **Accessibility Vision Filter** (`servers/sexdisplay/src/a11y_filter.rs`)
   - `#![no_std]`, zero-heap `VisionFilter` (`None | Grayscale | Invert | Deuteranopia | Protanopia | Tritanopia | HighContrast`).
   - Q8 fixed-point (`1.0 = 256`) 3x3 `ColorMatrixQ8` with affine bias — zero floating-point operations in the pixel loop.
   - Rec.709 grayscale (`54/256 R + 183/256 G + 19/256 B`), gray-axis-preserving CVD matrices (all rows sum to `256`), `1.5x` symmetric midpoint `HighContrast`, and bitwise XOR fast-path for `Invert` verified bit-identical to its Q8 matrix.

3. **Dynamic Theme Wallpaper Cache** (`servers/sexdisplay/src/wallpaper_cache.rs`)
   - `#![no_std]`, zero-heap procedural 4-corner bilinear + 2-orb radial mesh-glow renderer matching all 5 curated Weft themes (`Noir`, `Alabaster`, `Nord`, `Tokyo Night`, `Rose Pine`).
   - Ordered 4x4 Bayer dithering (`BAYER_4X4`, `dither_q8_pixel`) over Q8 channel precision for zero 8-bit gradient banding and noise-free exact color stops.
   - Direct-mapped fixed-capacity row cache (`WallpaperCache<MAX_W, SLOTS>`) with O(1) lookup, `blit_rect`, theme/resize invalidation, and hit/miss counters.

4. **Integration**
   - Mounted `a11y_filter`, `color_temp`, and `wallpaper_cache` in `servers/sexdisplay/src/lib.rs` (`pub mod`) and `servers/sexdisplay/src/main.rs` (`#[allow(dead_code)] mod`).

## Verification Results

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexdisplay/src/color_temp.rs` | PASS (8/8) |
| `rustc --edition=2021 --test servers/sexdisplay/src/a11y_filter.rs` | PASS (7/7) |
| `rustc --edition=2021 --test servers/sexdisplay/src/wallpaper_cache.rs` | PASS (5/5) |
| `rustc --edition=2021 --test tests/glass_panels.rs` | PASS (25/25) |
| `bash scripts/display_frame_output_host_gate.sh` | PASS (layout: 7, store: 10, va: 6, paint_batch: 14, pipeline: 13; 14/14 runtime mutants, 4/4 trait controls, 7/7 source controls) |
| `cargo check --manifest-path servers/sexdisplay/Cargo.toml --target x86_64-sex.json -Z build-std=core,alloc -Z json-target-spec --release` | PASS (0 errors, 0 new warnings) |
