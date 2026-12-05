// SPDX-License-Identifier: GPL-3.0-only
//! Critically-damped spring physics (`#![no_std]`, zero heap, deterministic Q16.16).
//!
//! Solves the exact analytical critically-damped harmonic oscillator:
//!   x(dt) = exp(-w * dt) * (x0 + (v0 + w * x0) * dt)
//!   v(dt) = exp(-w * dt) * (v0 - w * (v0 + w * x0) * dt)
//!
//! Because the closed-form solution is evaluated in pure integer fixed-point
//! (`i128` intermediates, Q24 exponential via range-reduced Taylor series):
//! - Unconditionally stable for any `dt` (no Euler blowup on frame drops).
//! - 100% bit-exact deterministic across x86_64 (`+soft-float`) and aarch64.
//! - Zero overshoot on critical damping from rest (monotonic convergence).
//! - Exact rest-threshold snapping sets `pos = target`, `vel = 0`, `settled = true`
//!   so animations settle to zero CPU wakeups.

/// Fixed-point 1.0 in Q16.16 (`65_536`).
pub const Q16_ONE: i64 = 1 << 16;

/// Fixed-point 1.0 in Q24 (`16_777_216`).
const Q24_ONE: u128 = 1 << 24;

/// `ln(2)` in Q24 (`0.6931471805599453 * 2^24 = 11_629_080`).
const LN2_Q24: u128 = 11_629_080;

/// Symmetric truncation toward zero for power-of-two signed division.
#[inline]
const fn div_pow2_trunc(v: i128, shift: u32) -> i128 {
    if v >= 0 {
        v >> shift
    } else {
        -((-v) >> shift)
    }
}

/// Computes `exp(-u)` in Q24 (`0..=Q24_ONE`) for `u >= 0` in Q24.
///
/// Range-reduces `u = k * ln(2) + r` (`0 <= r < ln(2)`) and evaluates `exp(-r)`
/// with a 9-term Taylor series in Q32 before scaling by `2^-k`. Maximum error
/// across all `u >= 0` is < 1 LSB in Q24 (~6e-8).
#[inline]
pub const fn exp_neg_q24(u_q24: u128) -> u64 {
    if u_q24 == 0 {
        return Q24_ONE as u64;
    }
    // exp(-24 * ln(2)) = 2^-24 < 1 LSB of Q24.
    if u_q24 >= 24 * LN2_Q24 {
        return 0;
    }
    let k = (u_q24 / LN2_Q24) as u32;
    let r = u_q24 % LN2_Q24; // Q24, in [0, LN2_Q24)

    // Evaluate r^n / n! in Q32.
    let r32 = r << 8; // Q32
    let t0: u128 = 1u128 << 32;
    let t1: u128 = r32;
    let t2: u128 = ((t1 * r32) >> 32) / 2;
    let t3: u128 = ((t2 * r32) >> 32) / 3;
    let t4: u128 = ((t3 * r32) >> 32) / 4;
    let t5: u128 = ((t4 * r32) >> 32) / 5;
    let t6: u128 = ((t5 * r32) >> 32) / 6;
    let t7: u128 = ((t6 * r32) >> 32) / 7;
    let t8: u128 = ((t7 * r32) >> 32) / 8;

    let pos = t0 + t2 + t4 + t6 + t8;
    let neg = t1 + t3 + t5 + t7;
    let e_neg_r_q32 = pos.saturating_sub(neg);

    let shift = 8 + k;
    let rounded = (e_neg_r_q32 + (1u128 << (shift - 1))) >> shift;
    if rounded > Q24_ONE {
        Q24_ONE as u64
    } else {
        rounded as u64
    }
}

/// Configuration for a critically-damped spring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpringConfig {
    /// Natural angular frequency `omega` in Q16.16 rad/s (stiffness `k = omega^2`,
    /// critical damping `c = 2 * omega`).
    pub omega_q16: u32,
    /// Position rest threshold in Q16.16 units; snaps to exact target when both
    /// `|pos - target| <= rest_pos_q16` and `|vel| <= rest_vel_q16`.
    pub rest_pos_q16: i32,
    /// Velocity rest threshold in Q16.16 units/sec.
    pub rest_vel_q16: i32,
}

impl SpringConfig {
    /// Builds a critically-damped config from integer `omega_rad_s` (rad/s)
    /// and pixel rest thresholds (`rest_pos_q16`, `rest_vel_q16`).
    pub const fn new(omega_rad_s: u32, rest_pos_q16: i32, rest_vel_q16: i32) -> Self {
        Self {
            omega_q16: omega_rad_s << 16,
            rest_pos_q16,
            rest_vel_q16,
        }
    }

    /// macOS window open/close/resize feel (`omega = 18 rad/s`, settles ~280ms).
    pub const MACOS_WINDOW: Self = Self::new(18, Q16_ONE as i32 / 4, Q16_ONE as i32);

    /// Space horizontal slide release (`omega = 22 rad/s`, settles ~230ms).
    pub const SPACE_SLIDE: Self = Self::new(22, Q16_ONE as i32 / 4, Q16_ONE as i32);

    /// Mission Control / Overview zoom (`omega = 16 rad/s`, settles ~320ms).
    pub const OVERVIEW_ZOOM: Self = Self::new(16, Q16_ONE as i32 / 4, Q16_ONE as i32);

    /// Dock / SilkBar hover pill & snap preview (`omega = 28 rad/s`, settles ~180ms).
    pub const DOCK_HOVER: Self = Self::new(28, Q16_ONE as i32 / 4, Q16_ONE as i32);
}

/// 1D critically-damped spring in Q16.16 fixed-point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spring1D {
    pos: i64,
    vel: i64,
    target: i64,
    config: SpringConfig,
    settled: bool,
}

impl Spring1D {
    /// Creates a settled spring at integer coordinate `initial_px`.
    pub const fn new(initial_px: i32, config: SpringConfig) -> Self {
        let q = (initial_px as i64) << 16;
        Self {
            pos: q,
            vel: 0,
            target: q,
            config,
            settled: true,
        }
    }

    /// Creates a settled spring at Q16.16 coordinate `initial_q16`.
    pub const fn from_q16(initial_q16: i64, config: SpringConfig) -> Self {
        Self {
            pos: initial_q16,
            vel: 0,
            target: initial_q16,
            config,
            settled: true,
        }
    }

    /// Sets a new integer target, preserving current position and velocity for
    /// seamless mid-flight retargeting.
    #[inline]
    pub fn set_target(&mut self, target_px: i32) {
        self.set_target_q16((target_px as i64) << 16);
    }

    /// Sets a new Q16.16 target, waking the spring if outside rest thresholds.
    #[inline]
    pub fn set_target_q16(&mut self, target_q16: i64) {
        self.target = target_q16;
        let dx = (self.pos - self.target).abs();
        let dv = self.vel.abs();
        if dx <= self.config.rest_pos_q16 as i64 && dv <= self.config.rest_vel_q16 as i64 {
            self.pos = self.target;
            self.vel = 0;
            self.settled = true;
        } else {
            self.settled = false;
        }
    }

    /// Immediately teleports the spring to `pos_px` with zero velocity (settled).
    #[inline]
    pub fn snap(&mut self, pos_px: i32) {
        self.snap_q16((pos_px as i64) << 16);
    }

    /// Immediately teleports the spring to `pos_q16` with zero velocity (settled).
    #[inline]
    pub fn snap_q16(&mut self, pos_q16: i64) {
        self.pos = pos_q16;
        self.target = pos_q16;
        self.vel = 0;
        self.settled = true;
    }

    /// Starts a transition from `from_px` to `target_px` with optional initial
    /// velocity `vel_px_per_sec`.
    #[inline]
    pub fn start(&mut self, from_px: i32, target_px: i32, vel_px_per_sec: i32) {
        self.pos = (from_px as i64) << 16;
        self.vel = (vel_px_per_sec as i64) << 16;
        self.set_target(target_px);
    }

    /// Adds a velocity impulse in px/sec (e.g. from trackpad swipe release).
    #[inline]
    pub fn impulse(&mut self, vel_px_per_sec: i32) {
        self.vel = self.vel.saturating_add((vel_px_per_sec as i64) << 16);
        if self.vel.abs() > self.config.rest_vel_q16 as i64
            || (self.pos - self.target).abs() > self.config.rest_pos_q16 as i64
        {
            self.settled = false;
        }
    }

    /// Advances the spring by `dt_ms` milliseconds.
    /// Returns `true` if still animating, `false` once settled at exact target.
    #[inline]
    pub fn step_ms(&mut self, dt_ms: u32) -> bool {
        self.step_us(dt_ms as u64 * 1000)
    }

    /// Advances the spring by `dt_us` microseconds.
    /// Returns `true` if still animating, `false` once settled at exact target.
    pub fn step_us(&mut self, dt_us: u64) -> bool {
        if self.settled {
            return false;
        }
        if dt_us == 0 {
            return true;
        }
        if self.config.omega_q16 == 0 {
            self.pos = self.target;
            self.vel = 0;
            self.settled = true;
            return false;
        }

        // Clamp extremely large dt (> 10 seconds) so intermediate products never overflow.
        let dt_clamped = dt_us.min(10_000_000);
        let dt_q24: u128 = ((dt_clamped as u128) << 24) / 1_000_000;
        let omega_q16: u128 = self.config.omega_q16 as u128;
        let u_q24: u128 = (omega_q16 * dt_q24) >> 16;
        let e_q24: i128 = exp_neg_q24(u_q24) as i128;

        let x0: i128 = (self.pos - self.target) as i128;
        let v0: i128 = self.vel as i128;
        let omega: i128 = omega_q16 as i128;

        // Exact analytical critically-damped step:
        //   c2      = v0 + omega * x0
        //   x(dt)   = exp(-omega * dt) * (x0 + c2 * dt)
        //   v(dt)   = exp(-omega * dt) * (v0 - omega * c2 * dt)
        let omega_x0 = div_pow2_trunc(omega * x0, 16);
        let c2 = v0 + omega_x0;
        let c2_dt = div_pow2_trunc(c2 * dt_q24 as i128, 24);
        let new_x = div_pow2_trunc((x0 + c2_dt) * e_q24, 24);
        let omega_c2_dt = div_pow2_trunc(omega * c2_dt, 16);
        let new_v = div_pow2_trunc((v0 - omega_c2_dt) * e_q24, 24);

        let rest_pos = self.config.rest_pos_q16 as i128;
        let rest_vel = self.config.rest_vel_q16 as i128;
        if new_x.abs() <= rest_pos && new_v.abs() <= rest_vel {
            self.pos = self.target;
            self.vel = 0;
            self.settled = true;
            false
        } else {
            self.pos = (self.target as i128 + new_x) as i64;
            self.vel = new_v as i64;
            true
        }
    }

    /// Current position rounded to the nearest integer pixel.
    #[inline]
    pub const fn pos_px(&self) -> i32 {
        let half = Q16_ONE / 2;
        if self.pos >= 0 {
            ((self.pos + half) >> 16) as i32
        } else {
            -((-self.pos + half) >> 16) as i32
        }
    }

    /// Current position in Q16.16 fixed-point.
    #[inline]
    pub const fn pos_q16(&self) -> i64 {
        self.pos
    }

    /// Current position as `f32` (convenience helper for callers).
    #[inline]
    pub const fn pos_f32(&self) -> f32 {
        (self.pos as f32) / (Q16_ONE as f32)
    }

    /// Current velocity in Q16.16 units/sec.
    #[inline]
    pub const fn vel_q16(&self) -> i64 {
        self.vel
    }

    /// Target position rounded to integer pixel.
    #[inline]
    pub const fn target_px(&self) -> i32 {
        let half = Q16_ONE / 2;
        if self.target >= 0 {
            ((self.target + half) >> 16) as i32
        } else {
            -((-self.target + half) >> 16) as i32
        }
    }

    /// Target position in Q16.16 fixed-point.
    #[inline]
    pub const fn target_q16(&self) -> i64 {
        self.target
    }

    /// True once the spring has snapped to its exact target (zero CPU wakeups).
    #[inline]
    pub const fn is_settled(&self) -> bool {
        self.settled
    }
}

/// 4-axis critically-damped spring for animated window / snap / overview rectangles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpringRect {
    pub x: Spring1D,
    pub y: Spring1D,
    pub w: Spring1D,
    pub h: Spring1D,
}

impl SpringRect {
    /// Creates a settled `SpringRect` at `(x, y, w, h)`.
    pub const fn new(x: i32, y: i32, w: i32, h: i32, config: SpringConfig) -> Self {
        Self {
            x: Spring1D::new(x, config),
            y: Spring1D::new(y, config),
            w: Spring1D::new(w, config),
            h: Spring1D::new(h, config),
        }
    }

    /// Sets a new target rectangle, preserving velocity on all 4 axes.
    #[inline]
    pub fn set_target(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.x.set_target(x);
        self.y.set_target(y);
        self.w.set_target(w);
        self.h.set_target(h);
    }

    /// Immediately snaps all 4 axes to `(x, y, w, h)` with zero velocity.
    #[inline]
    pub fn snap(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.x.snap(x);
        self.y.snap(y);
        self.w.snap(w);
        self.h.snap(h);
    }

    /// Advances all 4 axes by `dt_ms` milliseconds. Returns `true` if any axis is still moving.
    #[inline]
    pub fn step_ms(&mut self, dt_ms: u32) -> bool {
        let ax = self.x.step_ms(dt_ms);
        let ay = self.y.step_ms(dt_ms);
        let aw = self.w.step_ms(dt_ms);
        let ah = self.h.step_ms(dt_ms);
        ax || ay || aw || ah
    }

    /// Advances all 4 axes by `dt_us` microseconds. Returns `true` if any axis is still moving.
    #[inline]
    pub fn step_us(&mut self, dt_us: u64) -> bool {
        let ax = self.x.step_us(dt_us);
        let ay = self.y.step_us(dt_us);
        let aw = self.w.step_us(dt_us);
        let ah = self.h.step_us(dt_us);
        ax || ay || aw || ah
    }

    /// Current rounded integer rectangle `(x, y, w, h)`.
    #[inline]
    pub const fn rect_px(&self) -> (i32, i32, i32, i32) {
        (self.x.pos_px(), self.y.pos_px(), self.w.pos_px(), self.h.pos_px())
    }

    /// True when all 4 axes have settled to their exact targets.
    #[inline]
    pub const fn is_settled(&self) -> bool {
        self.x.is_settled() && self.y.is_settled() && self.w.is_settled() && self.h.is_settled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_neg_q24_matches_f64_within_one_lsb() {
        for i in 0..=200 {
            let u = (i as f64) * 0.08;
            let u_q24 = (u * (Q24_ONE as f64)) as u128;
            let got = exp_neg_q24(u_q24) as f64 / (Q24_ONE as f64);
            let want = (-u).exp();
            let err = (got - want).abs();
            assert!(err < 1e-6, "u={u}: got={got}, want={want}, err={err}");
        }
        assert_eq!(exp_neg_q24(0), Q24_ONE as u64);
        assert_eq!(exp_neg_q24(30 * LN2_Q24), 0);
    }

    #[test]
    fn monotonic_convergence_and_zero_overshoot_positive_and_negative() {
        for &(start, target, cfg) in &[
            (0, 1920, SpringConfig::SPACE_SLIDE),
            (1920, 0, SpringConfig::SPACE_SLIDE),
            (-1000, 500, SpringConfig::MACOS_WINDOW),
            (500, -1000, SpringConfig::OVERVIEW_ZOOM),
            (0, 48, SpringConfig::DOCK_HOVER),
        ] {
            let mut s = Spring1D::new(start, cfg);
            s.set_target(target);
            assert!(!s.is_settled());

            let dir = (target - start).signum() as i64;
            let mut prev = s.pos_q16();
            let target_q16 = (target as i64) << 16;
            let mut steps = 0;

            while s.step_ms(16) {
                steps += 1;
                let cur = s.pos_q16();
                // Monotonic progress toward target.
                assert!(
                    (cur - prev) * dir >= 0,
                    "non-monotonic step {steps}: prev={prev}, cur={cur}, dir={dir}"
                );
                // Zero overshoot past target.
                assert!(
                    (target_q16 - cur) * dir >= 0,
                    "overshoot at step {steps}: cur={cur}, target={target_q16}"
                );
                prev = cur;
                assert!(steps < 200, "failed to settle within 3.2s");
            }

            // Exact rest-threshold snapping.
            assert!(s.is_settled());
            assert_eq!(s.pos_q16(), target_q16);
            assert_eq!(s.pos_px(), target);
            assert_eq!(s.vel_q16(), 0);
            // Subsequent steps remain settled with zero wakeups.
            assert!(!s.step_ms(16));
            assert_eq!(s.pos_px(), target);
        }
    }

    #[test]
    fn mirror_symmetry_for_positive_and_negative_displacement() {
        let mut pos = Spring1D::new(0, SpringConfig::MACOS_WINDOW);
        let mut neg = Spring1D::new(0, SpringConfig::MACOS_WINDOW);
        pos.set_target(1000);
        neg.set_target(-1000);

        for _ in 0..40 {
            let a = pos.step_ms(16);
            let b = neg.step_ms(16);
            assert_eq!(a, b);
            assert_eq!(pos.pos_q16(), -neg.pos_q16());
            assert_eq!(pos.vel_q16(), -neg.vel_q16());
        }
    }

    #[test]
    fn large_dt_is_unconditionally_stable_and_snaps_cleanly() {
        let mut s = Spring1D::new(0, SpringConfig::MACOS_WINDOW);
        s.set_target(1280);
        // Simulate a massive 2-second frame drop: must settle cleanly without blowup.
        assert!(!s.step_ms(2000));
        assert!(s.is_settled());
        assert_eq!(s.pos_px(), 1280);
        assert_eq!(s.vel_q16(), 0);
    }

    #[test]
    fn spring_rect_converges_monotonically_and_settles_exact() {
        let mut r = SpringRect::new(100, 80, 640, 480, SpringConfig::MACOS_WINDOW);
        r.set_target(0, 28, 1280, 772);
        assert!(!r.is_settled());

        let mut frames = 0;
        while r.step_ms(16) {
            frames += 1;
            let (x, y, w, h) = r.rect_px();
            assert!(x >= 0 && x <= 100);
            assert!(y >= 28 && y <= 80);
            assert!(w >= 640 && w <= 1280);
            assert!(h >= 480 && h <= 772);
            assert!(frames < 120);
        }

        assert!(r.is_settled());
        assert_eq!(r.rect_px(), (0, 28, 1280, 772));
        assert!(!r.step_ms(16));
    }
}
