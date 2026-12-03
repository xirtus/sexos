// SPDX-License-Identifier: GPL-3.0-only
//! 256-bin RGB + Rec.709 luminance color histogram, shadow/highlight clipping
//! analysis, percentile auto-levels, and non-destructive image edit stack
//! (`ImageEditStack`) with fast LUT + pixel pipeline evaluation for View (`apps/view`).
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

// ---------------------------------------------------------------------------
// Pure-`core` floating-point helpers (no `libm` / `std` required)
// ---------------------------------------------------------------------------

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() {
        lo
    } else if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn abs_f32(x: f32) -> f32 {
    if x < 0.0 {
        -x
    } else {
        x
    }
}

#[inline]
fn floor_f32(x: f32) -> f32 {
    let i = x as i32;
    let f = i as f32;
    if x < f {
        f - 1.0
    } else {
        f
    }
}

#[inline]
fn round_u8(x: f32) -> u8 {
    let c = clamp_f32(x, 0.0, 255.0);
    (c + 0.5) as u8
}

/// Pure-`core` approximation of `2.0_f32.powf(x)` accurate to < 1e-6 on `[-20, 20]`.
#[inline]
fn exp2_f32(x: f32) -> f32 {
    let x = clamp_f32(x, -126.0, 126.0);
    let n = floor_f32(x) as i32;
    let f = x - (n as f32); // f in [0.0, 1.0)
    // 2^n via IEEE-754 single-precision exponent field
    let pow2_n = f32::from_bits(((n + 127) as u32) << 23);
    // 2^f = exp(f * ln(2)) via 6th-order Taylor polynomial on [0, ln(2)]
    const LN2: f32 = 0.693_147_2;
    let u = f * LN2;
    let u2 = u * u;
    let u3 = u2 * u;
    let u4 = u2 * u2;
    let u5 = u4 * u;
    let u6 = u3 * u3;
    let exp_u = 1.0
        + u
        + u2 * 0.5
        + u3 * (1.0 / 6.0)
        + u4 * (1.0 / 24.0)
        + u5 * (1.0 / 120.0)
        + u6 * (1.0 / 720.0);
    pow2_n * exp_u
}

/// Pure-`core` `(sin(rad), cos(rad))` using range reduction to `[-pi/2, pi/2]`.
fn sin_cos_f32(rad: f32) -> (f32, f32) {
    const PI: f32 = core::f32::consts::PI;
    const TWO_PI: f32 = 2.0 * PI;
    const HALF_PI: f32 = core::f32::consts::FRAC_PI_2;

    if rad == 0.0 {
        return (0.0, 1.0);
    }
    // Wrap to [-PI, PI]
    let k = floor_f32((rad + PI) / TWO_PI);
    let mut x = rad - k * TWO_PI;
    let mut cos_sign = 1.0f32;
    if x > HALF_PI {
        x = PI - x;
        cos_sign = -1.0;
    } else if x < -HALF_PI {
        x = -PI - x;
        cos_sign = -1.0;
    }
    let x2 = x * x;
    let sin_x = x * (1.0 - x2 * (1.0 / 6.0 - x2 * (1.0 / 120.0 - x2 * (1.0 / 5040.0))));
    let cos_x = cos_sign * (1.0 - x2 * (0.5 - x2 * (1.0 / 24.0 - x2 * (1.0 / 720.0))));
    (sin_x, cos_x)
}

/// Compute Rec.709 integer luminance in `0..=255` from 8-bit RGB:
/// `Y = 0.2126 * R + 0.7152 * G + 0.0722 * B`.
#[inline]
pub const fn rec709_luma_u8(r: u8, g: u8, b: u8) -> u8 {
    let y = (2126u32 * (r as u32) + 7152u32 * (g as u32) + 722u32 * (b as u32) + 5000) / 10000;
    if y > 255 {
        255
    } else {
        y as u8
    }
}

// ---------------------------------------------------------------------------
// 256-bin RGB + Rec.709 Luminance ColorHistogram
// ---------------------------------------------------------------------------

/// Shadow (bin 0) and highlight (bin 255) clipping percentages (`0.0..=100.0`)
/// for each RGB channel and Rec.709 luminance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipPercentages {
    pub r_shadow: f32,
    pub r_highlight: f32,
    pub g_shadow: f32,
    pub g_highlight: f32,
    pub b_shadow: f32,
    pub b_highlight: f32,
    pub luma_shadow: f32,
    pub luma_highlight: f32,
}

/// Computed black/white percentile endpoints for auto-levels stretching.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoLevels {
    pub luma_black: u8,
    pub luma_white: u8,
    pub r_black: u8,
    pub r_white: u8,
    pub g_black: u8,
    pub g_white: u8,
    pub b_black: u8,
    pub b_white: u8,
}

/// 256-bin RGB + Rec.709 Luminance histogram.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColorHistogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
    pub total_pixels: u64,
}

impl Default for ColorHistogram {
    fn default() -> Self {
        Self::empty()
    }
}

impl ColorHistogram {
    /// Create an empty histogram with zero counts.
    pub const fn empty() -> Self {
        Self {
            r: [0u32; 256],
            g: [0u32; 256],
            b: [0u32; 256],
            luma: [0u32; 256],
            total_pixels: 0,
        }
    }

    /// Accumulate a 256-bin RGB + Rec.709 luminance histogram from packed RGBA8 pixels.
    /// Trailing bytes not forming a complete 4-byte pixel are ignored.
    pub fn from_rgba(rgba: &[u8]) -> Self {
        let mut hist = Self::empty();
        for px in rgba.chunks_exact(4) {
            let r = px[0];
            let g = px[1];
            let b = px[2];
            let y = rec709_luma_u8(r, g, b);
            hist.r[r as usize] += 1;
            hist.g[g as usize] += 1;
            hist.b[b as usize] += 1;
            hist.luma[y as usize] += 1;
            hist.total_pixels += 1;
        }
        hist
    }

    /// Accumulate a histogram from packed RGBA8 pixels, skipping pixels whose alpha
    /// is strictly less than `min_alpha`.
    pub fn from_rgba_alpha_threshold(rgba: &[u8], min_alpha: u8) -> Self {
        let mut hist = Self::empty();
        for px in rgba.chunks_exact(4) {
            if px[3] < min_alpha {
                continue;
            }
            let r = px[0];
            let g = px[1];
            let b = px[2];
            let y = rec709_luma_u8(r, g, b);
            hist.r[r as usize] += 1;
            hist.g[g as usize] += 1;
            hist.b[b as usize] += 1;
            hist.luma[y as usize] += 1;
            hist.total_pixels += 1;
        }
        hist
    }

    /// Percentage (`0.0..=100.0`) of pixels clipped at shadow (bin 0) and highlight (bin 255).
    pub fn clip_percentages(&self) -> ClipPercentages {
        if self.total_pixels == 0 {
            return ClipPercentages {
                r_shadow: 0.0,
                r_highlight: 0.0,
                g_shadow: 0.0,
                g_highlight: 0.0,
                b_shadow: 0.0,
                b_highlight: 0.0,
                luma_shadow: 0.0,
                luma_highlight: 0.0,
            };
        }
        let inv = 100.0 / (self.total_pixels as f32);
        ClipPercentages {
            r_shadow: (self.r[0] as f32) * inv,
            r_highlight: (self.r[255] as f32) * inv,
            g_shadow: (self.g[0] as f32) * inv,
            g_highlight: (self.g[255] as f32) * inv,
            b_shadow: (self.b[0] as f32) * inv,
            b_highlight: (self.b[255] as f32) * inv,
            luma_shadow: (self.luma[0] as f32) * inv,
            luma_highlight: (self.luma[255] as f32) * inv,
        }
    }

    /// Mean Rec.709 luminance in `0.0..=255.0`.
    pub fn mean_luma(&self) -> f32 {
        if self.total_pixels == 0 {
            return 0.0;
        }
        let mut sum: u64 = 0;
        for (bin, &count) in self.luma.iter().enumerate() {
            sum += (bin as u64) * (count as u64);
        }
        (sum as f32) / (self.total_pixels as f32)
    }

    /// Find the bin at the given cumulative percentile (`pct` in `0.0..=100.0`).
    pub fn percentile_bin(bins: &[u32; 256], total: u64, pct: f32) -> u8 {
        if total == 0 {
            return 0;
        }
        let p = clamp_f32(pct, 0.0, 100.0);
        // Target 1-based rank in [1, total]
        let raw = ((p / 100.0) * (total as f32)) + 0.5;
        let target = clamp_f32(raw, 1.0, total as f32) as u64;
        let mut acc: u64 = 0;
        for (i, &c) in bins.iter().enumerate() {
            acc += c as u64;
            if acc >= target {
                return i as u8;
            }
        }
        255
    }

    /// Compute auto-levels endpoints for the given `[low_pct, high_pct]` percentile range.
    pub fn auto_levels_percentile(&self, low_pct: f32, high_pct: f32) -> AutoLevels {
        let lo = clamp_f32(low_pct, 0.0, 49.9);
        let hi = clamp_f32(high_pct, 50.1, 100.0);
        AutoLevels {
            luma_black: Self::percentile_bin(&self.luma, self.total_pixels, lo),
            luma_white: Self::percentile_bin(&self.luma, self.total_pixels, hi),
            r_black: Self::percentile_bin(&self.r, self.total_pixels, lo),
            r_white: Self::percentile_bin(&self.r, self.total_pixels, hi),
            g_black: Self::percentile_bin(&self.g, self.total_pixels, lo),
            g_white: Self::percentile_bin(&self.g, self.total_pixels, hi),
            b_black: Self::percentile_bin(&self.b, self.total_pixels, lo),
            b_white: Self::percentile_bin(&self.b, self.total_pixels, hi),
        }
    }

    /// Standard 1%..=99% percentile auto-levels stretch endpoints.
    pub fn auto_levels(&self) -> AutoLevels {
        self.auto_levels_percentile(1.0, 99.0)
    }
}

/// Build a 256-entry linear levels stretch LUT mapping `black..=white` onto `0..=255`.
/// If `white <= black`, returns the identity LUT.
pub fn build_levels_lut(black: u8, white: u8) -> [u8; 256] {
    let mut lut = [0u8; 256];
    if white <= black {
        for (i, slot) in lut.iter_mut().enumerate() {
            *slot = i as u8;
        }
        return lut;
    }
    let span = (white - black) as u32;
    for (i, slot) in lut.iter_mut().enumerate() {
        let v = i as u8;
        if v <= black {
            *slot = 0;
        } else if v >= white {
            *slot = 255;
        } else {
            let num = ((v - black) as u32) * 255 + (span / 2);
            *slot = (num / span).min(255) as u8;
        }
    }
    lut
}

/// Apply an `AutoLevels` stretch to packed RGBA8 pixels, preserving alpha.
/// When `per_channel` is true, R/G/B use their individual channel endpoints;
/// when false, all three channels share the luminance endpoints (preserving hue).
pub fn apply_auto_levels_rgba(rgba: &[u8], levels: &AutoLevels, per_channel: bool) -> Vec<u8> {
    let (lut_r, lut_g, lut_b) = if per_channel {
        (
            build_levels_lut(levels.r_black, levels.r_white),
            build_levels_lut(levels.g_black, levels.g_white),
            build_levels_lut(levels.b_black, levels.b_white),
        )
    } else {
        let l = build_levels_lut(levels.luma_black, levels.luma_white);
        (l, l, l)
    };
    let mut out = rgba.to_vec();
    for px in out.chunks_exact_mut(4) {
        px[0] = lut_r[px[0] as usize];
        px[1] = lut_g[px[1] as usize];
        px[2] = lut_b[px[2] as usize];
    }
    out
}

// ---------------------------------------------------------------------------
// Non-Destructive ImageEditStack & Fast LUT + Pixel Pipeline
// ---------------------------------------------------------------------------

/// Errors returned by `apply_edits_rgba`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditError {
    /// Source byte length does not equal `width * height * 4` (or overflowed).
    InvalidBufferSize,
    /// Crop rectangle is empty or lies completely outside the image bounds.
    InvalidCrop,
}

/// Pixel-space crop rectangle (top-left origin).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CropRect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

/// Result of evaluating an `ImageEditStack` onto an RGBA8 image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditedImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Precomputed per-channel 256-entry LUTs combining exposure EV, white-balance
/// temperature/tint, and contrast for O(1) per-pixel tonal evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToneLuts {
    pub r: [u8; 256],
    pub g: [u8; 256],
    pub b: [u8; 256],
}

/// Non-destructive image edit stack evaluated from an immutable source buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageEditStack {
    /// Exposure compensation in EV stops (`-5.0..=+5.0`, `0.0` = neutral).
    pub exposure_ev: f32,
    /// Contrast adjustment (`-1.0..=+1.0`, `0.0` = neutral).
    pub contrast: f32,
    /// Vibrance (selective saturation for muted tones, `-1.0..=+1.0`, `0.0` = neutral).
    pub vibrance: f32,
    /// Global saturation (`-1.0..=+1.0`, `0.0` = neutral, `-1.0` = grayscale).
    pub saturation: f32,
    /// White-balance temperature (`-1.0` cool/blue .. `+1.0` warm/amber, `0.0` = neutral).
    pub temperature: f32,
    /// White-balance tint (`-1.0` green .. `+1.0` magenta, `0.0` = neutral).
    pub tint: f32,
    /// Optional pixel-space crop rectangle applied after straighten rotation.
    pub crop: Option<CropRect>,
    /// Straighten rotation angle in degrees (`-45.0..=+45.0`, positive = CW, `0.0` = none).
    pub straighten_deg: f32,
    /// Unsharp-mask strength (`0.0..=2.0`, `0.0` = disabled).
    pub unsharp_strength: f32,
}

impl Default for ImageEditStack {
    fn default() -> Self {
        Self::identity()
    }
}

impl ImageEditStack {
    /// Construct a no-op identity edit stack.
    pub const fn identity() -> Self {
        Self {
            exposure_ev: 0.0,
            contrast: 0.0,
            vibrance: 0.0,
            saturation: 0.0,
            temperature: 0.0,
            tint: 0.0,
            crop: None,
            straighten_deg: 0.0,
            unsharp_strength: 0.0,
        }
    }

    /// Returns `true` if every edit parameter is neutral and no crop is active.
    pub fn is_identity(&self) -> bool {
        self.exposure_ev == 0.0
            && self.contrast == 0.0
            && self.vibrance == 0.0
            && self.saturation == 0.0
            && self.temperature == 0.0
            && self.tint == 0.0
            && self.crop.is_none()
            && self.straighten_deg == 0.0
            && self.unsharp_strength == 0.0
    }

    /// Return a sanitized copy with all parameters clamped to valid ranges.
    pub fn clamped(&self) -> Self {
        Self {
            exposure_ev: clamp_f32(self.exposure_ev, -5.0, 5.0),
            contrast: clamp_f32(self.contrast, -1.0, 1.0),
            vibrance: clamp_f32(self.vibrance, -1.0, 1.0),
            saturation: clamp_f32(self.saturation, -1.0, 1.0),
            temperature: clamp_f32(self.temperature, -1.0, 1.0),
            tint: clamp_f32(self.tint, -1.0, 1.0),
            crop: self.crop,
            straighten_deg: clamp_f32(self.straighten_deg, -45.0, 45.0),
            unsharp_strength: clamp_f32(self.unsharp_strength, 0.0, 2.0),
        }
    }

    /// Build 256-entry per-channel tone LUTs fusing exposure EV, temperature/tint
    /// white balance, and contrast around mid-gray (`0.5`).
    pub fn build_tone_luts(&self) -> ToneLuts {
        let s = self.clamped();
        let exp_gain = if s.exposure_ev == 0.0 {
            1.0
        } else {
            exp2_f32(s.exposure_ev)
        };
        // White balance channel multipliers (neutral at 0.0)
        let r_wb = 1.0 + s.temperature * 0.25 + s.tint * 0.12;
        let g_wb = 1.0 - s.tint * 0.20;
        let b_wb = 1.0 - s.temperature * 0.25 + s.tint * 0.12;

        // Contrast factor: 0.0 -> 1.0, +1.0 -> 2.0, -1.0 -> 0.0
        let c_factor = 1.0 + s.contrast;

        let mut luts = ToneLuts {
            r: [0u8; 256],
            g: [0u8; 256],
            b: [0u8; 256],
        };
        let eval = |v: usize, wb: f32| -> u8 {
            let norm = (v as f32) / 255.0;
            let exposed = norm * exp_gain * wb;
            let contrasted = (exposed - 0.5) * c_factor + 0.5;
            round_u8(contrasted * 255.0)
        };
        for i in 0..256 {
            luts.r[i] = eval(i, r_wb);
            luts.g[i] = eval(i, g_wb);
            luts.b[i] = eval(i, b_wb);
        }
        luts
    }
}

/// Evaluate a non-destructive `ImageEditStack` against an RGBA8 pixel buffer.
///
/// Pipeline order:
/// 1. Fast 256-entry per-channel LUT pass (exposure EV, temperature/tint, contrast).
/// 2. Vibrance & saturation pass around Rec.709 luminance (skipped if both 0).
/// 3. Straighten rotation around image center with bilinear sampling (skipped if 0 deg).
/// 4. Pixel-space crop (skipped if `None`).
/// 5. 3x3 unsharp mask pass (skipped if `unsharp_strength <= 0`).
pub fn apply_edits_rgba(
    src: &[u8],
    width: usize,
    height: usize,
    stack: &ImageEditStack,
) -> Result<EditedImage, EditError> {
    let expected = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(EditError::InvalidBufferSize)?;
    if src.len() != expected {
        return Err(EditError::InvalidBufferSize);
    }

    let s = stack.clamped();
    if s.is_identity() {
        return Ok(EditedImage {
            width,
            height,
            pixels: src.to_vec(),
        });
    }

    // 1. LUT pass (exposure, white balance, contrast)
    let has_lut_edit =
        s.exposure_ev != 0.0 || s.contrast != 0.0 || s.temperature != 0.0 || s.tint != 0.0;
    let mut buf = src.to_vec();
    if has_lut_edit {
        let luts = s.build_tone_luts();
        for px in buf.chunks_exact_mut(4) {
            px[0] = luts.r[px[0] as usize];
            px[1] = luts.g[px[1] as usize];
            px[2] = luts.b[px[2] as usize];
        }
    }

    // 2. Vibrance & Saturation pass
    if s.vibrance != 0.0 || s.saturation != 0.0 {
        for px in buf.chunks_exact_mut(4) {
            let r = (px[0] as f32) / 255.0;
            let g = (px[1] as f32) / 255.0;
            let b = (px[2] as f32) / 255.0;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let cur_sat = max_c - min_c;
            // Vibrance boosts less-saturated pixels more strongly than already vivid ones
            let vib_boost = s.vibrance * (1.0 - cur_sat);
            let sat_scale = clamp_f32(1.0 + s.saturation + vib_boost, 0.0, 3.0);
            px[0] = round_u8((luma + (r - luma) * sat_scale) * 255.0);
            px[1] = round_u8((luma + (g - luma) * sat_scale) * 255.0);
            px[2] = round_u8((luma + (b - luma) * sat_scale) * 255.0);
        }
    }

    let mut cur_w = width;
    let mut cur_h = height;

    // 3. Straighten rotation (bilinear around center)
    if abs_f32(s.straighten_deg) > 1e-4 && cur_w > 0 && cur_h > 0 {
        buf = rotate_bilinear_rgba(&buf, cur_w, cur_h, s.straighten_deg);
    }

    // 4. Crop
    if let Some(rect) = s.crop {
        if rect.width == 0 || rect.height == 0 || rect.x >= cur_w || rect.y >= cur_h {
            return Err(EditError::InvalidCrop);
        }
        let cw = rect.width.min(cur_w - rect.x);
        let ch = rect.height.min(cur_h - rect.y);
        if cw == 0 || ch == 0 {
            return Err(EditError::InvalidCrop);
        }
        let mut cropped = vec![0u8; cw * ch * 4];
        for row in 0..ch {
            let src_start = ((rect.y + row) * cur_w + rect.x) * 4;
            let dst_start = row * cw * 4;
            cropped[dst_start..dst_start + cw * 4]
                .copy_from_slice(&buf[src_start..src_start + cw * 4]);
        }
        buf = cropped;
        cur_w = cw;
        cur_h = ch;
    }

    // 5. Unsharp mask (3x3 box blur)
    if s.unsharp_strength > 0.0 && cur_w >= 3 && cur_h >= 3 {
        buf = apply_unsharp_mask_rgba(&buf, cur_w, cur_h, s.unsharp_strength);
    }

    Ok(EditedImage {
        width: cur_w,
        height: cur_h,
        pixels: buf,
    })
}

fn rotate_bilinear_rgba(src: &[u8], w: usize, h: usize, deg_cw: f32) -> Vec<u8> {
    let rad = deg_cw * (core::f32::consts::PI / 180.0);
    // Inverse-map destination -> source: rotate by -rad
    let (sin_a, cos_a) = sin_cos_f32(-rad);
    let cx = ((w as f32) - 1.0) * 0.5;
    let cy = ((h as f32) - 1.0) * 0.5;
    let mut dst = vec![0u8; w * h * 4];

    for y in 0..h {
        let dy = (y as f32) - cy;
        for x in 0..w {
            let dx = (x as f32) - cx;
            let sx = dx * cos_a - dy * sin_a + cx;
            let sy = dx * sin_a + dy * cos_a + cy;
            if sx < 0.0 || sy < 0.0 || sx > (w - 1) as f32 || sy > (h - 1) as f32 {
                continue;
            }
            let x0 = floor_f32(sx) as usize;
            let y0 = floor_f32(sy) as usize;
            let x1 = (x0 + 1).min(w - 1);
            let y1 = (y0 + 1).min(h - 1);
            let fx = sx - (x0 as f32);
            let fy = sy - (y0 as f32);

            let o00 = (y0 * w + x0) * 4;
            let o10 = (y0 * w + x1) * 4;
            let o01 = (y1 * w + x0) * 4;
            let o11 = (y1 * w + x1) * 4;
            let dst_off = (y * w + x) * 4;

            for c in 0..4 {
                let top = (src[o00 + c] as f32) * (1.0 - fx) + (src[o10 + c] as f32) * fx;
                let bot = (src[o01 + c] as f32) * (1.0 - fx) + (src[o11 + c] as f32) * fx;
                let val = top * (1.0 - fy) + bot * fy;
                dst[dst_off + c] = round_u8(val);
            }
        }
    }
    dst
}

fn apply_unsharp_mask_rgba(src: &[u8], w: usize, h: usize, strength: f32) -> Vec<u8> {
    let mut dst = src.to_vec();
    for y in 0..h {
        let ym = y.saturating_sub(1);
        let yp = (y + 1).min(h - 1);
        for x in 0..w {
            let xm = x.saturating_sub(1);
            let xp = (x + 1).min(w - 1);
            let off = (y * w + x) * 4;
            for c in 0..3 {
                let mut sum: u32 = 0;
                for ny in [ym, y, yp] {
                    for nx in [xm, x, xp] {
                        sum += src[(ny * w + nx) * 4 + c] as u32;
                    }
                }
                let blur = (sum as f32) / 9.0;
                let orig = src[off + c] as f32;
                let sharp = orig + strength * (orig - blur);
                dst[off + c] = round_u8(sharp);
            }
            dst[off + 3] = src[off + 3];
        }
    }
    dst
}

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_bins_and_rec709_luma_accuracy() {
        // 4 pixels: pure red, pure green, pure blue, pure white
        let rgba: Vec<u8> = vec![
            255, 0, 0, 255, // luma = round(0.2126 * 255) = 54
            0, 255, 0, 255, // luma = round(0.7152 * 255) = 182
            0, 0, 255, 255, // luma = round(0.0722 * 255) = 18
            255, 255, 255, 255, // luma = 255
        ];
        let h = ColorHistogram::from_rgba(&rgba);
        assert_eq!(h.total_pixels, 4);
        assert_eq!(h.r[255], 2);
        assert_eq!(h.r[0], 2);
        assert_eq!(h.g[255], 2);
        assert_eq!(h.b[255], 2);
        assert_eq!(h.luma[54], 1);
        assert_eq!(h.luma[182], 1);
        assert_eq!(h.luma[18], 1);
        assert_eq!(h.luma[255], 1);
        assert_eq!(h.luma.iter().sum::<u32>(), 4);
    }

    #[test]
    fn histogram_clipping_percentages() {
        // 10 pixels: 2 pure black, 3 pure white, 5 mid-gray (128)
        let mut rgba = Vec::new();
        for _ in 0..2 {
            rgba.extend_from_slice(&[0, 0, 0, 255]);
        }
        for _ in 0..3 {
            rgba.extend_from_slice(&[255, 255, 255, 255]);
        }
        for _ in 0..5 {
            rgba.extend_from_slice(&[128, 128, 128, 255]);
        }
        let h = ColorHistogram::from_rgba(&rgba);
        let clip = h.clip_percentages();
        assert!((clip.luma_shadow - 20.0).abs() < 1e-4);
        assert!((clip.luma_highlight - 30.0).abs() < 1e-4);
        assert!((clip.r_shadow - 20.0).abs() < 1e-4);
        assert!((clip.r_highlight - 30.0).abs() < 1e-4);
    }

    #[test]
    fn auto_levels_1_to_99_percentile_stretch() {
        // 100 pixels: 1 outlier at 10, 98 pixels linearly in 50..=200, 1 outlier at 250
        let mut rgba = Vec::with_capacity(400);
        rgba.extend_from_slice(&[10, 10, 10, 255]);
        for i in 0..98 {
            let v = (50 + (i * 150) / 97) as u8;
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
        rgba.extend_from_slice(&[250, 250, 250, 255]);

        let h = ColorHistogram::from_rgba(&rgba);
        let levels = h.auto_levels();
        // 1% of 100 = 1st pixel (10), 99% of 100 = 99th pixel (200)
        assert_eq!(levels.luma_black, 10);
        assert_eq!(levels.luma_white, 200);

        let stretched = apply_auto_levels_rgba(&rgba, &levels, false);
        assert_eq!(stretched[0], 0); // 10 -> 0
        assert_eq!(stretched[98 * 4], 255); // 200 -> 255
        assert_eq!(stretched[99 * 4], 255); // 250 clamped -> 255
    }

    #[test]
    fn edit_stack_identity_is_exact_passthrough() {
        let src: Vec<u8> = vec![12, 34, 56, 200, 210, 190, 170, 255];
        let stack = ImageEditStack::identity();
        assert!(stack.is_identity());
        let out = apply_edits_rgba(&src, 2, 1, &stack).expect("identity should succeed");
        assert_eq!(out.width, 2);
        assert_eq!(out.height, 1);
        assert_eq!(out.pixels, src);
    }

    #[test]
    fn edit_stack_exposure_ev_doubles_and_halves_luminance() {
        let src: Vec<u8> = vec![80, 100, 120, 255];
        let plus_one = ImageEditStack {
            exposure_ev: 1.0,
            ..ImageEditStack::identity()
        };
        let bright = apply_edits_rgba(&src, 1, 1, &plus_one).unwrap();
        assert!((bright.pixels[0] as i16 - 160).abs() <= 1);
        assert!((bright.pixels[1] as i16 - 200).abs() <= 1);
        assert!((bright.pixels[2] as i16 - 240).abs() <= 1);
        assert_eq!(bright.pixels[3], 255);

        let minus_one = ImageEditStack {
            exposure_ev: -1.0,
            ..ImageEditStack::identity()
        };
        let dark = apply_edits_rgba(&src, 1, 1, &minus_one).unwrap();
        assert!((dark.pixels[0] as i16 - 40).abs() <= 1);
        assert!((dark.pixels[1] as i16 - 50).abs() <= 1);
        assert!((dark.pixels[2] as i16 - 60).abs() <= 1);
    }

    #[test]
    fn edit_stack_crop_and_invalid_crop() {
        // 3x2 image with distinct R values per pixel
        let mut src = Vec::new();
        for i in 0..6u8 {
            src.extend_from_slice(&[i * 40, 10, 20, 255]);
        }
        let stack = ImageEditStack {
            crop: Some(CropRect {
                x: 1,
                y: 0,
                width: 2,
                height: 2,
            }),
            ..ImageEditStack::identity()
        };
        let out = apply_edits_rgba(&src, 3, 2, &stack).unwrap();
        assert_eq!((out.width, out.height), (2, 2));
        assert_eq!(out.pixels[0], 40); // (1,0)
        assert_eq!(out.pixels[4], 80); // (2,0)
        assert_eq!(out.pixels[8], 160); // (1,1)
        assert_eq!(out.pixels[12], 200); // (2,1)

        // Out-of-bounds crop fails cleanly
        let bad = ImageEditStack {
            crop: Some(CropRect {
                x: 5,
                y: 0,
                width: 2,
                height: 2,
            }),
            ..ImageEditStack::identity()
        };
        assert_eq!(apply_edits_rgba(&src, 3, 2, &bad), Err(EditError::InvalidCrop));
    }

    #[test]
    fn edit_stack_desaturate_and_unsharp_mask() {
        // 3x3 image with bright center pixel (200, 100, 50) on dark background (20, 20, 20)
        let mut src = vec![20u8; 3 * 3 * 4];
        for px in src.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let center = (1 * 3 + 1) * 4;
        src[center] = 200;
        src[center + 1] = 100;
        src[center + 2] = 50;

        // Full desaturation -> R == G == B at center
        let gray = apply_edits_rgba(
            &src,
            3,
            3,
            &ImageEditStack {
                saturation: -1.0,
                ..ImageEditStack::identity()
            },
        )
        .unwrap();
        assert_eq!(gray.pixels[center], gray.pixels[center + 1]);
        assert_eq!(gray.pixels[center + 1], gray.pixels[center + 2]);

        // Unsharp mask boosts center contrast above 200
        let sharp = apply_edits_rgba(
            &src,
            3,
            3,
            &ImageEditStack {
                unsharp_strength: 0.5,
                ..ImageEditStack::identity()
            },
        )
        .unwrap();
        assert!(sharp.pixels[center] > 200);
        assert_eq!(sharp.pixels[center + 3], 255);
    }

    #[test]
    fn edit_stack_white_balance_vibrance_and_straighten() {
        let src = vec![120u8, 120, 120, 255];
        let warm = apply_edits_rgba(
            &src,
            1,
            1,
            &ImageEditStack {
                temperature: 0.5,
                tint: 0.25,
                ..ImageEditStack::identity()
            },
        )
        .unwrap();
        // Warm temperature raises R above B
        assert!(warm.pixels[0] > warm.pixels[2]);

        // Straighten on a 5x5 solid image preserves center pixel
        let mut solid = vec![0u8; 5 * 5 * 4];
        for px in solid.chunks_exact_mut(4) {
            px.copy_from_slice(&[90, 140, 190, 255]);
        }
        let rot = apply_edits_rgba(
            &solid,
            5,
            5,
            &ImageEditStack {
                straighten_deg: 5.0,
                ..ImageEditStack::identity()
            },
        )
        .unwrap();
        let c = (2 * 5 + 2) * 4;
        assert_eq!(&rot.pixels[c..c + 4], &[90, 140, 190, 255]);

        // Invalid buffer size returns EditError::InvalidBufferSize
        assert_eq!(
            apply_edits_rgba(&[0u8; 3], 1, 1, &ImageEditStack::identity()),
            Err(EditError::InvalidBufferSize)
        );
    }
}
