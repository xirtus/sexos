// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Integer / Fixed-Point Liquid-Glass Blur & SDF Drop Shadows for SexDisplay
//! (`#![no_std]` + `alloc`, zero floating-point — `+soft-float` safe).
//!
//! Provides two core visual primitives for SexOS's desktop compositor:
//!
//! 1. **Dual-Kawase Frosted Liquid-Glass Blur**
//!    - [`dual_kawase_downsample`]: 5-tap integer downsample kernel (center weight 4,
//!      four diagonal taps weight 1, sum 8) with clamped borders.
//!    - [`dual_kawase_upsample`]: 8-tap integer upsample kernel (four cardinal taps
//!      at `2*offset` weight 1, four diagonal taps at `offset` weight 2, sum 12)
//!      with clamped borders.
//!    - [`apply_liquid_glass_panel`]: Multi-pass (`1..=4`) Kawase pyramid over a
//!      panel region with framebuffer-clamped halo, frosted tint alpha blend,
//!      optional rounded-rect SDF antialiasing, subtle specular rim, and
//!      deterministic integer spatial dither/grain.
//!
//! 2. **Signed Distance Field (SDF) Rounded-Rectangle Drop Shadow**
//!    - [`sdf_rounded_rect_q8`]: Exact Q8.8 fixed-point (`1 px = 256`) signed
//!      distance to a rounded rectangle using exact integer `isqrt_rounded_u64`
//!      for corner arcs (bit-exact 4-way mirror symmetry).
//!    - [`render_sdf_drop_shadow`]: Smooth Q16 cubic-Hermite (`smoothstep`)
//!      alpha ramp with exact corner radius, spread, blur radius, offset, and
//!      optional interior clipping.

#[cfg(all(test, not(feature = "no_std")))]
extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Fixed-point scale for SDF distances: `1.0 px = 256` (Q8.8).
pub const SDF_Q8_ONE: i32 = 256;
/// Half-pixel in Q8.8 fixed-point (`0.5 px = 128`).
pub const SDF_Q8_HALF: i32 = 128;
/// Minimum Dual-Kawase pyramid pass count.
pub const MIN_KAWASE_PASSES: u8 = 1;
/// Maximum Dual-Kawase pyramid pass count.
pub const MAX_KAWASE_PASSES: u8 = 4;

/// Axis-aligned panel rectangle in framebuffer pixel coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlassPanelRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl GlassPanelRect {
    /// Constructs a new panel rectangle.
    #[inline]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns `true` if either dimension is zero.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Clips this rectangle to `[0, fb_w) x [0, fb_h)`, returning `(x0, y0, w, h)`
    /// or `None` if completely outside or empty.
    #[inline]
    pub fn clip_to(&self, fb_w: usize, fb_h: usize) -> Option<(usize, usize, usize, usize)> {
        if self.is_empty() || fb_w == 0 || fb_h == 0 {
            return None;
        }
        let x0 = self.x.max(0) as i64;
        let y0 = self.y.max(0) as i64;
        let x1 = ((self.x as i64) + (self.width as i64)).min(fb_w as i64);
        let y1 = ((self.y as i64) + (self.height as i64)).min(fb_h as i64);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        Some((
            x0 as usize,
            y0 as usize,
            (x1 - x0) as usize,
            (y1 - y0) as usize,
        ))
    }
}

/// Configuration for [`apply_liquid_glass_panel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LiquidGlassConfig {
    /// Number of Dual-Kawase downsample/upsample passes (clamped to `1..=4`).
    pub passes: u8,
    /// Sampling tap offset in pixels (clamped to `1..=4`).
    pub offset: u8,
    /// Frosted tint color in `0xAARRGGBB`; top byte is tint blend alpha (`0..=255`).
    pub tint_argb: u32,
    /// Corner radius in pixels (`0` for sharp rectangle, `> 0` for SDF-antialiased corners).
    pub corner_radius: u32,
    /// Deterministic spatial dither/grain amplitude (`0..=12`, `0` disables grain).
    pub dither_strength: u8,
    /// Deterministic seed for integer spatial grain hash.
    pub dither_seed: u32,
    /// Subtle 1px inner specular rim highlight alpha (`0..=255`, `0` disables).
    pub specular_rim_alpha: u8,
}

impl LiquidGlassConfig {
    /// Standard dark frosted liquid-glass preset.
    #[inline]
    pub const fn frosted_dark(tint_argb: u32) -> Self {
        Self {
            passes: 2,
            offset: 1,
            tint_argb,
            corner_radius: 12,
            dither_strength: 3,
            dither_seed: 0x5E4D_1A55,
            specular_rim_alpha: 24,
        }
    }

    /// Standard light frosted liquid-glass preset.
    #[inline]
    pub const fn frosted_light(tint_argb: u32) -> Self {
        Self {
            passes: 2,
            offset: 1,
            tint_argb,
            corner_radius: 12,
            dither_strength: 2,
            dither_seed: 0x5E4D_1A55,
            specular_rim_alpha: 36,
        }
    }
}

/// Configuration for [`render_sdf_drop_shadow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DropShadowConfig {
    /// Exact corner radius of the shadow-casting rounded rectangle (in pixels).
    pub corner_radius: u32,
    /// Expansion (`> 0`) or contraction (`< 0`) of the shadow silhouette (in pixels).
    pub spread_px: i32,
    /// Softness / falloff radius in pixels (`0` = crisp 1px-AA shadow).
    pub blur_radius: u32,
    /// Horizontal offset from the panel in pixels.
    pub offset_x: i32,
    /// Vertical offset from the panel in pixels.
    pub offset_y: i32,
    /// Shadow color in `0x00RRGGBB` (typically `0x0000_0000`).
    pub color_rgb: u32,
    /// Peak shadow opacity (`0..=255`).
    pub max_alpha: u8,
    /// When `true`, skips shading pixels strictly inside the un-offset panel rect.
    pub clip_interior: bool,
}

impl DropShadowConfig {
    /// Elevated window/popover drop shadow preset.
    #[inline]
    pub const fn elevated_panel(corner_radius: u32) -> Self {
        Self {
            corner_radius,
            spread_px: 0,
            blur_radius: 16,
            offset_x: 0,
            offset_y: 8,
            color_rgb: 0x0000_0000,
            max_alpha: 112,
            clip_interior: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Pure-integer helpers
// ---------------------------------------------------------------------------

/// Clamped pixel read from a tightly packed `w x h` ARGB buffer.
#[inline]
fn sample_clamped(buf: &[u32], w: usize, h: usize, x: isize, y: isize) -> u32 {
    let cx = x.clamp(0, (w - 1) as isize) as usize;
    let cy = y.clamp(0, (h - 1) as isize) as usize;
    buf[cy * w + cx]
}

/// Straight-alpha integer blend of `fg_rgb` at opacity `alpha` over `bg_argb`.
/// Preserves destination alpha or sets `0xFF` if opaque.
#[inline]
pub const fn blend_rgb_over(bg_argb: u32, fg_rgb: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return bg_argb;
    }
    if alpha == 255 {
        return 0xFF00_0000 | (fg_rgb & 0x00FF_FFFF);
    }
    let a = alpha as u32;
    let inv = 255 - a;
    let br = (bg_argb >> 16) & 0xFF;
    let bg = (bg_argb >> 8) & 0xFF;
    let bb = bg_argb & 0xFF;
    let fr = (fg_rgb >> 16) & 0xFF;
    let fg = (fg_rgb >> 8) & 0xFF;
    let fb = fg_rgb & 0xFF;

    let r = (br * inv + fr * a + 127) / 255;
    let g = (bg * inv + fg * a + 127) / 255;
    let b = (bb * inv + fb * a + 127) / 255;
    let ba = (bg_argb >> 24) & 0xFF;
    let out_a = ba + ((255 - ba) * a + 127) / 255;
    (out_a << 24) | (r << 16) | (g << 8) | b
}

/// Deterministic integer spatial hash (SplitMix32-style) returning a signed
/// dither offset in `[-strength, +strength]` with zero mean.
#[inline]
pub const fn deterministic_grain_delta(x: u32, y: u32, seed: u32, strength: u8) -> i32 {
    if strength == 0 {
        return 0;
    }
    let mut h = x
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(y.wrapping_mul(0x85EB_CA77))
        .wrapping_add(seed.wrapping_mul(0xC2B2_AE3D));
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    // Triangular-ish TPDF distribution from two 8-bit lanes to reduce visible noise.
    let n1 = (h & 0xFF) as i32;
    let n2 = ((h >> 8) & 0xFF) as i32;
    let tri = n1 - n2; // range [-255, +255], centered at 0
    (tri * (strength as i32)) / 255
}

/// Clamps an `i32` channel value into `0..=255` in `const fn`.
#[inline]
const fn clamp_u8(v: i32) -> u32 {
    if v < 0 {
        0
    } else if v > 255 {
        255
    } else {
        v as u32
    }
}

/// Applies a signed integer offset to each RGB channel of `argb`, clamping to `0..=255`.
#[inline]
const fn apply_grain_to_argb(argb: u32, delta: i32) -> u32 {
    if delta == 0 {
        return argb;
    }
    let a = argb & 0xFF00_0000;
    let r = clamp_u8(((argb >> 16) & 0xFF) as i32 + delta);
    let g = clamp_u8(((argb >> 8) & 0xFF) as i32 + delta);
    let b = clamp_u8((argb & 0xFF) as i32 + delta);
    a | (r << 16) | (g << 8) | b
}

/// Exact integer square root rounded to the nearest integer (`round(sqrt(n))`),
/// pure integer binary algorithm (zero floating-point).
#[inline]
pub const fn isqrt_rounded_u64(n: u64) -> u64 {
    if n == 0 {
        return 0;
    }
    // Bit-by-bit exact floor(sqrt(n)).
    let mut x = n;
    let mut res = 0u64;
    let mut bit = 1u64 << 62;
    while bit > x {
        bit >>= 2;
    }
    while bit != 0 {
        if x >= res + bit {
            x -= res + bit;
            res = (res >> 1) + bit;
        } else {
            res >>= 1;
        }
        bit >>= 2;
    }
    // Round to nearest: if remainder `x > res`, then `(res + 0.5)^2 = res^2 + res + 0.25 < n`.
    if x > res {
        res + 1
    } else {
        res
    }
}

// ---------------------------------------------------------------------------
// Dual-Kawase Frosted Blur (Pure Integer)
// ---------------------------------------------------------------------------

/// Dual-Kawase 5-tap integer downsample pass with clamped borders.
///
/// Kernel weights (sum = 8):
/// - Center `(sx, sy)`: weight 4
/// - Four diagonal taps `(sx ± off, sy ± off)`: weight 1 each
///
/// Safe on zero-size and `1x1` buffers (no-op if any dimension is 0 or slice is
/// shorter than `w * h`).
pub fn dual_kawase_downsample(
    src: &[u32],
    src_w: usize,
    src_h: usize,
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    offset: usize,
) {
    if src_w == 0
        || src_h == 0
        || dst_w == 0
        || dst_h == 0
        || src.len() < src_w.saturating_mul(src_h)
        || dst.len() < dst_w.saturating_mul(dst_h)
    {
        return;
    }
    let off = offset.max(1) as isize;

    for dy in 0..dst_h {
        // Center-aligned mapping from destination pixel to source pixel.
        let sy = ((dy * src_h + (src_h / 2)) / dst_h).min(src_h - 1) as isize;
        let row_out = dy * dst_w;
        for dx in 0..dst_w {
            let sx = ((dx * src_w + (src_w / 2)) / dst_w).min(src_w - 1) as isize;

            let c = sample_clamped(src, src_w, src_h, sx, sy);
            let tl = sample_clamped(src, src_w, src_h, sx - off, sy - off);
            let tr = sample_clamped(src, src_w, src_h, sx + off, sy - off);
            let bl = sample_clamped(src, src_w, src_h, sx - off, sy + off);
            let br = sample_clamped(src, src_w, src_h, sx + off, sy + off);

            let a = (4 * ((c >> 24) & 0xFF)
                + ((tl >> 24) & 0xFF)
                + ((tr >> 24) & 0xFF)
                + ((bl >> 24) & 0xFF)
                + ((br >> 24) & 0xFF)
                + 4)
                >> 3;
            let r = (4 * ((c >> 16) & 0xFF)
                + ((tl >> 16) & 0xFF)
                + ((tr >> 16) & 0xFF)
                + ((bl >> 16) & 0xFF)
                + ((br >> 16) & 0xFF)
                + 4)
                >> 3;
            let g = (4 * ((c >> 8) & 0xFF)
                + ((tl >> 8) & 0xFF)
                + ((tr >> 8) & 0xFF)
                + ((bl >> 8) & 0xFF)
                + ((br >> 8) & 0xFF)
                + 4)
                >> 3;
            let b = (4 * (c & 0xFF)
                + (tl & 0xFF)
                + (tr & 0xFF)
                + (bl & 0xFF)
                + (br & 0xFF)
                + 4)
                >> 3;

            dst[row_out + dx] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

/// Dual-Kawase 8-tap integer upsample pass with clamped borders.
///
/// Kernel weights (sum = 12):
/// - Four cardinal taps at `(sx ± 2*off, sy)` and `(sx, sy ± 2*off)`: weight 1 each
/// - Four diagonal taps at `(sx ± off, sy ± off)`: weight 2 each
///
/// Safe on zero-size and `1x1` buffers.
pub fn dual_kawase_upsample(
    src: &[u32],
    src_w: usize,
    src_h: usize,
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    offset: usize,
) {
    if src_w == 0
        || src_h == 0
        || dst_w == 0
        || dst_h == 0
        || src.len() < src_w.saturating_mul(src_h)
        || dst.len() < dst_w.saturating_mul(dst_h)
    {
        return;
    }
    let off = offset.max(1) as isize;
    let off2 = off * 2;

    for dy in 0..dst_h {
        let sy = ((dy * src_h) / dst_h).min(src_h - 1) as isize;
        let row_out = dy * dst_w;
        for dx in 0..dst_w {
            let sx = ((dx * src_w) / dst_w).min(src_w - 1) as isize;

            let l = sample_clamped(src, src_w, src_h, sx - off2, sy);
            let r_tap = sample_clamped(src, src_w, src_h, sx + off2, sy);
            let t = sample_clamped(src, src_w, src_h, sx, sy - off2);
            let b_tap = sample_clamped(src, src_w, src_h, sx, sy + off2);

            let tl = sample_clamped(src, src_w, src_h, sx - off, sy - off);
            let tr = sample_clamped(src, src_w, src_h, sx + off, sy - off);
            let bl = sample_clamped(src, src_w, src_h, sx - off, sy + off);
            let br = sample_clamped(src, src_w, src_h, sx + off, sy + off);

            let a = (((l >> 24) & 0xFF)
                + ((r_tap >> 24) & 0xFF)
                + ((t >> 24) & 0xFF)
                + ((b_tap >> 24) & 0xFF)
                + 2 * (((tl >> 24) & 0xFF)
                    + ((tr >> 24) & 0xFF)
                    + ((bl >> 24) & 0xFF)
                    + ((br >> 24) & 0xFF))
                + 6)
                / 12;
            let r = (((l >> 16) & 0xFF)
                + ((r_tap >> 16) & 0xFF)
                + ((t >> 16) & 0xFF)
                + ((b_tap >> 16) & 0xFF)
                + 2 * (((tl >> 16) & 0xFF)
                    + ((tr >> 16) & 0xFF)
                    + ((bl >> 16) & 0xFF)
                    + ((br >> 16) & 0xFF))
                + 6)
                / 12;
            let g = (((l >> 8) & 0xFF)
                + ((r_tap >> 8) & 0xFF)
                + ((t >> 8) & 0xFF)
                + ((b_tap >> 8) & 0xFF)
                + 2 * (((tl >> 8) & 0xFF)
                    + ((tr >> 8) & 0xFF)
                    + ((bl >> 8) & 0xFF)
                    + ((br >> 8) & 0xFF))
                + 6)
                / 12;
            let b = ((l & 0xFF)
                + (r_tap & 0xFF)
                + (t & 0xFF)
                + (b_tap & 0xFF)
                + 2 * ((tl & 0xFF) + (tr & 0xFF) + (bl & 0xFF) + (br & 0xFF))
                + 6)
                / 12;

            dst[row_out + dx] = (a << 24) | (r << 16) | (g << 8) | b;
        }
    }
}

/// Applies a multi-pass (`1..=4`) Dual-Kawase frosted liquid-glass effect to a
/// panel region on the framebuffer `fb` (`0xAARRGGBB`, row stride `fb_stride`).
///
/// Steps:
/// 1. Extracts the panel region plus a clamped halo margin from `fb`.
/// 2. Runs `passes` Dual-Kawase downsample passes followed by `passes` upsample passes.
/// 3. Composites the frosted result back into `fb` with tint alpha blend,
///    deterministic integer dither/grain, optional specular rim, and optional
///    SDF-antialiased rounded corners.
///
/// Returns the number of panel pixels shaded (`0` if empty or out of bounds).
pub fn apply_liquid_glass_panel(
    fb: &mut [u32],
    fb_w: usize,
    fb_h: usize,
    fb_stride: usize,
    panel: GlassPanelRect,
    config: &LiquidGlassConfig,
) -> usize {
    if fb_w == 0 || fb_h == 0 || fb_stride < fb_w || fb.len() < fb_h.saturating_mul(fb_stride) {
        return 0;
    }
    let (px0, py0, pw, ph) = match panel.clip_to(fb_w, fb_h) {
        Some(r) => r,
        None => return 0,
    };

    let passes = config.passes.clamp(MIN_KAWASE_PASSES, MAX_KAWASE_PASSES) as usize;
    let offset = (config.offset.clamp(1, 4)) as usize;

    // Clamped halo margin around the panel so blur taps near panel edges sample
    // real neighboring desktop pixels whenever available.
    let halo = ((1usize << passes) * offset).min(32);
    let hx0 = px0.saturating_sub(halo);
    let hy0 = py0.saturating_sub(halo);
    let hx1 = (px0 + pw + halo).min(fb_w);
    let hy1 = (py0 + ph + halo).min(fb_h);
    let hw = hx1 - hx0;
    let hh = hy1 - hy0;

    // Build pyramid level dimensions: level 0 is (hw, hh), level k is ceil(prev / 2).
    let mut dims: [(usize, usize); (MAX_KAWASE_PASSES as usize) + 1] = [(0, 0); 5];
    dims[0] = (hw, hh);
    for lvl in 1..=passes {
        let (prev_w, prev_h) = dims[lvl - 1];
        dims[lvl] = (prev_w.div_ceil(2).max(1), prev_h.div_ceil(2).max(1));
    }

    // Extract level 0 from framebuffer.
    let mut cur: Vec<u32> = vec![0u32; hw * hh];
    for row in 0..hh {
        let src_start = (hy0 + row) * fb_stride + hx0;
        let dst_start = row * hw;
        cur[dst_start..dst_start + hw].copy_from_slice(&fb[src_start..src_start + hw]);
    }

    // Downsample chain: 0 -> 1 -> ... -> passes.
    for lvl in 0..passes {
        let (sw, sh) = dims[lvl];
        let (dw, dh) = dims[lvl + 1];
        let mut next = vec![0u32; dw * dh];
        dual_kawase_downsample(&cur, sw, sh, &mut next, dw, dh, offset);
        cur = next;
    }

    // Upsample chain: passes -> ... -> 1 -> 0.
    for lvl in (0..passes).rev() {
        let (sw, sh) = dims[lvl + 1];
        let (dw, dh) = dims[lvl];
        let mut next = vec![0u32; dw * dh];
        dual_kawase_upsample(&cur, sw, sh, &mut next, dw, dh, offset);
        cur = next;
    }

    // Composite blurred + tinted + grained pixels back into framebuffer.
    let tint_alpha = ((config.tint_argb >> 24) & 0xFF) as u8;
    let tint_rgb = config.tint_argb & 0x00FF_FFFF;
    let grain = config.dither_strength.min(12);
    let rim_alpha = config.specular_rim_alpha;
    let use_sdf = config.corner_radius > 0;
    let mut shaded = 0usize;

    for row in 0..ph {
        let fy = py0 + row;
        let by = fy - hy0;
        let fb_row = fy * fb_stride;
        let blur_row = by * hw;
        for col in 0..pw {
            let fx = px0 + col;
            let bx = fx - hx0;

            let (cov, is_rim) = if use_sdf {
                let d_q8 = sdf_rounded_rect_q8(fx as i32, fy as i32, panel, config.corner_radius);
                if d_q8 >= SDF_Q8_HALF {
                    continue;
                }
                let cov = if d_q8 <= -SDF_Q8_HALF {
                    255u8
                } else {
                    // Linear 1px AA coverage across [-128, +128].
                    (((SDF_Q8_HALF - d_q8) * 255 + 128) / SDF_Q8_ONE) as u8
                };
                let rim = rim_alpha > 0 && d_q8 > -SDF_Q8_ONE && d_q8 <= 0;
                (cov, rim)
            } else {
                let rim = rim_alpha > 0 && fy as i32 == panel.y;
                (255u8, rim)
            };

            if cov == 0 {
                continue;
            }

            let blurred = cur[blur_row + bx];
            let mut glass = blend_rgb_over(blurred | 0xFF00_0000, tint_rgb, tint_alpha);

            if grain > 0 {
                let delta = deterministic_grain_delta(fx as u32, fy as u32, config.dither_seed, grain);
                glass = apply_grain_to_argb(glass, delta);
            }

            if is_rim {
                glass = blend_rgb_over(glass, 0x00FF_FFFF, rim_alpha);
            }

            let dst_idx = fb_row + fx;
            if cov == 255 {
                fb[dst_idx] = glass;
            } else {
                fb[dst_idx] = blend_rgb_over(fb[dst_idx], glass & 0x00FF_FFFF, cov);
            }
            shaded += 1;
        }
    }

    shaded
}

// ---------------------------------------------------------------------------
// Pure-Integer SDF Rounded Rectangle & Drop Shadow
// ---------------------------------------------------------------------------

/// Evaluates the exact Q8.8 fixed-point (`1 px = 256`) signed distance from
/// pixel center `(px + 0.5, py + 0.5)` to a rounded rectangle `rect` with
/// corner radius `radius_px`.
///
/// - Negative values are strictly inside the rounded rectangle.
/// - `0` lies on the exact boundary.
/// - Positive values are strictly outside.
/// - Uses exact integer `isqrt_rounded_u64` (zero floating-point) and
///   pixel-center symmetry so left/right and top/bottom mirrors are bit-exact.
pub fn sdf_rounded_rect_q8(px: i32, py: i32, rect: GlassPanelRect, radius_px: u32) -> i32 {
    if rect.is_empty() {
        return i32::MAX / 2;
    }

    // Center and half-extents in Q8.8 fixed-point.
    let hx_q8 = (rect.width as i64) * (SDF_Q8_HALF as i64);
    let hy_q8 = (rect.height as i64) * (SDF_Q8_HALF as i64);
    let cx_q8 = (rect.x as i64) * (SDF_Q8_ONE as i64) + hx_q8;
    let cy_q8 = (rect.y as i64) * (SDF_Q8_ONE as i64) + hy_q8;

    let max_r_q8 = hx_q8.min(hy_q8);
    let r_q8 = ((radius_px as i64) * (SDF_Q8_ONE as i64)).min(max_r_q8);

    // Pixel center in Q8.8.
    let p_x_q8 = (px as i64) * (SDF_Q8_ONE as i64) + (SDF_Q8_HALF as i64);
    let p_y_q8 = (py as i64) * (SDF_Q8_ONE as i64) + (SDF_Q8_HALF as i64);

    // Mirror-symmetric offset from center.
    let dx = (p_x_q8 - cx_q8).abs();
    let dy = (p_y_q8 - cy_q8).abs();

    // Offset relative to inner rounded-box core.
    let qx = dx - (hx_q8 - r_q8);
    let qy = dy - (hy_q8 - r_q8);

    let ox = qx.max(0) as u64;
    let oy = qy.max(0) as u64;
    let outside = if ox == 0 {
        oy
    } else if oy == 0 {
        ox
    } else {
        isqrt_rounded_u64(ox.saturating_mul(ox).saturating_add(oy.saturating_mul(oy)))
    };

    let inside = qx.max(qy).min(0);
    let dist = (outside as i64) + inside - r_q8;
    dist.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Evaluates the pure-integer smoothstep shadow alpha (`0..=max_alpha`) for a
/// Q8.8 signed distance `d_q8` (already adjusted for spread) and `blur_radius`
/// in pixels.
///
/// Monotonically non-increasing as `d_q8` increases.
#[inline]
pub const fn shadow_alpha_from_sdf_q8(d_q8: i32, blur_radius: u32, max_alpha: u8) -> u8 {
    if max_alpha == 0 {
        return 0;
    }
    if blur_radius == 0 {
        if d_q8 <= -SDF_Q8_HALF {
            return max_alpha;
        }
        if d_q8 >= SDF_Q8_HALF {
            return 0;
        }
        let num = ((SDF_Q8_HALF - d_q8) as u64) * (max_alpha as u64) + 128;
        return (num / (SDF_Q8_ONE as u64)) as u8;
    }

    let blur_q8 = (blur_radius as i64) * (SDF_Q8_ONE as i64);
    let d = d_q8 as i64;
    if d <= -blur_q8 {
        return max_alpha;
    }
    if d >= blur_q8 {
        return 0;
    }

    // Map d in [-blur_q8, +blur_q8] -> s in [65536, 0] (Q16).
    let span = (2 * blur_q8) as u64;
    let s = (((blur_q8 - d) as u64) * 65_536) / span; // 0..=65536
    // Smoothstep: s^2 * (3 - 2s) in Q16:
    // s <= 2^16, s*s <= 2^32, (3*65536 - 2*s) <= 3*2^16 => product <= 3*2^48 (fits u64).
    let smooth_q16 = (s * s * (3 * 65_536 - 2 * s)) >> 32;
    ((smooth_q16 * (max_alpha as u64) + 32_768) >> 16) as u8
}

/// Renders a pure-integer SDF rounded-rectangle drop shadow into framebuffer
/// `fb` (`0xAARRGGBB`, row stride `fb_stride`).
///
/// Returns the number of shadow pixels shaded (`0` if empty, zero alpha, or
/// completely clipped outside the framebuffer).
pub fn render_sdf_drop_shadow(
    fb: &mut [u32],
    fb_w: usize,
    fb_h: usize,
    fb_stride: usize,
    rect: GlassPanelRect,
    shadow: &DropShadowConfig,
) -> usize {
    if rect.is_empty()
        || shadow.max_alpha == 0
        || fb_w == 0
        || fb_h == 0
        || fb_stride < fb_w
        || fb.len() < fb_h.saturating_mul(fb_stride)
    {
        return 0;
    }

    let shifted = GlassPanelRect::new(
        rect.x.saturating_add(shadow.offset_x),
        rect.y.saturating_add(shadow.offset_y),
        rect.width,
        rect.height,
    );

    // Conservative pixel bounding box of non-zero shadow alpha.
    let pad = (shadow.spread_px.max(0) as i64) + (shadow.blur_radius as i64) + 2;
    let bx0 = ((shifted.x as i64) - pad).max(0);
    let by0 = ((shifted.y as i64) - pad).max(0);
    let bx1 = ((shifted.x as i64) + (shifted.width as i64) + pad).min(fb_w as i64);
    let by1 = ((shifted.y as i64) + (shifted.height as i64) + pad).min(fb_h as i64);
    if bx1 <= bx0 || by1 <= by0 {
        return 0;
    }

    let spread_q8 = (shadow.spread_px as i64) * (SDF_Q8_ONE as i64);
    let mut shaded = 0usize;

    for fy in (by0 as usize)..(by1 as usize) {
        let fb_row = fy * fb_stride;
        for fx in (bx0 as usize)..(bx1 as usize) {
            if shadow.clip_interior {
                let inner_d = sdf_rounded_rect_q8(fx as i32, fy as i32, rect, shadow.corner_radius);
                if inner_d < 0 {
                    continue;
                }
            }
            let raw_d = sdf_rounded_rect_q8(fx as i32, fy as i32, shifted, shadow.corner_radius);
            let adj_d = ((raw_d as i64) - spread_q8).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
            let alpha = shadow_alpha_from_sdf_q8(adj_d, shadow.blur_radius, shadow.max_alpha);
            if alpha == 0 {
                continue;
            }
            let idx = fb_row + fx;
            fb[idx] = blend_rgb_over(fb[idx], shadow.color_rgb, alpha);
            shaded += 1;
        }
    }

    shaded
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn ch(px: u32, shift: u32) -> i32 {
        ((px >> shift) & 0xFF) as i32
    }

    #[test]
    fn kawase_constant_color_is_exact_with_clamped_borders() {
        let w = 16;
        let h = 16;
        let solid = 0xFF42_88C4u32;
        let src = vec![solid; w * h];
        let mut down = vec![0u32; (w / 2) * (h / 2)];
        let mut up = vec![0u32; w * h];

        dual_kawase_downsample(&src, w, h, &mut down, w / 2, h / 2, 1);
        assert!(
            down.iter().all(|&p| p == solid),
            "downsample must preserve constant color with zero border darkening"
        );

        dual_kawase_upsample(&down, w / 2, h / 2, &mut up, w, h, 1);
        assert!(
            up.iter().all(|&p| p == solid),
            "upsample must preserve constant color with zero border darkening"
        );
    }

    #[test]
    fn kawase_blur_converges_and_reduces_variance_with_passes() {
        let w = 32;
        let h = 32;
        // High-frequency checkerboard pattern.
        let mut base = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                base[y * w + x] = if (x ^ y) & 1 == 0 {
                    0xFFFF_FFFF
                } else {
                    0xFF00_0000
                };
            }
        }

        let variance = |buf: &[u32]| -> u64 {
            let mean: u64 = buf.iter().map(|&p| (p & 0xFF) as u64).sum::<u64>() / (buf.len() as u64);
            buf.iter()
                .map(|&p| {
                    let d = (p & 0xFF) as i64 - mean as i64;
                    (d * d) as u64
                })
                .sum::<u64>()
                / (buf.len() as u64)
        };

        let var0 = variance(&base);
        let mut fb1 = base.clone();
        let mut fb3 = base.clone();

        let cfg1 = LiquidGlassConfig {
            passes: 1,
            offset: 1,
            tint_argb: 0x0000_0000, // pure blur, no tint
            corner_radius: 0,
            dither_strength: 0,
            dither_seed: 0,
            specular_rim_alpha: 0,
        };
        let cfg3 = LiquidGlassConfig { passes: 3, ..cfg1 };

        let rect = GlassPanelRect::new(0, 0, w as u32, h as u32);
        assert_eq!(apply_liquid_glass_panel(&mut fb1, w, h, w, rect, &cfg1), w * h);
        assert_eq!(apply_liquid_glass_panel(&mut fb3, w, h, w, rect, &cfg3), w * h);

        let var1 = variance(&fb1);
        let var3 = variance(&fb3);
        assert!(var1 < var0 / 2, "1 pass should significantly blur checkerboard: {var1} vs {var0}");
        assert!(var3 <= var1, "3 passes should converge further than 1 pass: {var3} vs {var1}");
    }

    #[test]
    fn kawase_and_glass_handle_zero_size_and_1x1_edge_cases() {
        let mut empty: Vec<u32> = Vec::new();
        let mut one = vec![0xFFAB_CD12u32];
        let mut dst_one = vec![0u32];

        // Zero-size: must not panic.
        dual_kawase_downsample(&[], 0, 0, &mut empty, 0, 0, 1);
        dual_kawase_upsample(&[], 0, 0, &mut empty, 0, 0, 1);
        assert_eq!(
            apply_liquid_glass_panel(
                &mut empty,
                0,
                0,
                0,
                GlassPanelRect::new(0, 0, 0, 0),
                &LiquidGlassConfig::frosted_dark(0x8010_2030),
            ),
            0
        );

        // 1x1: must preserve exact color and not panic.
        dual_kawase_downsample(&one, 1, 1, &mut dst_one, 1, 1, 2);
        assert_eq!(dst_one[0], 0xFFAB_CD12);
        dual_kawase_upsample(&dst_one, 1, 1, &mut one, 1, 1, 2);
        assert_eq!(one[0], 0xFFAB_CD12);

        // 1x1 glass panel with 4 passes and tint.
        let shaded = apply_liquid_glass_panel(
            &mut one,
            1,
            1,
            1,
            GlassPanelRect::new(0, 0, 1, 1),
            &LiquidGlassConfig {
                passes: 4,
                offset: 2,
                tint_argb: 0x8020_4060,
                corner_radius: 0,
                dither_strength: 0,
                dither_seed: 1,
                specular_rim_alpha: 0,
            },
        );
        assert_eq!(shaded, 1);
        // Should be ~50% blend of 0xABCD12 and 0x204060.
        assert!((ch(one[0], 16) - 0x65).abs() <= 2);
    }

    #[test]
    fn liquid_glass_dither_is_deterministic_and_bounded() {
        let w = 24;
        let h = 24;
        let mut fb_a = vec![0xFF80_8080u32; w * h];
        let mut fb_b = vec![0xFF80_8080u32; w * h];
        let cfg = LiquidGlassConfig {
            passes: 2,
            offset: 1,
            tint_argb: 0x0080_8080,
            corner_radius: 0,
            dither_strength: 4,
            dither_seed: 0xDEAD_BEEF,
            specular_rim_alpha: 0,
        };
        let rect = GlassPanelRect::new(0, 0, w as u32, h as u32);
        apply_liquid_glass_panel(&mut fb_a, w, h, w, rect, &cfg);
        apply_liquid_glass_panel(&mut fb_b, w, h, w, rect, &cfg);
        assert_eq!(fb_a, fb_b, "deterministic grain must produce bit-identical output");

        // Every pixel must remain within ±4 of 0x80 and not all identical.
        let mut distinct = false;
        for &p in &fb_a {
            let r = ch(p, 16);
            assert!((r - 0x80).abs() <= 4, "grain exceeded strength bound: {r}");
            if r != 0x80 {
                distinct = true;
            }
        }
        assert!(distinct, "grain should introduce subtle micro-variation");
    }

    #[test]
    fn sdf_rounded_rect_has_exact_four_way_symmetry_and_sign() {
        // Test both even and odd dimensions.
        for &(w, h, r) in &[(40u32, 30u32, 8u32), (41u32, 31u32, 9u32)] {
            let rect = GlassPanelRect::new(10, 20, w, h);
            let x_end = rect.x + w as i32 - 1;
            let y_end = rect.y + h as i32 - 1;

            // Center is strictly negative (inside).
            let cx = rect.x + (w as i32) / 2;
            let cy = rect.y + (h as i32) / 2;
            assert!(sdf_rounded_rect_q8(cx, cy, rect, r) < 0);

            // Far corner outside the rounded arc is positive.
            assert!(sdf_rounded_rect_q8(rect.x, rect.y, rect, r) > 0);

            // Bit-exact 4-way mirror symmetry across the entire bounding box + margin.
            for dy in -5..(h as i32 + 5) {
                for dx in -5..(w as i32 + 5) {
                    let x = rect.x + dx;
                    let y = rect.y + dy;
                    let mx = x_end - dx;
                    let my = y_end - dy;

                    let d_tl = sdf_rounded_rect_q8(x, y, rect, r);
                    let d_tr = sdf_rounded_rect_q8(mx, y, rect, r);
                    let d_bl = sdf_rounded_rect_q8(x, my, rect, r);
                    let d_br = sdf_rounded_rect_q8(mx, my, rect, r);
                    assert_eq!(d_tl, d_tr, "horizontal symmetry failed at ({dx},{dy})");
                    assert_eq!(d_tl, d_bl, "vertical symmetry failed at ({dx},{dy})");
                    assert_eq!(d_tl, d_br, "diagonal symmetry failed at ({dx},{dy})");
                }
            }
        }
    }

    #[test]
    fn sdf_drop_shadow_alpha_is_monotonically_decreasing_outward() {
        let blur = 12u32;
        let max_a = 180u8;
        let mut prev = max_a;
        // Sweep signed distance from -blur*256 to +blur*256.
        let limit = (blur as i32) * SDF_Q8_ONE + 128;
        for d in (-limit..=limit).step_by(16) {
            let a = shadow_alpha_from_sdf_q8(d, blur, max_a);
            assert!(
                a <= prev,
                "shadow alpha must be monotonically non-increasing: at d={d}, {a} > {prev}"
            );
            prev = a;
        }
        assert_eq!(shadow_alpha_from_sdf_q8(-limit, blur, max_a), max_a);
        assert_eq!(shadow_alpha_from_sdf_q8(limit, blur, max_a), 0);

        // Render into a white framebuffer and verify darkening decreases monotonically outward.
        let w = 80;
        let h = 80;
        let mut fb = vec![0xFFFF_FFFFu32; w * h];
        let rect = GlassPanelRect::new(20, 20, 40, 40);
        let cfg = DropShadowConfig {
            corner_radius: 8,
            spread_px: 2,
            blur_radius: 10,
            offset_x: 0,
            offset_y: 0,
            color_rgb: 0x0000_0000,
            max_alpha: 160,
            clip_interior: false,
        };
        let touched = render_sdf_drop_shadow(&mut fb, w, h, w, rect, &cfg);
        assert!(touched > 0);

        // Along the horizontal centerline moving right from center (40) to edge (79):
        // white background darkened by black shadow => red channel must be non-decreasing!
        let mut prev_r = 0i32;
        for x in 40..w {
            let r = ch(fb[40 * w + x], 16);
            assert!(
                r >= prev_r,
                "shadow brightness must be non-decreasing outward at x={x}: {r} < {prev_r}"
            );
            prev_r = r;
        }
        assert_eq!(ch(fb[40 * w + 79], 16), 255, "far outside shadow must be untouched white");
    }

    #[test]
    fn isqrt_rounded_matches_exact_boundaries() {
        assert_eq!(isqrt_rounded_u64(0), 0);
        assert_eq!(isqrt_rounded_u64(1), 1);
        assert_eq!(isqrt_rounded_u64(2), 1);
        assert_eq!(isqrt_rounded_u64(3), 2);
        assert_eq!(isqrt_rounded_u64(4), 2);
        assert_eq!(isqrt_rounded_u64(65_536), 256);
        // 256^2 + 256^2 = 131_072; sqrt = 362.038... -> 362.
        assert_eq!(isqrt_rounded_u64(131_072), 362);
    }
}
