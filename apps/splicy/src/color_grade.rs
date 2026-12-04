// SPDX-License-Identifier: GPL-3.0-only
//! 3-way color grading, precomputed 1D LUT frame grading, and RGB/Luma histogram telemetry.
//!
//! Designed for `no_std` + `#![forbid(unsafe_code)]`:
//! - [`ColorGrade`] models exposure (EV), contrast, saturation, white-balance temperature,
//!   and 3-way `lift` (shadows), `gamma` (midtones), `gain` (highlights) RGB triples.
//! - [`GradeLut1D::bake`] precomputes 256-entry per-channel 1D LUTs plus a fixed-point Q8
//!   saturation factor for real-time RGBA8888 grading via [`GradeLut1D::apply_rgba8`].
//! - [`RgbHistogram`] accumulates 256-bin R/G/B/Rec.709-Luma histograms and computes
//!   shadow/highlight clipping percentages.

/// 3-way color grading parameters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorGrade {
    /// Exposure adjustment in stops (EV). `0.0` is neutral; `+1.0` doubles brightness.
    pub exposure_ev: f32,
    /// Contrast multiplier pivoted around mid-gray (`0.5`). `1.0` is neutral.
    pub contrast: f32,
    /// Color saturation multiplier (`0.0` = monochrome, `1.0` = neutral, `2.0` = vivid).
    pub saturation: f32,
    /// White-balance temperature shift (`-1.0` cool/blue .. `+1.0` warm/amber, `0.0` neutral).
    pub temperature: f32,
    /// Shadows (black-point) RGB offset. `[0.0, 0.0, 0.0]` is neutral.
    pub lift: [f32; 3],
    /// Midtones RGB gamma (`> 0.0`; `> 1.0` lifts midtones, `< 1.0` darkens). `[1.0; 3]` is neutral.
    pub gamma: [f32; 3],
    /// Highlights (white-point) RGB multiplier. `[1.0, 1.0, 1.0]` is neutral.
    pub gain: [f32; 3],
}

impl Default for ColorGrade {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            temperature: 0.0,
            lift: [0.0, 0.0, 0.0],
            gamma: [1.0, 1.0, 1.0],
            gain: [1.0, 1.0, 1.0],
        }
    }
}

impl ColorGrade {
    /// Returns `true` when all grading controls are effectively neutral.
    pub fn is_identity(&self) -> bool {
        const EPS: f32 = 1e-5;
        let near = |a: f32, b: f32| abs_f32(a - b) <= EPS;
        near(self.exposure_ev, 0.0)
            && near(self.contrast, 1.0)
            && near(self.saturation, 1.0)
            && near(self.temperature, 0.0)
            && near(self.lift[0], 0.0)
            && near(self.lift[1], 0.0)
            && near(self.lift[2], 0.0)
            && near(self.gamma[0], 1.0)
            && near(self.gamma[1], 1.0)
            && near(self.gamma[2], 1.0)
            && near(self.gain[0], 1.0)
            && near(self.gain[1], 1.0)
            && near(self.gain[2], 1.0)
    }

    /// Evaluates the per-channel 1D transfer curve for channel `c` (`0=R, 1=G, 2=B`) on `[0.0, 1.0]`.
    pub fn eval_channel(&self, channel: usize, x: f32) -> f32 {
        let c = channel.min(2);
        let ev = clamp_f32(self.exposure_ev, -8.0, 8.0);
        let exposure_mul = exp2_f32(ev);

        let temp = clamp_f32(self.temperature, -1.0, 1.0);
        let temp_mul = match c {
            0 => (1.0 + 0.18 * temp).max(0.0),
            1 => (1.0 + 0.02 * temp).max(0.0),
            _ => (1.0 - 0.18 * temp).max(0.0),
        };

        // 1. Exposure + white-balance temperature.
        let mut v = clamp_f32(x, 0.0, 1.0) * exposure_mul * temp_mul;

        // 2. 3-way Lift (shadows) and Gain (highlights):
        //    at v=0 -> lift[c], at v=1 -> gain[c].
        let lift = clamp_f32(self.lift[c], -1.0, 1.0);
        let gain = clamp_f32(self.gain[c], 0.0, 4.0);
        v = v * gain + lift * (1.0 - v);
        v = clamp_f32(v, 0.0, 1.0);

        // 3. Midtones gamma: v^(1 / gamma).
        let gamma = clamp_f32(self.gamma[c], 0.05, 8.0);
        if v > 0.0 && abs_f32(gamma - 1.0) > 1e-6 {
            v = pow_f32(v, 1.0 / gamma);
        }

        // 4. Contrast around 0.5 pivot.
        let contrast = clamp_f32(self.contrast, 0.0, 4.0);
        v = (v - 0.5) * contrast + 0.5;

        clamp_f32(v, 0.0, 1.0)
    }
}

/// Precomputed 256-entry per-channel 1D LUT + fixed-point Q8 saturation factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GradeLut1D {
    pub r: [u8; 256],
    pub g: [u8; 256],
    pub b: [u8; 256],
    /// Fixed-point Q8 saturation factor (`256` = `1.0` neutral, `0` = monochrome).
    pub saturation_q8: i32,
}

impl Default for GradeLut1D {
    fn default() -> Self {
        Self::identity()
    }
}

impl GradeLut1D {
    /// Returns an identity LUT (`lut[i] == i`, neutral saturation).
    pub const fn identity() -> Self {
        let mut table = [0u8; 256];
        let mut i = 0;
        while i < 256 {
            table[i] = i as u8;
            i += 1;
        }
        Self {
            r: table,
            g: table,
            b: table,
            saturation_q8: 256,
        }
    }

    /// Bakes a [`ColorGrade`] into a 256-entry per-channel 1D LUT.
    pub fn bake(grade: &ColorGrade) -> Self {
        if grade.is_identity() {
            return Self::identity();
        }
        let mut r = [0u8; 256];
        let mut g = [0u8; 256];
        let mut b = [0u8; 256];
        for i in 0..256 {
            let x = i as f32 / 255.0;
            r[i] = round_to_u8(grade.eval_channel(0, x) * 255.0);
            g[i] = round_to_u8(grade.eval_channel(1, x) * 255.0);
            b[i] = round_to_u8(grade.eval_channel(2, x) * 255.0);
        }
        let sat = clamp_f32(grade.saturation, 0.0, 4.0);
        let saturation_q8 = (sat * 256.0 + 0.5) as i32;
        Self {
            r,
            g,
            b,
            saturation_q8,
        }
    }

    /// Grades an RGBA8888 pixel buffer in place, preserving alpha bytes.
    pub fn apply_rgba8(&self, rgba: &mut [u8]) {
        if self.saturation_q8 == 256 {
            for px in rgba.chunks_exact_mut(4) {
                px[0] = self.r[px[0] as usize];
                px[1] = self.g[px[1] as usize];
                px[2] = self.b[px[2] as usize];
            }
        } else {
            let sat = self.saturation_q8;
            for px in rgba.chunks_exact_mut(4) {
                let r = self.r[px[0] as usize] as i32;
                let g = self.g[px[1] as usize] as i32;
                let b = self.b[px[2] as usize] as i32;
                // Rec.709 luma: (54*R + 183*G + 19*B + 128) >> 8.
                let luma = (54 * r + 183 * g + 19 * b + 128) >> 8;
                px[0] = (luma + (((r - luma) * sat + 128) >> 8)).clamp(0, 255) as u8;
                px[1] = (luma + (((g - luma) * sat + 128) >> 8)).clamp(0, 255) as u8;
                px[2] = (luma + (((b - luma) * sat + 128) >> 8)).clamp(0, 255) as u8;
            }
        }
    }

    /// Grades a `0xAARRGGBB` / `0x00RRGGBB` pixel buffer in place, preserving the top byte.
    pub fn apply_xrgb32(&self, pixels: &mut [u32]) {
        if self.saturation_q8 == 256 {
            for p in pixels.iter_mut() {
                let top = *p & 0xFF00_0000;
                let r = self.r[((*p >> 16) & 0xFF) as usize] as u32;
                let g = self.g[((*p >> 8) & 0xFF) as usize] as u32;
                let b = self.b[(*p & 0xFF) as usize] as u32;
                *p = top | (r << 16) | (g << 8) | b;
            }
        } else {
            let sat = self.saturation_q8;
            for p in pixels.iter_mut() {
                let top = *p & 0xFF00_0000;
                let r = self.r[((*p >> 16) & 0xFF) as usize] as i32;
                let g = self.g[((*p >> 8) & 0xFF) as usize] as i32;
                let b = self.b[(*p & 0xFF) as usize] as i32;
                let luma = (54 * r + 183 * g + 19 * b + 128) >> 8;
                let nr = (luma + (((r - luma) * sat + 128) >> 8)).clamp(0, 255) as u32;
                let ng = (luma + (((g - luma) * sat + 128) >> 8)).clamp(0, 255) as u32;
                let nb = (luma + (((b - luma) * sat + 128) >> 8)).clamp(0, 255) as u32;
                *p = top | (nr << 16) | (ng << 8) | nb;
            }
        }
    }
}

/// Shadow and highlight clipping telemetry computed from an [`RgbHistogram`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ClippingTelemetry {
    /// Percentage (`0.0..=100.0`) of pixels with any RGB channel clipped at `0`.
    pub shadow_clip_pct: f32,
    /// Percentage (`0.0..=100.0`) of pixels with any RGB channel clipped at `255`.
    pub highlight_clip_pct: f32,
    /// Percentage (`0.0..=100.0`) of pixels with `luma == 0`.
    pub luma_shadow_clip_pct: f32,
    /// Percentage (`0.0..=100.0`) of pixels with `luma == 255`.
    pub luma_highlight_clip_pct: f32,
    /// `(shadow_pct, highlight_pct)` for red channel.
    pub r_clip_pct: (f32, f32),
    /// `(shadow_pct, highlight_pct)` for green channel.
    pub g_clip_pct: (f32, f32),
    /// `(shadow_pct, highlight_pct)` for blue channel.
    pub b_clip_pct: (f32, f32),
}

/// 256-bin per-channel RGB and Rec.709 Luma histogram with clipping counters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbHistogram {
    pub r: [u32; 256],
    pub g: [u32; 256],
    pub b: [u32; 256],
    pub luma: [u32; 256],
    pub pixel_count: u64,
    pub shadow_clipped_pixels: u64,
    pub highlight_clipped_pixels: u64,
}

impl Default for RgbHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl RgbHistogram {
    /// Creates an empty histogram.
    pub const fn new() -> Self {
        Self {
            r: [0; 256],
            g: [0; 256],
            b: [0; 256],
            luma: [0; 256],
            pixel_count: 0,
            shadow_clipped_pixels: 0,
            highlight_clipped_pixels: 0,
        }
    }

    /// Resets all bins and counters to zero.
    pub fn clear(&mut self) {
        self.r.fill(0);
        self.g.fill(0);
        self.b.fill(0);
        self.luma.fill(0);
        self.pixel_count = 0;
        self.shadow_clipped_pixels = 0;
        self.highlight_clipped_pixels = 0;
    }

    /// Computes a histogram from an RGBA8888 buffer.
    pub fn from_rgba8(rgba: &[u8]) -> Self {
        let mut hist = Self::new();
        hist.accumulate_rgba8(rgba);
        hist
    }

    /// Accumulates an RGBA8888 buffer into this histogram.
    pub fn accumulate_rgba8(&mut self, rgba: &[u8]) {
        for px in rgba.chunks_exact(4) {
            let r = px[0];
            let g = px[1];
            let b = px[2];
            let luma = ((54u32 * r as u32 + 183u32 * g as u32 + 19u32 * b as u32 + 128) >> 8)
                .min(255) as usize;
            self.r[r as usize] = self.r[r as usize].saturating_add(1);
            self.g[g as usize] = self.g[g as usize].saturating_add(1);
            self.b[b as usize] = self.b[b as usize].saturating_add(1);
            self.luma[luma] = self.luma[luma].saturating_add(1);
            self.pixel_count += 1;
            if r == 0 || g == 0 || b == 0 {
                self.shadow_clipped_pixels += 1;
            }
            if r == 255 || g == 255 || b == 255 {
                self.highlight_clipped_pixels += 1;
            }
        }
    }

    /// Computes a histogram from a `0x00RRGGBB` / `0xAARRGGBB` buffer.
    pub fn from_xrgb32(pixels: &[u32]) -> Self {
        let mut hist = Self::new();
        for &p in pixels {
            let r = ((p >> 16) & 0xFF) as u8;
            let g = ((p >> 8) & 0xFF) as u8;
            let b = (p & 0xFF) as u8;
            let luma = ((54u32 * r as u32 + 183u32 * g as u32 + 19u32 * b as u32 + 128) >> 8)
                .min(255) as usize;
            hist.r[r as usize] = hist.r[r as usize].saturating_add(1);
            hist.g[g as usize] = hist.g[g as usize].saturating_add(1);
            hist.b[b as usize] = hist.b[b as usize].saturating_add(1);
            hist.luma[luma] = hist.luma[luma].saturating_add(1);
            hist.pixel_count += 1;
            if r == 0 || g == 0 || b == 0 {
                hist.shadow_clipped_pixels += 1;
            }
            if r == 255 || g == 255 || b == 255 {
                hist.highlight_clipped_pixels += 1;
            }
        }
        hist
    }

    /// Percentage (`0.0..=100.0`) of pixels with any RGB channel clipped at `0`.
    pub fn shadow_clip_percent(&self) -> f32 {
        pct(self.shadow_clipped_pixels, self.pixel_count)
    }

    /// Percentage (`0.0..=100.0`) of pixels with any RGB channel clipped at `255`.
    pub fn highlight_clip_percent(&self) -> f32 {
        pct(self.highlight_clipped_pixels, self.pixel_count)
    }

    /// Full per-channel and aggregate clipping telemetry.
    pub fn clipping(&self) -> ClippingTelemetry {
        ClippingTelemetry {
            shadow_clip_pct: self.shadow_clip_percent(),
            highlight_clip_pct: self.highlight_clip_percent(),
            luma_shadow_clip_pct: pct(self.luma[0] as u64, self.pixel_count),
            luma_highlight_clip_pct: pct(self.luma[255] as u64, self.pixel_count),
            r_clip_pct: (
                pct(self.r[0] as u64, self.pixel_count),
                pct(self.r[255] as u64, self.pixel_count),
            ),
            g_clip_pct: (
                pct(self.g[0] as u64, self.pixel_count),
                pct(self.g[255] as u64, self.pixel_count),
            ),
            b_clip_pct: (
                pct(self.b[0] as u64, self.pixel_count),
                pct(self.b[255] as u64, self.pixel_count),
            ),
        }
    }

    /// Mean Rec.709 luma in `[0.0, 255.0]`.
    pub fn mean_luma(&self) -> f32 {
        if self.pixel_count == 0 {
            return 0.0;
        }
        let mut sum: u64 = 0;
        for (bin, &count) in self.luma.iter().enumerate() {
            sum += bin as u64 * count as u64;
        }
        (sum as f64 / self.pixel_count as f64) as f32
    }

    /// Maximum bin count across R, G, B, and Luma (for UI normalization).
    pub fn peak_bin_count(&self) -> u32 {
        let mut peak = 0u32;
        for i in 0..256 {
            peak = peak
                .max(self.r[i])
                .max(self.g[i])
                .max(self.b[i])
                .max(self.luma[i]);
        }
        peak
    }
}

#[inline]
fn pct(part: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (part as f64 * 100.0 / total as f64) as f32
    }
}

// ── Pure-core no_std safe float math helpers ────────────────────────────────

#[inline]
fn abs_f32(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7FFF_FFFF)
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn round_to_u8(x: f32) -> u8 {
    clamp_f32(x, 0.0, 255.0).plus_half_to_u8()
}

trait RoundU8 {
    fn plus_half_to_u8(self) -> u8;
}

impl RoundU8 for f32 {
    #[inline]
    fn plus_half_to_u8(self) -> u8 {
        let v = (self + 0.5) as i32;
        v.clamp(0, 255) as u8
    }
}

const LN_2: f32 = core::f32::consts::LN_2;

/// Pure-core `log2(x)` for `x > 0.0` (accurate to ~1e-6).
fn log2_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return f32::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    // Mantissa m in [1.0, 2.0).
    let m = f32::from_bits((bits & 0x007F_FFFF) | (127u32 << 23));
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let ln_m = 2.0 * t * (1.0 + t2 * (1.0 / 3.0 + t2 * (1.0 / 5.0 + t2 * (1.0 / 7.0 + t2 * (1.0 / 9.0)))));
    exp as f32 + ln_m / LN_2
}

/// Pure-core `2^y` (accurate to ~1e-6 across normal LUT range).
fn exp2_f32(y: f32) -> f32 {
    if y <= -126.0 {
        return 0.0;
    }
    if y >= 127.0 {
        return f32::MAX;
    }
    let mut k = y as i32;
    if (k as f32) > y {
        k -= 1;
    }
    let f = y - k as f32; // f in [0.0, 1.0)
    let u = f * LN_2;
    // Degree-7 Taylor polynomial for e^u on [0, ln(2)).
    let poly = 1.0
        + u * (1.0
            + u * (0.5
                + u * (1.0 / 6.0
                    + u * (1.0 / 24.0
                        + u * (1.0 / 120.0 + u * (1.0 / 720.0 + u * (1.0 / 5040.0)))))));
    let scale = f32::from_bits(((k + 127) as u32) << 23);
    scale * poly
}

/// Pure-core `x^p` for `x >= 0.0`.
fn pow_f32(x: f32, p: f32) -> f32 {
    if x <= 0.0 {
        0.0
    } else if abs_f32(x - 1.0) <= 1e-7 || p == 0.0 {
        1.0
    } else {
        exp2_f32(p * log2_f32(x))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_grade_produces_exact_lut_and_preserves_rgba8() {
        let grade = ColorGrade::default();
        assert!(grade.is_identity());
        let lut = GradeLut1D::bake(&grade);
        assert_eq!(lut, GradeLut1D::identity());
        for i in 0..256 {
            assert_eq!(lut.r[i], i as u8);
            assert_eq!(lut.g[i], i as u8);
            assert_eq!(lut.b[i], i as u8);
        }

        let original = [0u8, 64, 128, 200, 255, 10, 20, 42, 123, 231, 45, 255];
        let mut buf = original;
        lut.apply_rgba8(&mut buf);
        assert_eq!(buf, original);
    }

    #[test]
    fn exposure_temperature_contrast_and_three_way_lift_gamma_gain() {
        // +1 EV roughly doubles 64 -> ~128.
        let mut g_ev = ColorGrade::default();
        g_ev.exposure_ev = 1.0;
        let lut_ev = GradeLut1D::bake(&g_ev);
        assert!((lut_ev.r[64] as i32 - 128).abs() <= 1);
        assert_eq!(lut_ev.r[200], 255);

        // Warm temperature boosts R above B on neutral gray.
        let mut g_warm = ColorGrade::default();
        g_warm.temperature = 0.8;
        let lut_warm = GradeLut1D::bake(&g_warm);
        assert!(lut_warm.r[128] > lut_warm.g[128]);
        assert!(lut_warm.g[128] > lut_warm.b[128]);

        // Lift raises black point without shifting white point; gamma > 1 lifts midtones.
        let mut g_3way = ColorGrade::default();
        g_3way.lift = [0.1, 0.0, 0.0];
        g_3way.gamma = [1.0, 1.5, 1.0];
        g_3way.gain = [1.0, 1.0, 0.8];
        let lut_3way = GradeLut1D::bake(&g_3way);
        assert!(lut_3way.r[0] >= 24 && lut_3way.r[0] <= 27);
        assert_eq!(lut_3way.r[255], 255);
        assert_eq!(lut_3way.g[0], 0);
        assert!(lut_3way.g[128] > 150);
        assert_eq!(lut_3way.g[255], 255);
        assert!((lut_3way.b[255] as i32 - 204).abs() <= 1);

        // Contrast > 1 pushes darks down and brights up around 128.
        let mut g_contrast = ColorGrade::default();
        g_contrast.contrast = 1.5;
        let lut_c = GradeLut1D::bake(&g_contrast);
        assert!(lut_c.r[64] < 64);
        assert!(lut_c.r[192] > 192);
    }

    #[test]
    fn saturation_desaturates_to_luma_and_preserves_alpha() {
        let mut grade = ColorGrade::default();
        grade.saturation = 0.0;
        let lut = GradeLut1D::bake(&grade);

        // Pure red with alpha 177 -> Rec.709 luma (~54) across R, G, B, alpha untouched.
        let mut px = [255u8, 0, 0, 177, 0, 255, 0, 99];
        lut.apply_rgba8(&mut px);
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);
        assert!((px[0] as i32 - 54).abs() <= 1);
        assert_eq!(px[3], 177);

        assert_eq!(px[4], px[5]);
        assert_eq!(px[5], px[6]);
        assert!((px[4] as i32 - 183).abs() <= 1);
        assert_eq!(px[7], 99);
    }

    #[test]
    fn rgb_histogram_bins_and_clipping_telemetry() {
        // 4 pixels:
        // 1) pure black (0,0,0) -> shadow clip (all channels + luma)
        // 2) pure white (255,255,255) -> highlight clip (all channels + luma)
        // 3) mid gray (128,128,128) -> unclipped
        // 4) red highlight + blue shadow (255,100,0) -> both shadow & highlight clip
        let frame: [u8; 16] = [
            0, 0, 0, 255,
            255, 255, 255, 255,
            128, 128, 128, 255,
            255, 100, 0, 255,
        ];
        let hist = RgbHistogram::from_rgba8(&frame);
        assert_eq!(hist.pixel_count, 4);
        assert_eq!(hist.r[0], 1);
        assert_eq!(hist.r[128], 1);
        assert_eq!(hist.r[255], 2);
        assert_eq!(hist.g[100], 1);
        assert_eq!(hist.b[0], 2);
        assert_eq!(hist.luma[0], 1);
        assert_eq!(hist.luma[255], 1);

        let clip = hist.clipping();
        assert!((clip.shadow_clip_pct - 50.0).abs() < 1e-4);
        assert!((clip.highlight_clip_pct - 50.0).abs() < 1e-4);
        assert!((clip.luma_shadow_clip_pct - 25.0).abs() < 1e-4);
        assert!((clip.luma_highlight_clip_pct - 25.0).abs() < 1e-4);
        assert!((clip.r_clip_pct.0 - 25.0).abs() < 1e-4);
        assert!((clip.r_clip_pct.1 - 50.0).abs() < 1e-4);
        assert!((clip.b_clip_pct.0 - 50.0).abs() < 1e-4);
        assert_eq!(hist.peak_bin_count(), 2);

        // Empty histogram returns 0% clipping and 0 mean luma safely.
        let empty = RgbHistogram::new();
        assert_eq!(empty.shadow_clip_percent(), 0.0);
        assert_eq!(empty.highlight_clip_percent(), 0.0);
        assert_eq!(empty.mean_luma(), 0.0);
    }
}
