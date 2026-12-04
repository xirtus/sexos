// SPDX-License-Identifier: GPL-3.0-only
//! Night Shift / Color Temperature LUT (`#![no_std]`, zero heap).
//!
//! Generates smooth 256-entry RGB channel LUTs for correlated color temperatures
//! in `2700K..=6500K` using the Tanner Helland blackbody approximation
//! normalized to exact identity at `6500K` (D65 neutral white).
//!
//! Features:
//! - Self-contained `#![no_std]` `ln_f32` (IEEE-754 range reduction + `atanh`
//!   series, `< 1e-6` error) with zero external crate dependencies (`libm`-free).
//! - Fast scanline application (`apply_span`) with identity early-exit and
//!   4x-unrolled integer LUT remapping (zero floats in the pixel loop).
//! - Preserves the upper 8 bits (`0xFF00_0000`) so both XRGB (`0x00RRGGBB`) and
//!   ARGB (`0xAARRGGBB`) framebuffers work seamlessly.
//! - Smooth C1-continuous cubic Hermite dawn/dusk ramp (`NightShiftSchedule`)
//!   in Q16.16 fixed-point.

/// Minimum supported Night Shift color temperature (warm candle/amber, 2700 K).
pub const MIN_KELVIN: u16 = 2700;
/// Maximum / neutral daylight color temperature (D65 identity, 6500 K).
pub const MAX_KELVIN: u16 = 6500;
/// Neutral daylight color temperature (exact identity LUT).
pub const NEUTRAL_KELVIN: u16 = MAX_KELVIN;
/// Default comfortable Night Shift warm target (3400 K).
pub const DEFAULT_NIGHT_KELVIN: u16 = 3400;

/// Fixed-point 1.0 in Q16.16.
pub const Q16_ONE: u32 = 1 << 16;

/// Minutes in a 24-hour day.
pub const MINUTES_PER_DAY: u16 = 24 * 60;

/// Self-contained `#![no_std]` natural logarithm for positive `f32`.
///
/// Range-reduces `x = 2^e * m` with `m in [sqrt(0.5), sqrt(2)]` using IEEE-754
/// bit manipulation and evaluates `ln(m) = 2 * (y + y^3/3 + y^5/5 + y^7/7 + y^9/9)`
/// where `y = (m - 1) / (m + 1)`. Max error is `< 1e-6` over the positive domain.
#[inline]
fn ln_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    const LN2: f32 = 0.6931_4718_056;
    const SQRT2_OVER_2: f32 = 0.7071_0678_119;

    let bits = x.to_bits();
    let mut exp = ((bits >> 23) & 0xFF) as i32 - 127;
    // Set exponent to 127 (0 unbiased) so mantissa is in [1.0, 2.0).
    let mut m = f32::from_bits((bits & 0x007F_FFFF) | (127u32 << 23));

    // Shift into [sqrt(0.5), sqrt(2)] so |y| <= 0.1716 for fast convergence.
    if m > 1.4142_1356 {
        m *= 0.5;
        exp += 1;
    } else if m < SQRT2_OVER_2 {
        m *= 2.0;
        exp -= 1;
    }

    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let y3 = y * y2;
    let y5 = y3 * y2;
    let y7 = y5 * y2;
    let y9 = y7 * y2;

    let ln_m = 2.0 * (y + y3 * (1.0 / 3.0) + y5 * (1.0 / 5.0) + y7 * (1.0 / 7.0) + y9 * (1.0 / 9.0));
    ln_m + (exp as f32) * LN2
}

/// Computes raw Tanner Helland RGB `(r, g, b)` in `[0.0, 255.0]` for `kelvin` in `2700..=6500`.
#[inline]
fn tanner_helland_raw(kelvin: u16) -> (f32, f32, f32) {
    let temp = (kelvin as f32) * 0.01;
    // For temp <= 66 (i.e. <= 6600K), red is always full scale.
    let r = 255.0f32;
    let g = (99.470_802_6 * ln_f32(temp) - 161.119_568_2).clamp(0.0, 255.0);
    let b = if temp <= 19.0 {
        0.0
    } else {
        (138.517_731_2 * ln_f32(temp - 10.0) - 305.044_792_7).clamp(0.0, 255.0)
    };
    (r, g, b)
}

/// Computes normalized RGB channel gains `(r_q16, g_q16, b_q16)` in `0..=Q16_ONE`
/// for `kelvin` clamped to `MIN_KELVIN..=MAX_KELVIN`.
///
/// Normalized against `6500K` so `6500K` yields exact `(Q16_ONE, Q16_ONE, Q16_ONE)`.
pub fn channel_gains_q16(kelvin: u16) -> (u32, u32, u32) {
    let k = kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
    if k >= MAX_KELVIN {
        return (Q16_ONE, Q16_ONE, Q16_ONE);
    }

    let (r_ref, g_ref, b_ref) = tanner_helland_raw(MAX_KELVIN);
    let (r_raw, g_raw, b_raw) = tanner_helland_raw(k);

    let to_q16 = |val: f32, ref_val: f32| -> u32 {
        let ratio = (val / ref_val).clamp(0.0, 1.0);
        let scaled = (ratio * (Q16_ONE as f32) + 0.5) as u32;
        if scaled > Q16_ONE { Q16_ONE } else { scaled }
    };

    (to_q16(r_raw, r_ref), to_q16(g_raw, g_ref), to_q16(b_raw, b_ref))
}

/// Builds a 256-entry identity table `[0, 1, ..., 255]` at compile time.
const fn identity_channel() -> [u8; 256] {
    let mut lut = [0u8; 256];
    let mut i = 0usize;
    while i < 256 {
        lut[i] = i as u8;
        i += 1;
    }
    lut
}

/// Builds a 256-entry linear channel LUT from a Q16.16 gain (`0..=Q16_ONE`).
#[inline]
fn build_channel_lut(gain_q16: u32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let g = gain_q16.min(Q16_ONE);
    let mut i = 0usize;
    while i < 256 {
        let v = ((i as u32 * g + (Q16_ONE >> 1)) >> 16).min(255);
        lut[i] = v as u8;
        i += 1;
    }
    lut
}

/// 256-entry per-channel RGB color temperature LUT for Night Shift.
///
/// Zero heap, `Copy`-able (772 bytes), and branch-free in the hot scanline loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTempLut {
    kelvin: u16,
    identity: bool,
    pub r: [u8; 256],
    pub g: [u8; 256],
    pub b: [u8; 256],
}

impl Default for ColorTempLut {
    fn default() -> Self {
        Self::identity()
    }
}

impl ColorTempLut {
    /// Exact identity LUT (`6500K` daylight neutral, zero-cost no-op on `apply_span`).
    pub const fn identity() -> Self {
        let id = identity_channel();
        Self {
            kelvin: NEUTRAL_KELVIN,
            identity: true,
            r: id,
            g: id,
            b: id,
        }
    }

    /// Generates a smooth 256-entry RGB channel LUT for `kelvin` (clamped to `2700..=6500`).
    pub fn from_kelvin(kelvin: u16) -> Self {
        let k = kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
        if k >= MAX_KELVIN {
            return Self::identity();
        }
        let (rq, gq, bq) = channel_gains_q16(k);
        let identity = rq == Q16_ONE && gq == Q16_ONE && bq == Q16_ONE;
        Self {
            kelvin: k,
            identity,
            r: build_channel_lut(rq),
            g: build_channel_lut(gq),
            b: build_channel_lut(bq),
        }
    }

    /// Generates a LUT blending between neutral `6500K` (`strength_u8 = 0`) and
    /// `target_kelvin` (`strength_u8 = 255`).
    pub fn from_kelvin_strength(target_kelvin: u16, strength_u8: u8) -> Self {
        if strength_u8 == 0 {
            return Self::identity();
        }
        let clamped = target_kelvin.clamp(MIN_KELVIN, MAX_KELVIN);
        let delta = (MAX_KELVIN - clamped) as u32;
        let blended = MAX_KELVIN as u32 - ((delta * (strength_u8 as u32) + 127) / 255);
        Self::from_kelvin(blended as u16)
    }

    /// Effective clamped color temperature in Kelvin (`2700..=6500`).
    #[inline]
    pub const fn kelvin(&self) -> u16 {
        self.kelvin
    }

    /// True if this LUT is an exact identity transform (`apply_span` is a no-op).
    #[inline]
    pub const fn is_identity(&self) -> bool {
        self.identity
    }

    /// Maximum white-point output `(r, g, b)` at full input `(255, 255, 255)`.
    #[inline]
    pub const fn white_point(&self) -> (u8, u8, u8) {
        (self.r[255], self.g[255], self.b[255])
    }

    /// Applies the color temperature LUT to a single `0xAARRGGBB` / `0x00RRGGBB` pixel,
    /// preserving the top 8 bits verbatim.
    #[inline(always)]
    pub fn apply_pixel(&self, px: u32) -> u32 {
        let a = px & 0xFF00_0000;
        let r = self.r[((px >> 16) & 0xFF) as usize] as u32;
        let g = self.g[((px >> 8) & 0xFF) as usize] as u32;
        let b = self.b[(px & 0xFF) as usize] as u32;
        a | (r << 16) | (g << 8) | b
    }

    /// Applies the LUT in-place across a scanline of XRGB/ARGB pixels.
    ///
    /// Fast-paths identity (`6500K`) with an immediate return, and unrolls 4 pixels
    /// per iteration to expose instruction-level parallelism.
    #[inline]
    pub fn apply_span(&self, pixels: &mut [u32]) {
        if self.identity {
            return;
        }
        let r_lut = &self.r;
        let g_lut = &self.g;
        let b_lut = &self.b;

        let mut chunks = pixels.chunks_exact_mut(4);
        for chunk in &mut chunks {
            let p0 = chunk[0];
            let p1 = chunk[1];
            let p2 = chunk[2];
            let p3 = chunk[3];

            chunk[0] = (p0 & 0xFF00_0000)
                | ((r_lut[((p0 >> 16) & 0xFF) as usize] as u32) << 16)
                | ((g_lut[((p0 >> 8) & 0xFF) as usize] as u32) << 8)
                | (b_lut[(p0 & 0xFF) as usize] as u32);
            chunk[1] = (p1 & 0xFF00_0000)
                | ((r_lut[((p1 >> 16) & 0xFF) as usize] as u32) << 16)
                | ((g_lut[((p1 >> 8) & 0xFF) as usize] as u32) << 8)
                | (b_lut[(p1 & 0xFF) as usize] as u32);
            chunk[2] = (p2 & 0xFF00_0000)
                | ((r_lut[((p2 >> 16) & 0xFF) as usize] as u32) << 16)
                | ((g_lut[((p2 >> 8) & 0xFF) as usize] as u32) << 8)
                | (b_lut[(p2 & 0xFF) as usize] as u32);
            chunk[3] = (p3 & 0xFF00_0000)
                | ((r_lut[((p3 >> 16) & 0xFF) as usize] as u32) << 16)
                | ((g_lut[((p3 >> 8) & 0xFF) as usize] as u32) << 8)
                | (b_lut[(p3 & 0xFF) as usize] as u32);
        }

        for px in chunks.into_remainder() {
            let p = *px;
            *px = (p & 0xFF00_0000)
                | ((r_lut[((p >> 16) & 0xFF) as usize] as u32) << 16)
                | ((g_lut[((p >> 8) & 0xFF) as usize] as u32) << 8)
                | (b_lut[(p & 0xFF) as usize] as u32);
        }
    }

    /// Applies the LUT in-place over a rectangular region `(x, y, w, h)` in a
    /// strided framebuffer. Clamps cleanly if the rect exceeds buffer bounds.
    pub fn apply_rect(
        &self,
        fb: &mut [u32],
        stride: usize,
        x: usize,
        y: usize,
        w: usize,
        h: usize,
    ) {
        if self.identity || stride == 0 || w == 0 || h == 0 || x >= stride {
            return;
        }
        let max_w = w.min(stride - x);
        let max_rows = fb.len() / stride;
        let y_end = y.saturating_add(h).min(max_rows);
        for row in y..y_end {
            let start = row * stride + x;
            self.apply_span(&mut fb[start..start + max_w]);
        }
    }
}

/// Cubic Hermite smoothstep `3t^2 - 2t^3` in Q16.16 (`0..=Q16_ONE`).
///
/// Guarantees `f(0) = 0`, `f(1) = 1`, `f(0.5) = 0.5`, monotonicity, and zero
/// slope at both endpoints so dawn/dusk transitions feel imperceptibly smooth.
#[inline]
pub const fn smoothstep_q16(t_q16: u32) -> u32 {
    if t_q16 == 0 {
        return 0;
    }
    if t_q16 >= Q16_ONE {
        return Q16_ONE;
    }
    let t = t_q16 as u64;
    let t2 = (t * t) >> 16; // Q16
    let three_minus_2t = (3 * Q16_ONE as u64) - 2 * t; // Q16
    let res = (t2 * three_minus_2t + (Q16_ONE as u64 >> 1)) >> 16;
    if res > Q16_ONE as u64 {
        Q16_ONE
    } else {
        res as u32
    }
}

/// Smoothly interpolates between `from_kelvin` and `to_kelvin` using
/// `smoothstep_q16(progress_q16)` (`progress_q16` in `0..=Q16_ONE`).
#[inline]
pub const fn ramp_kelvin(from_kelvin: u16, to_kelvin: u16, progress_q16: u32) -> u16 {
    let s = smoothstep_q16(progress_q16) as i64;
    let a = from_kelvin as i64;
    let b = to_kelvin as i64;
    let diff = b - a;
    let interp = if diff >= 0 {
        a + ((diff * s + (Q16_ONE as i64 >> 1)) >> 16)
    } else {
        a - (((-diff) * s + (Q16_ONE as i64 >> 1)) >> 16)
    };
    if interp < MIN_KELVIN as i64 {
        MIN_KELVIN
    } else if interp > MAX_KELVIN as i64 {
        MAX_KELVIN
    } else {
        interp as u16
    }
}

/// Dawn/dusk automatic Night Shift schedule (times in minutes since midnight, `0..1440`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NightShiftSchedule {
    /// Daytime color temperature (typically `6500K`).
    pub day_kelvin: u16,
    /// Nighttime warm color temperature (typically `3400K` or `2700K`).
    pub night_kelvin: u16,
    /// Minute when evening warm-down begins (e.g. `19:00` = `1140`).
    pub dusk_start_min: u16,
    /// Minute when evening warm-down finishes (e.g. `20:00` = `1200`).
    pub dusk_end_min: u16,
    /// Minute when morning cool-up begins (e.g. `06:00` = `360`).
    pub dawn_start_min: u16,
    /// Minute when morning cool-up finishes (e.g. `07:00` = `420`).
    pub dawn_end_min: u16,
}

impl Default for NightShiftSchedule {
    fn default() -> Self {
        Self::standard()
    }
}

impl NightShiftSchedule {
    /// Standard schedule: `6500K` day -> `3400K` night, dusk 19:00..20:00, dawn 06:00..07:00.
    pub const fn standard() -> Self {
        Self {
            day_kelvin: NEUTRAL_KELVIN,
            night_kelvin: DEFAULT_NIGHT_KELVIN,
            dusk_start_min: 19 * 60,
            dusk_end_min: 20 * 60,
            dawn_start_min: 6 * 60,
            dawn_end_min: 7 * 60,
        }
    }

    /// Computes the smooth color temperature (Kelvin) at `minute_of_day` (wrapped mod 1440).
    pub const fn kelvin_at_minute(&self, minute_of_day: u16) -> u16 {
        let m = minute_of_day % MINUTES_PER_DAY;
        let day_k = if self.day_kelvin < MIN_KELVIN {
            MIN_KELVIN
        } else if self.day_kelvin > MAX_KELVIN {
            MAX_KELVIN
        } else {
            self.day_kelvin
        };
        let night_k = if self.night_kelvin < MIN_KELVIN {
            MIN_KELVIN
        } else if self.night_kelvin > MAX_KELVIN {
            MAX_KELVIN
        } else {
            self.night_kelvin
        };

        // Dawn ramp: [dawn_start_min, dawn_end_min)
        if m >= self.dawn_start_min && m < self.dawn_end_min {
            let span = (self.dawn_end_min - self.dawn_start_min) as u32;
            let elapsed = (m - self.dawn_start_min) as u32;
            let progress_q16 = (elapsed * Q16_ONE) / span;
            return ramp_kelvin(night_k, day_k, progress_q16);
        }

        // Daytime plateau: [dawn_end_min, dusk_start_min)
        if m >= self.dawn_end_min && m < self.dusk_start_min {
            return day_k;
        }

        // Dusk ramp: [dusk_start_min, dusk_end_min)
        if m >= self.dusk_start_min && m < self.dusk_end_min {
            let span = (self.dusk_end_min - self.dusk_start_min) as u32;
            let elapsed = (m - self.dusk_start_min) as u32;
            let progress_q16 = (elapsed * Q16_ONE) / span;
            return ramp_kelvin(day_k, night_k, progress_q16);
        }

        // Nighttime plateau: [dusk_end_min, 1440) U [0, dawn_start_min)
        night_k
    }

    /// Builds the active [`ColorTempLut`] for `minute_of_day`.
    pub fn lut_at_minute(&self, minute_of_day: u16) -> ColorTempLut {
        ColorTempLut::from_kelvin(self.kelvin_at_minute(minute_of_day))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_at_6500k_is_exact_passthrough() {
        let lut = ColorTempLut::from_kelvin(6500);
        assert!(lut.is_identity());
        assert_eq!(lut.kelvin(), 6500);
        assert_eq!(lut.white_point(), (255, 255, 255));
        for i in 0..256usize {
            assert_eq!(lut.r[i], i as u8);
            assert_eq!(lut.g[i], i as u8);
            assert_eq!(lut.b[i], i as u8);
        }

        let mut span = [0x0012_3456, 0xFFAB_CDEF, 0x0000_0000, 0x00FF_FFFF, 0x8042_7799];
        let orig = span;
        lut.apply_span(&mut span);
        assert_eq!(span, orig);
    }

    #[test]
    fn kelvin_clamps_to_supported_range() {
        let low = ColorTempLut::from_kelvin(1000);
        let min = ColorTempLut::from_kelvin(MIN_KELVIN);
        assert_eq!(low, min);
        assert_eq!(low.kelvin(), MIN_KELVIN);

        let high = ColorTempLut::from_kelvin(12000);
        assert!(high.is_identity());
        assert_eq!(high.kelvin(), MAX_KELVIN);
    }

    #[test]
    fn warm_2700k_attenuates_blue_more_than_green_and_preserves_red() {
        let lut = ColorTempLut::from_kelvin(2700);
        assert!(!lut.is_identity());
        let (r, g, b) = lut.white_point();
        assert_eq!(r, 255);
        assert!(g > 150 && g < 185, "expected warm green ~167, got {g}");
        assert!(b > 70 && b < 110, "expected warm blue ~89, got {b}");
        assert!(r > g && g > b);
    }

    #[test]
    fn channels_are_monotonic_in_value_and_temperature() {
        let mut prev_wp = (0u8, 0u8, 0u8);
        for k in (MIN_KELVIN..=MAX_KELVIN).step_by(100) {
            let lut = ColorTempLut::from_kelvin(k);
            // Each channel LUT must be non-decreasing across 0..256 and map 0 -> 0.
            assert_eq!(lut.r[0], 0);
            assert_eq!(lut.g[0], 0);
            assert_eq!(lut.b[0], 0);
            for i in 1..256 {
                assert!(lut.r[i] >= lut.r[i - 1]);
                assert!(lut.g[i] >= lut.g[i - 1]);
                assert!(lut.b[i] >= lut.b[i - 1]);
            }
            // As temperature rises toward 6500K, green and blue white-point gains rise monotonically.
            let wp = lut.white_point();
            assert!(wp.0 >= prev_wp.0);
            assert!(wp.1 >= prev_wp.1);
            assert!(wp.2 >= prev_wp.2);
            prev_wp = wp;
        }
    }

    #[test]
    fn apply_span_matches_apply_pixel_and_preserves_alpha() {
        let lut = ColorTempLut::from_kelvin(3400);
        let mut pixels = [0u32; 19]; // non-multiple of 4 to exercise both unrolled and remainder loops
        for (i, px) in pixels.iter_mut().enumerate() {
            let a = ((i * 13) & 0xFF) as u32;
            let r = ((i * 29) & 0xFF) as u32;
            let g = ((i * 47) & 0xFF) as u32;
            let b = ((i * 71) & 0xFF) as u32;
            *px = (a << 24) | (r << 16) | (g << 8) | b;
        }
        let expected: [u32; 19] = core::array::from_fn(|i| lut.apply_pixel(pixels[i]));
        lut.apply_span(&mut pixels);
        assert_eq!(pixels, expected);
        for (i, &px) in pixels.iter().enumerate() {
            assert_eq!(px >> 24, ((i * 13) & 0xFF) as u32, "alpha must be preserved");
        }
    }

    #[test]
    fn apply_rect_only_modifies_target_region() {
        let lut = ColorTempLut::from_kelvin(2700);
        let stride = 8;
        let height = 6;
        let mut fb = [0x00FF_FFFFu32; 48];
        lut.apply_rect(&mut fb, stride, 2, 1, 4, 3);
        let warm_white = lut.apply_pixel(0x00FF_FFFF);
        for y in 0..height {
            for x in 0..stride {
                let inside = (2..6).contains(&x) && (1..4).contains(&y);
                let expected = if inside { warm_white } else { 0x00FF_FFFF };
                assert_eq!(fb[y * stride + x], expected, "mismatch at ({x}, {y})");
            }
        }
    }

    #[test]
    fn strength_blend_endpoints_and_midpoint() {
        assert!(ColorTempLut::from_kelvin_strength(2700, 0).is_identity());
        assert_eq!(
            ColorTempLut::from_kelvin_strength(2700, 255),
            ColorTempLut::from_kelvin(2700)
        );
        let mid = ColorTempLut::from_kelvin_strength(2700, 128);
        assert!(mid.kelvin() > 4400 && mid.kelvin() < 4800);
    }

    #[test]
    fn dawn_dusk_schedule_is_smooth_and_continuous() {
        let sched = NightShiftSchedule::standard();
        // Midday is neutral 6500K.
        assert_eq!(sched.kelvin_at_minute(12 * 60), 6500);
        // Midnight is warm 3400K.
        assert_eq!(sched.kelvin_at_minute(0), 3400);
        assert_eq!(sched.kelvin_at_minute(23 * 60), 3400);

        // Dusk (19:00..20:00) monotonically cools from 6500K down to 3400K.
        let mut prev = sched.kelvin_at_minute(sched.dusk_start_min);
        assert_eq!(prev, 6500);
        for m in (sched.dusk_start_min + 1)..=sched.dusk_end_min {
            let cur = sched.kelvin_at_minute(m);
            assert!(cur <= prev, "dusk must be non-increasing at min {m}: {cur} > {prev}");
            prev = cur;
        }
        assert_eq!(prev, 3400);
        // Midpoint of dusk is halfway between 6500 and 3400 = 4950K.
        assert_eq!(sched.kelvin_at_minute(19 * 60 + 30), 4950);

        // Dawn (06:00..07:00) monotonically warms back from 3400K up to 6500K.
        let mut prev = sched.kelvin_at_minute(sched.dawn_start_min);
        assert_eq!(prev, 3400);
        for m in (sched.dawn_start_min + 1)..=sched.dawn_end_min {
            let cur = sched.kelvin_at_minute(m);
            assert!(cur >= prev, "dawn must be non-decreasing at min {m}: {cur} < {prev}");
            prev = cur;
        }
        assert_eq!(prev, 6500);
        assert_eq!(sched.kelvin_at_minute(6 * 60 + 30), 4950);
    }
}
