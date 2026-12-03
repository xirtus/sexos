# Wave 14 Lane 2 — SexDisplay HDR10/Wide-Gamut, Subpixel Text & VRR Pacer

- **Date**: 2026-12-02
- **Branch**: `next-wave/w14-l2-sexdisplay-hdr-vrr`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Scope**: `servers/sexdisplay/`

## Summary

Added three zero-heap, pure-integer/fixed-point (`#![no_std]`, zero soft-float) display pipeline modules to `servers/sexdisplay/` and wired them cleanly into `src/main.rs` (4,515 lines, `< 5,000` guardrail) and `src/lib.rs`:

1. **`servers/sexdisplay/src/hdr_gamut.rs` (HDR10 PQ / HLG & Display-P3 <-> sRGB)**:
   - 65-knot exact integer SMPTE ST.2084 PQ EOTF (`pq_eotf_nits_q8`) and ITU-R BT.2100 HLG inverse OETF (`hlg_inv_oetf_q16`).
   - 10-bit (`ToneMapLut10`, 1024 entries) and 12-bit (`ToneMapLut12`, 4096 entries) HDR-to-sRGB LUTs with configurable display peak nits (`250..=4000`) and paper-white reference (`80..=500`, default `203` nits) using a C1-continuous rational shoulder roll-off above paper white.
   - Display-P3 <-> sRGB 3x3 Q14 linear chromaticity matrices (`DISPLAY_P3_TO_SRGB_Q14`, `SRGB_TO_DISPLAY_P3_Q14`) with exact D65 row sums (`16384`), paired with luminance- and hue-preserving chroma gamut clipping (`gamut_clip_preserve_saturation`) and an in-place span converter (`apply_p3_to_srgb_span`).
2. **`servers/sexdisplay/src/subpixel_text.rs` (LCD RGB/BGR 3x Subpixel Text Blender)**:
   - 5-tap symmetric Gibson/FreeType intra-pixel FIR color-fringe filter (`[1, 4, 6, 4, 1] / 16`) with exact energy conservation.
   - `SubpixelOrder::Rgb | Bgr` stripe mapping, gamma-aware linear-light per-subpixel alpha blending via exact IEC 61966-2-1 integer LUTs, and zero-allocation streaming `Rgba32` (`0xAARRGGBB`) scanline writers (`blend_subpixel_scanline`, `blend_subpixel_scanline_u32`).
3. **`servers/sexdisplay/src/vrr_pacer.rs` (VRR / FreeSync / Adaptive-Sync Frame Pacer)**:
   - Q16.16 EWMA render-duration predictor (`VrrPacer`) across configurable `[min_hz..=max_hz]` windows (presets `oled_48_240`, `freesync_48_144`).
   - Automatic Low Framerate Compensation (LFC 2x/3x frame-doubling/tripling) when FPS drops below `min_hz`.
   - Frame-to-frame refresh interval slew clamping (`max_slew_us`) to prevent OLED VRR gamma flicker.

## Verification

- Host unit tests (`rustc --edition=2021 --test`): **18 passed, 0 failed**
  - `servers/sexdisplay/src/hdr_gamut.rs`: **8 passed, 0 failed**
  - `servers/sexdisplay/src/subpixel_text.rs`: **5 passed, 0 failed**
  - `servers/sexdisplay/src/vrr_pacer.rs`: **5 passed, 0 failed**
- SexOS target check (`cargo check -p sexdisplay --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`): **PASSED** (0 new warnings)
- Line-count guardrail: `servers/sexdisplay/src/main.rs` = **4,515 lines** (`< 5,000`)
