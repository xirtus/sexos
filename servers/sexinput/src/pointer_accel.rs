// SPDX-License-Identifier: GPL-3.0-only
//! Libinput/macOS-grade pointer acceleration and scroll momentum scaling
//! (`no_std`-compatible, zero heap, pure integer Q16.16 fixed-point arithmetic
//! for `+soft-float` safety).
//!
//! Designed to run both inside `servers/sexinput` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// Fixed-point shift for Q16.16 representation.
pub const Q16_SHIFT: u32 = 16;

/// Fixed-point 1.0 in Q16.16 (`65536`).
pub const Q16_ONE: i32 = 1 << Q16_SHIFT;

/// Reference mouse DPI for sensor normalization (`1000 DPI = 1.0x`).
pub const REFERENCE_DPI: u32 = 1000;

/// Minimum supported device DPI for clamping.
pub const MIN_DPI: u32 = 100;

/// Maximum supported device DPI for clamping.
pub const MAX_DPI: u32 = 32_000;

/// Minimum configurable user sensitivity in Q16.16 (`0.25x`).
pub const MIN_SENSITIVITY_Q16: i32 = Q16_ONE / 4;

/// Maximum configurable user sensitivity in Q16.16 (`4.0x`).
pub const MAX_SENSITIVITY_Q16: i32 = Q16_ONE * 4;

/// Convert milli-units (`1000` = `1.0`) to Q16.16 fixed-point.
#[inline]
pub const fn q16_from_milli(milli: i32) -> i32 {
    (((milli as i64) * (Q16_ONE as i64)) / 1000) as i32
}

/// Multiply two Q16.16 fixed-point values with 64-bit intermediate and clamping.
#[inline]
pub const fn q16_mul(a: i32, b: i32) -> i32 {
    let prod = ((a as i64) * (b as i64)) >> Q16_SHIFT;
    if prod > i32::MAX as i64 {
        i32::MAX
    } else if prod < i32::MIN as i64 {
        i32::MIN
    } else {
        prod as i32
    }
}

/// Exact integer square root (`floor(sqrt(n))`) using pure integer arithmetic.
#[inline]
pub const fn isqrt_u64(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = 1u64 << ((64 - n.leading_zeros()).div_ceil(2));
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Pointer acceleration profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccelProfile {
    /// Constant 1.0x curve (scaled only by DPI normalization and user sensitivity).
    Flat,
    /// Libinput-style adaptive piecewise curve tuned for desktop mice.
    AdaptiveMouse,
    /// macOS-style S-curve with low-speed precision damping and high-speed flick boost.
    TrackpadMac,
}

/// Scroll direction convention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollMode {
    /// macOS "Natural" scrolling: content follows finger direction (sign inverted).
    Natural,
    /// Traditional mouse wheel scrolling (sign preserved).
    Classic,
}

/// Configuration for `PointerAccel`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointerAccelConfig {
    pub profile: AccelProfile,
    /// Hardware sensor CPI/DPI (normalized relative to `REFERENCE_DPI = 1000`).
    pub device_dpi: u32,
    /// User pointer speed multiplier in Q16.16 (`Q16_ONE` = 1.0x).
    pub sensitivity_q16: i32,
    /// Natural vs classic scroll direction.
    pub scroll_mode: ScrollMode,
    /// Base scroll speed multiplier in Q16.16 (`Q16_ONE` = 1.0x).
    pub scroll_scale_q16: i32,
    /// Maximum scroll momentum boost multiplier in Q16.16 (e.g. `4.0x`).
    pub scroll_max_momentum_q16: i32,
    /// Idle gap (ms) after which scroll momentum resets to `1.0x`.
    pub scroll_reset_ms: u32,
}

impl PointerAccelConfig {
    pub const fn default_mouse() -> Self {
        Self {
            profile: AccelProfile::AdaptiveMouse,
            device_dpi: REFERENCE_DPI,
            sensitivity_q16: Q16_ONE,
            scroll_mode: ScrollMode::Classic,
            scroll_scale_q16: Q16_ONE,
            scroll_max_momentum_q16: Q16_ONE * 4,
            scroll_reset_ms: 250,
        }
    }

    pub const fn default_trackpad() -> Self {
        Self {
            profile: AccelProfile::TrackpadMac,
            device_dpi: REFERENCE_DPI,
            sensitivity_q16: Q16_ONE,
            scroll_mode: ScrollMode::Natural,
            scroll_scale_q16: Q16_ONE,
            scroll_max_momentum_q16: Q16_ONE * 4,
            scroll_reset_ms: 250,
        }
    }

    pub const fn flat(device_dpi: u32, sensitivity_q16: i32) -> Self {
        Self {
            profile: AccelProfile::Flat,
            device_dpi,
            sensitivity_q16,
            scroll_mode: ScrollMode::Classic,
            scroll_scale_q16: Q16_ONE,
            scroll_max_momentum_q16: Q16_ONE * 3,
            scroll_reset_ms: 250,
        }
    }
}

impl Default for PointerAccelConfig {
    fn default() -> Self {
        Self::default_mouse()
    }
}

/// Piecewise control points `(velocity_px_per_ms_q16, gain_q16)` for `AdaptiveMouse`.
const ADAPTIVE_MOUSE_KNOTS: &[(i32, i32)] = &[
    (q16_from_milli(0), q16_from_milli(700)),    // 0.00 px/ms -> 0.70x
    (q16_from_milli(150), q16_from_milli(1000)), // 0.15 px/ms -> 1.00x
    (q16_from_milli(600), q16_from_milli(1350)), // 0.60 px/ms -> 1.35x
    (q16_from_milli(1500), q16_from_milli(2150)), // 1.50 px/ms -> 2.15x
    (q16_from_milli(3000), q16_from_milli(3000)), // 3.00 px/ms -> 3.00x (cap)
];

/// Piecewise control points `(velocity_px_per_ms_q16, gain_q16)` for `TrackpadMac`.
const TRACKPAD_MAC_KNOTS: &[(i32, i32)] = &[
    (q16_from_milli(0), q16_from_milli(450)),    // 0.00 px/ms -> 0.45x (precision)
    (q16_from_milli(120), q16_from_milli(650)),  // 0.12 px/ms -> 0.65x
    (q16_from_milli(400), q16_from_milli(1150)), // 0.40 px/ms -> 1.15x (cruise)
    (q16_from_milli(1000), q16_from_milli(2100)), // 1.00 px/ms -> 2.10x
    (q16_from_milli(2200), q16_from_milli(3500)), // 2.20 px/ms -> 3.50x
    (q16_from_milli(3500), q16_from_milli(4000)), // 3.50 px/ms -> 4.00x (flick cap)
];

/// Evaluate a sorted piecewise-linear curve in pure integer Q16.16 arithmetic.
pub fn eval_piecewise_q16(vel_q16: i32, knots: &[(i32, i32)]) -> i32 {
    if knots.is_empty() {
        return Q16_ONE;
    }
    if vel_q16 <= knots[0].0 {
        return knots[0].1;
    }
    let last = knots.len() - 1;
    if vel_q16 >= knots[last].0 {
        return knots[last].1;
    }
    for i in 0..last {
        let (x0, y0) = knots[i];
        let (x1, y1) = knots[i + 1];
        if vel_q16 <= x1 {
            let span = (x1 as i64) - (x0 as i64);
            if span <= 0 {
                return y1;
            }
            let num = ((y1 as i64) - (y0 as i64)) * ((vel_q16 as i64) - (x0 as i64));
            return (y0 as i64 + num / span) as i32;
        }
    }
    knots[last].1
}

/// Evaluate the profile gain multiplier in Q16.16 for a normalized velocity (`px/ms` in Q16.16).
pub fn profile_gain_q16(profile: AccelProfile, vel_q16: i32) -> i32 {
    match profile {
        AccelProfile::Flat => Q16_ONE,
        AccelProfile::AdaptiveMouse => eval_piecewise_q16(vel_q16, ADAPTIVE_MOUSE_KNOTS),
        AccelProfile::TrackpadMac => eval_piecewise_q16(vel_q16, TRACKPAD_MAC_KNOTS),
    }
}

/// Pure integer Q16.16 pointer acceleration & scroll momentum engine.
pub struct PointerAccel {
    config: PointerAccelConfig,
    /// Precomputed DPI normalization scale in Q16.16 (`REFERENCE_DPI / device_dpi`).
    dpi_scale_q16: i32,
    /// Sub-pixel X remainder in `(-Q16_ONE, Q16_ONE)`.
    rem_x_q16: i32,
    /// Sub-pixel Y remainder in `(-Q16_ONE, Q16_ONE)`.
    rem_y_q16: i32,
    /// Current scroll momentum multiplier in Q16.16 (`>= Q16_ONE`).
    scroll_momentum_q16: i32,
    /// Last non-zero vertical scroll sign (`-1`, `0`, or `+1`) for reversal detection.
    last_scroll_sign_y: i8,
    /// Sub-step scroll X remainder in `(-Q16_ONE, Q16_ONE)`.
    scroll_rem_x_q16: i32,
    /// Sub-step scroll Y remainder in `(-Q16_ONE, Q16_ONE)`.
    scroll_rem_y_q16: i32,
}

impl PointerAccel {
    pub fn new(mut config: PointerAccelConfig) -> Self {
        config.device_dpi = config.device_dpi.clamp(MIN_DPI, MAX_DPI);
        config.sensitivity_q16 = config
            .sensitivity_q16
            .clamp(MIN_SENSITIVITY_Q16, MAX_SENSITIVITY_Q16);
        config.scroll_scale_q16 = config
            .scroll_scale_q16
            .clamp(MIN_SENSITIVITY_Q16, MAX_SENSITIVITY_Q16);
        config.scroll_max_momentum_q16 = config
            .scroll_max_momentum_q16
            .clamp(Q16_ONE, Q16_ONE * 8);
        let dpi_scale_q16 = Self::compute_dpi_scale_q16(config.device_dpi);
        Self {
            config,
            dpi_scale_q16,
            rem_x_q16: 0,
            rem_y_q16: 0,
            scroll_momentum_q16: Q16_ONE,
            last_scroll_sign_y: 0,
            scroll_rem_x_q16: 0,
            scroll_rem_y_q16: 0,
        }
    }

    #[inline]
    const fn compute_dpi_scale_q16(dpi: u32) -> i32 {
        (((REFERENCE_DPI as u64) << Q16_SHIFT) / (dpi as u64)) as i32
    }

    #[inline]
    pub const fn config(&self) -> PointerAccelConfig {
        self.config
    }

    #[inline]
    pub const fn dpi_scale_q16(&self) -> i32 {
        self.dpi_scale_q16
    }

    #[inline]
    pub const fn remainders_q16(&self) -> (i32, i32) {
        (self.rem_x_q16, self.rem_y_q16)
    }

    #[inline]
    pub const fn scroll_momentum_q16(&self) -> i32 {
        self.scroll_momentum_q16
    }

    pub fn set_profile(&mut self, profile: AccelProfile) {
        self.config.profile = profile;
    }

    pub fn set_device_dpi(&mut self, dpi: u32) {
        let clamped = dpi.clamp(MIN_DPI, MAX_DPI);
        self.config.device_dpi = clamped;
        self.dpi_scale_q16 = Self::compute_dpi_scale_q16(clamped);
    }

    pub fn set_sensitivity_q16(&mut self, sensitivity_q16: i32) {
        self.config.sensitivity_q16 =
            sensitivity_q16.clamp(MIN_SENSITIVITY_Q16, MAX_SENSITIVITY_Q16);
    }

    pub fn set_scroll_mode(&mut self, mode: ScrollMode) {
        self.config.scroll_mode = mode;
    }

    /// Clear sub-pixel pointer remainders and scroll momentum state.
    pub fn reset(&mut self) {
        self.rem_x_q16 = 0;
        self.rem_y_q16 = 0;
        self.scroll_momentum_q16 = Q16_ONE;
        self.last_scroll_sign_y = 0;
        self.scroll_rem_x_q16 = 0;
        self.scroll_rem_y_q16 = 0;
    }

    /// Accelerate a raw relative pointer delta `(dx, dy)` over elapsed interval
    /// `dt_ms`, returning integer pixel deltas `(out_x, out_y)` while preserving
    /// exact sub-pixel Q16.16 remainders across calls.
    pub fn process_motion(&mut self, dx: i32, dy: i32, dt_ms: u32) -> (i32, i32) {
        if dx == 0 && dy == 0 {
            return (0, 0);
        }

        let dt = dt_ms.clamp(1, 200) as u64;

        // 1. Normalize raw counts to 1000-DPI reference pixels in Q16.16.
        let norm_dx_q16 = (dx as i64) * (self.dpi_scale_q16 as i64);
        let norm_dy_q16 = (dy as i64) * (self.dpi_scale_q16 as i64);

        // 2. Compute Euclidean distance in Q16.16 via Q8.8 squaring (zero u128/float).
        let nx_q8 = norm_dx_q16.unsigned_abs() >> 8;
        let ny_q8 = norm_dy_q16.unsigned_abs() >> 8;
        let dist_q8 = isqrt_u64(nx_q8.saturating_mul(nx_q8).saturating_add(ny_q8.saturating_mul(ny_q8)));
        let dist_q16 = dist_q8 << 8;

        // 3. Normalized speed in Q16.16 px/ms.
        let vel_q16 = (dist_q16 / dt).min(i32::MAX as u64) as i32;

        // 4. Curve gain * user sensitivity (both Q16.16).
        let curve_gain = profile_gain_q16(self.config.profile, vel_q16);
        let total_gain = q16_mul(curve_gain, self.config.sensitivity_q16) as i64;

        // 5. Scale normalized deltas and accumulate with sub-pixel remainders.
        let scaled_dx_q16 = (norm_dx_q16 * total_gain) >> Q16_SHIFT;
        let scaled_dy_q16 = (norm_dy_q16 * total_gain) >> Q16_SHIFT;

        let total_x = scaled_dx_q16 + (self.rem_x_q16 as i64);
        let total_y = scaled_dy_q16 + (self.rem_y_q16 as i64);

        let out_x = (total_x / (Q16_ONE as i64)) as i32;
        let out_y = (total_y / (Q16_ONE as i64)) as i32;

        self.rem_x_q16 = (total_x - (out_x as i64) * (Q16_ONE as i64)) as i32;
        self.rem_y_q16 = (total_y - (out_y as i64) * (Q16_ONE as i64)) as i32;

        (out_x, out_y)
    }

    /// Process a scroll wheel / two-finger scroll delta `(raw_dx, raw_dy)` with
    /// Natural/Classic sign convention, velocity-sensitive momentum ramp-up, and
    /// Q16.16 sub-step remainder accumulation.
    pub fn process_scroll(&mut self, raw_dx: i32, raw_dy: i32, dt_ms: u32) -> (i32, i32) {
        if raw_dx == 0 && raw_dy == 0 {
            if dt_ms >= self.config.scroll_reset_ms {
                self.scroll_momentum_q16 = Q16_ONE;
                self.last_scroll_sign_y = 0;
            }
            return (0, 0);
        }

        let sign_y = if raw_dy > 0 {
            1i8
        } else if raw_dy < 0 {
            -1i8
        } else {
            0i8
        };

        // Reset momentum on idle gap or vertical direction reversal.
        let reversed = sign_y != 0 && self.last_scroll_sign_y != 0 && sign_y != self.last_scroll_sign_y;
        if dt_ms >= self.config.scroll_reset_ms || reversed {
            self.scroll_momentum_q16 = Q16_ONE;
            self.scroll_rem_x_q16 = 0;
            self.scroll_rem_y_q16 = 0;
        } else if dt_ms < 80 {
            // Rapid consecutive scroll ticks build momentum smoothly.
            // Boost inversely proportional to dt_ms: 10 ms -> +0.40x, 40 ms -> +0.20x.
            let boost_milli = ((80 - dt_ms) as i32 * 5).clamp(50, 400);
            let next = self
                .scroll_momentum_q16
                .saturating_add(q16_from_milli(boost_milli));
            self.scroll_momentum_q16 = next.min(self.config.scroll_max_momentum_q16);
        } else {
            // Moderate cadence: decay gently back toward 1.0x.
            let excess = self.scroll_momentum_q16 - Q16_ONE;
            self.scroll_momentum_q16 = Q16_ONE + (excess * 3) / 4;
        }

        if sign_y != 0 {
            self.last_scroll_sign_y = sign_y;
        }

        let dir_sign: i64 = match self.config.scroll_mode {
            ScrollMode::Natural => -1,
            ScrollMode::Classic => 1,
        };

        let eff_scale = q16_mul(self.config.scroll_scale_q16, self.scroll_momentum_q16) as i64;
        let sx_q16 = (raw_dx as i64) * dir_sign * eff_scale;
        let sy_q16 = (raw_dy as i64) * dir_sign * eff_scale;

        let total_x = sx_q16 + (self.scroll_rem_x_q16 as i64);
        let total_y = sy_q16 + (self.scroll_rem_y_q16 as i64);

        let out_x = (total_x / (Q16_ONE as i64)) as i32;
        let out_y = (total_y / (Q16_ONE as i64)) as i32;

        self.scroll_rem_x_q16 = (total_x - (out_x as i64) * (Q16_ONE as i64)) as i32;
        self.scroll_rem_y_q16 = (total_y - (out_y as i64) * (Q16_ONE as i64)) as i32;

        (out_x, out_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_profile_is_constant_gain_across_velocities() {
        let mut accel = PointerAccel::new(PointerAccelConfig::flat(1000, Q16_ONE));

        // Slow motion (1 px / 20 ms) vs fast flick (40 px / 4 ms): both 1:1.
        assert_eq!(accel.process_motion(1, 0, 20), (1, 0));
        assert_eq!(accel.process_motion(40, -25, 4), (40, -25));
        assert_eq!(accel.remainders_q16(), (0, 0));
    }

    #[test]
    fn subpixel_remainder_accumulator_zero_rounding_drift() {
        // 0.5x sensitivity on Flat profile: 10 micro-steps of +1 MUST sum to exactly 5,
        // and 10 micro-steps of -1 MUST sum to exactly -5.
        let mut accel = PointerAccel::new(PointerAccelConfig::flat(1000, Q16_ONE / 2));

        let mut sum_pos = 0i32;
        for _ in 0..10 {
            let (ox, oy) = accel.process_motion(1, 1, 16);
            sum_pos += ox;
            assert_eq!(ox, oy);
        }
        assert_eq!(sum_pos, 5);
        assert_eq!(accel.remainders_q16(), (0, 0));

        let mut sum_neg = 0i32;
        for _ in 0..10 {
            let (ox, _) = accel.process_motion(-1, 0, 16);
            sum_neg += ox;
        }
        assert_eq!(sum_neg, -5);
        assert_eq!(accel.remainders_q16(), (0, 0));

        // Non-power-of-two DPI (3000 DPI => 1/3x scale): 30 steps of +1 MUST sum to 10 (within 0 drift).
        let mut dpi_accel = PointerAccel::new(PointerAccelConfig::flat(3000, Q16_ONE));
        let mut sum_dpi = 0i32;
        for _ in 0..30 {
            let (ox, _) = dpi_accel.process_motion(1, 0, 8);
            sum_dpi += ox;
        }
        // 30 * floor(65536/3) / 65536 = 30 * 21845 / 65536 = 9.9998 -> 9 with rem 65526;
        // 31st step pushes cleanly to 10, proving fractional remainder never vanishes.
        let (ox31, _) = dpi_accel.process_motion(1, 0, 8);
        assert_eq!(sum_dpi + ox31, 10);
    }

    #[test]
    fn dpi_normalization_matches_physical_hand_speed() {
        // A 2000 DPI mouse moving 20 counts in 10 ms should produce the exact same
        // output as a 1000 DPI mouse moving 10 counts in 10 ms under AdaptiveMouse.
        let mut m1000 = PointerAccel::new(PointerAccelConfig::default_mouse());
        let mut cfg2000 = PointerAccelConfig::default_mouse();
        cfg2000.device_dpi = 2000;
        let mut m2000 = PointerAccel::new(cfg2000);

        let out1 = m1000.process_motion(10, 4, 10);
        let out2 = m2000.process_motion(20, 8, 10);
        assert_eq!(out1, out2);
        assert_eq!(m1000.remainders_q16(), m2000.remainders_q16());
    }

    #[test]
    fn adaptive_mouse_and_trackpad_mac_curves_are_monotonic_and_distinct() {
        // Verify curve gain increases monotonically from slow to flick and respects caps.
        let v_slow = q16_from_milli(50);   // 0.05 px/ms
        let v_mid = q16_from_milli(500);   // 0.50 px/ms
        let v_fast = q16_from_milli(2000); // 2.00 px/ms
        let v_huge = q16_from_milli(10_000);

        let am_slow = profile_gain_q16(AccelProfile::AdaptiveMouse, v_slow);
        let am_mid = profile_gain_q16(AccelProfile::AdaptiveMouse, v_mid);
        let am_fast = profile_gain_q16(AccelProfile::AdaptiveMouse, v_fast);
        let am_huge = profile_gain_q16(AccelProfile::AdaptiveMouse, v_huge);
        assert!(am_slow < am_mid && am_mid < am_fast && am_fast <= am_huge);
        assert_eq!(am_huge, q16_from_milli(3000)); // capped at 3.00x

        let tm_slow = profile_gain_q16(AccelProfile::TrackpadMac, v_slow);
        let tm_mid = profile_gain_q16(AccelProfile::TrackpadMac, v_mid);
        let tm_fast = profile_gain_q16(AccelProfile::TrackpadMac, v_fast);
        let tm_huge = profile_gain_q16(AccelProfile::TrackpadMac, v_huge);
        assert!(tm_slow < tm_mid && tm_mid < tm_fast && tm_fast <= tm_huge);
        assert_eq!(tm_huge, q16_from_milli(4000)); // capped at 4.00x

        // TrackpadMac has deeper low-speed precision damping than AdaptiveMouse,
        // and higher top-end flick boost.
        assert!(tm_slow < am_slow);
        assert!(tm_fast > am_fast);

        // End-to-end motion check: fast flick amplifies more per raw pixel than slow crawl.
        let mut tp = PointerAccel::new(PointerAccelConfig::default_trackpad());
        let mut slow_sum = 0;
        for _ in 0..20 {
            let (ox, _) = tp.process_motion(1, 0, 20); // 0.05 px/ms
            slow_sum += ox;
        }
        tp.reset();
        let (fast_out, _) = tp.process_motion(20, 0, 8); // 2.50 px/ms
        assert!(slow_sum < 20, "precision damping should keep slow_sum ({slow_sum}) < 20");
        assert!(fast_out > 45, "flick acceleration should boost fast_out ({fast_out}) > 45");
    }

    #[test]
    fn scroll_natural_vs_classic_and_momentum_scaling() {
        let mut classic = PointerAccel::new(PointerAccelConfig::default_mouse());
        let mut natural = PointerAccel::new(PointerAccelConfig::default_trackpad());

        // Single tick: Classic preserves sign, Natural inverts sign.
        let (_, c1) = classic.process_scroll(0, 2, 300);
        let (_, n1) = natural.process_scroll(0, 2, 300);
        assert_eq!(c1, 2);
        assert_eq!(n1, -2);

        // Rapid consecutive scroll ticks ramp up momentum multiplier.
        let (_, c2) = classic.process_scroll(0, 2, 20);
        let (_, c3) = classic.process_scroll(0, 2, 20);
        let (_, c4) = classic.process_scroll(0, 2, 20);
        assert!(classic.scroll_momentum_q16() > Q16_ONE);
        assert!(c4 >= c3 && c3 >= c2 && c4 > c1);

        // Direction reversal resets momentum immediately back to 1.0x.
        let (_, rev) = classic.process_scroll(0, -2, 20);
        assert_eq!(classic.scroll_momentum_q16(), Q16_ONE);
        assert_eq!(rev, -2);

        // Idle pause (>= scroll_reset_ms) also resets momentum to 1.0x.
        let _ = natural.process_scroll(0, 2, 15);
        assert!(natural.scroll_momentum_q16() > Q16_ONE);
        let (_, after_idle) = natural.process_scroll(0, 2, 300);
        assert_eq!(natural.scroll_momentum_q16(), Q16_ONE);
        assert_eq!(after_idle, -2);
    }

    #[test]
    fn isqrt_u64_exact_boundaries() {
        assert_eq!(isqrt_u64(0), 0);
        assert_eq!(isqrt_u64(1), 1);
        assert_eq!(isqrt_u64(2), 1);
        assert_eq!(isqrt_u64(4), 2);
        assert_eq!(isqrt_u64(15), 3);
        assert_eq!(isqrt_u64(16), 4);
        assert_eq!(isqrt_u64(1_000_000), 1000);
        assert_eq!(isqrt_u64(u64::MAX), 4_294_967_295);
    }
}
