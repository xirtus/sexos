// SPDX-License-Identifier: GPL-3.0-only
//! Critically-damped / underdamped analytical harmonic spring animator and cubic-bezier
//! motion curves.
//!
//! [`SpringAnimator`] integrates the damped harmonic oscillator ODE
//! $m \ddot{x} + c \dot{x} + k x = 0$ in **exact closed form** using `f64` math via
//! `libm` (`#![no_std]`, `#[forbid(unsafe_code)]`). Because the solution is analytical
//! rather than Euler-integrated:
//!
//! - It is unconditionally stable at any frame rate (30–360 Hz) and any time step `dt`,
//!   with zero Euler energy blow-up.
//! - Stepping 4 times at 240 Hz produces the exact same trajectory as stepping once at
//!   60 Hz (semigroup invariance).
//! - Mid-flight retargeting preserves instantaneous velocity for seamless gesture
//!   interruptions.
//! - [`SpringConfig::ReducedMotionInstant`] snaps immediately to the target for
//!   accessibility preferences.

#![forbid(unsafe_code)]

/// Default position settle tolerance (in user units, e.g. logical pixels).
pub const DEFAULT_POSITION_EPSILON: f32 = 1e-3;
/// Default velocity settle tolerance (in user units per second).
pub const DEFAULT_VELOCITY_EPSILON: f32 = 1e-3;

/// Preset and custom spring physics configurations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpringConfig {
    /// Fast, crisp critically-damped spring (~180–250 ms settle, zero overshoot).
    Snappy,
    /// Smooth macOS-style sheet presentation spring (critically-damped, ~350–450 ms).
    MacSheet,
    /// Relaxed, unhurried critically-damped spring (~500–650 ms).
    Gentle,
    /// Playful underdamped spring with controlled overshoot (~15% overshoot).
    Bouncy,
    /// Reduced-motion accessibility mode: snaps instantaneously to the target.
    ReducedMotionInstant,
    /// Custom physical parameters (`stiffness > 0`, `damping >= 0`, `mass > 0`).
    Custom {
        stiffness: f32,
        damping: f32,
        mass: f32,
    },
}

impl SpringConfig {
    /// Returns `(stiffness, damping, mass)` in `f64` for analytical integration, or
    /// `None` for [`SpringConfig::ReducedMotionInstant`].
    #[inline]
    pub fn params(self) -> Option<(f64, f64, f64)> {
        match self {
            // Critically damped: c = 2 * sqrt(k * m)
            SpringConfig::Snappy => Some((450.0, 2.0 * libm::sqrt(450.0), 1.0)),
            SpringConfig::MacSheet => Some((260.0, 2.0 * libm::sqrt(260.0), 1.0)),
            SpringConfig::Gentle => Some((120.0, 2.0 * libm::sqrt(120.0), 1.0)),
            // Underdamped: zeta = 18 / (2 * sqrt(300)) ≈ 0.5196
            SpringConfig::Bouncy => Some((300.0, 18.0, 1.0)),
            SpringConfig::ReducedMotionInstant => None,
            SpringConfig::Custom {
                stiffness,
                damping,
                mass,
            } => {
                let k = if stiffness.is_finite() && stiffness > 0.0 {
                    stiffness as f64
                } else {
                    1.0
                };
                let c = if damping.is_finite() && damping >= 0.0 {
                    damping as f64
                } else {
                    0.0
                };
                let m = if mass.is_finite() && mass > 0.0 {
                    mass as f64
                } else {
                    1.0
                };
                Some((k, c, m))
            }
        }
    }

    /// Returns the damping ratio $\zeta = c / (2 \sqrt{k m})$, or `f32::INFINITY` for
    /// [`SpringConfig::ReducedMotionInstant`].
    pub fn damping_ratio(self) -> f32 {
        match self.params() {
            Some((k, c, m)) => (c / (2.0 * libm::sqrt(k * m))) as f32,
            None => f32::INFINITY,
        }
    }
}

/// Analytical 1D harmonic spring animator with velocity-preserving retargeting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpringAnimator {
    config: SpringConfig,
    position: f64,
    velocity: f64,
    target: f64,
    pos_epsilon: f64,
    vel_epsilon: f64,
    settled: bool,
}

impl SpringAnimator {
    /// Creates a new spring resting at `initial` with zero velocity.
    pub fn new(config: SpringConfig, initial: f32) -> Self {
        let init = if initial.is_finite() {
            initial as f64
        } else {
            0.0
        };
        Self {
            config,
            position: init,
            velocity: 0.0,
            target: init,
            pos_epsilon: DEFAULT_POSITION_EPSILON as f64,
            vel_epsilon: DEFAULT_VELOCITY_EPSILON as f64,
            settled: true,
        }
    }

    /// Configures custom position and velocity settle epsilons.
    pub fn with_epsilon(mut self, pos_epsilon: f32, vel_epsilon: f32) -> Self {
        if pos_epsilon.is_finite() && pos_epsilon > 0.0 {
            self.pos_epsilon = pos_epsilon as f64;
        }
        if vel_epsilon.is_finite() && vel_epsilon > 0.0 {
            self.vel_epsilon = vel_epsilon as f64;
        }
        self
    }

    /// Returns the active [`SpringConfig`].
    #[inline]
    pub fn config(&self) -> SpringConfig {
        self.config
    }

    /// Switches the spring configuration without resetting position or velocity.
    ///
    /// If switching to [`SpringConfig::ReducedMotionInstant`], snaps immediately to target.
    pub fn set_config(&mut self, config: SpringConfig) {
        self.config = config;
        if matches!(config, SpringConfig::ReducedMotionInstant) {
            self.position = self.target;
            self.velocity = 0.0;
            self.settled = true;
        }
    }

    /// Current animated position.
    #[inline]
    pub fn position(&self) -> f32 {
        self.position as f32
    }

    /// Current animated position in full `f64` precision.
    #[inline]
    pub fn position_f64(&self) -> f64 {
        self.position
    }

    /// Current instantaneous velocity (units / second).
    #[inline]
    pub fn velocity(&self) -> f32 {
        self.velocity as f32
    }

    /// Current instantaneous velocity in full `f64` precision.
    #[inline]
    pub fn velocity_f64(&self) -> f64 {
        self.velocity
    }

    /// Current target position.
    #[inline]
    pub fn target(&self) -> f32 {
        self.target as f32
    }

    /// Returns `true` when the spring has converged within settle tolerances.
    #[inline]
    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// Retargets the spring to `new_target` while preserving current position and
    /// instantaneous velocity.
    ///
    /// Under [`SpringConfig::ReducedMotionInstant`], snaps immediately to `new_target`.
    pub fn set_target(&mut self, new_target: f32) {
        if !new_target.is_finite() {
            return;
        }
        self.target = new_target as f64;
        if matches!(self.config, SpringConfig::ReducedMotionInstant) {
            self.position = self.target;
            self.velocity = 0.0;
            self.settled = true;
            return;
        }
        self.settled = self.within_epsilon();
        if self.settled {
            self.position = self.target;
            self.velocity = 0.0;
        }
    }

    /// Adds an instantaneous velocity impulse (e.g. from a flick/fling gesture).
    pub fn add_velocity(&mut self, delta_v: f32) {
        if !delta_v.is_finite() || matches!(self.config, SpringConfig::ReducedMotionInstant) {
            return;
        }
        self.velocity += delta_v as f64;
        self.settled = self.within_epsilon();
    }

    /// Teleports the spring to `value` with zero velocity and marks it settled.
    pub fn snap_to(&mut self, value: f32) {
        if !value.is_finite() {
            return;
        }
        let v = value as f64;
        self.position = v;
        self.target = v;
        self.velocity = 0.0;
        self.settled = true;
    }

    /// Advances the spring by `dt` seconds using the exact closed-form analytical
    /// solution of the damped harmonic oscillator and returns the new position.
    ///
    /// Non-positive or non-finite `dt` values are ignored safely.
    pub fn step(&mut self, dt: f32) -> f32 {
        self.step_f64(dt as f64) as f32
    }

    /// Advances the spring by `dt` seconds in `f64` precision and returns the new position.
    pub fn step_f64(&mut self, dt: f64) -> f64 {
        if matches!(self.config, SpringConfig::ReducedMotionInstant) {
            self.position = self.target;
            self.velocity = 0.0;
            self.settled = true;
            return self.position;
        }

        if self.settled || !dt.is_finite() || dt <= 0.0 {
            return self.position;
        }

        let Some((k, c, m)) = self.config.params() else {
            self.position = self.target;
            self.velocity = 0.0;
            self.settled = true;
            return self.position;
        };

        let x0 = self.position - self.target;
        let v0 = self.velocity;

        let omega0 = libm::sqrt(k / m);
        let zeta = c / (2.0 * m * omega0);

        let (x, v) = if libm::fabs(zeta - 1.0) < 1e-6 {
            // Critically damped: x(t) = e^(-w0*t) * (c1 + c2*t)
            let decay = libm::exp(-omega0 * dt);
            let c1 = x0;
            let c2 = v0 + omega0 * x0;
            let x = decay * (c1 + c2 * dt);
            let v = decay * (v0 - omega0 * c2 * dt);
            (x, v)
        } else if zeta < 1.0 {
            // Underdamped: x(t) = e^(-zeta*w0*t) * (c1*cos(wd*t) + c2*sin(wd*t))
            let alpha = zeta * omega0;
            let wd = omega0 * libm::sqrt(1.0 - zeta * zeta);
            let decay = libm::exp(-alpha * dt);
            let cos_wt = libm::cos(wd * dt);
            let sin_wt = libm::sin(wd * dt);
            let c1 = x0;
            let c2 = (v0 + alpha * x0) / wd;
            let x = decay * (c1 * cos_wt + c2 * sin_wt);
            let v = decay * (v0 * cos_wt - ((alpha * v0 + omega0 * omega0 * x0) / wd) * sin_wt);
            (x, v)
        } else {
            // Overdamped: x(t) = c1*e^(r1*t) + c2*e^(r2*t), with r1 < 0 and r2 < 0.
            let gamma = omega0 * libm::sqrt(zeta * zeta - 1.0);
            let r1 = -zeta * omega0 + gamma;
            let r2 = -zeta * omega0 - gamma;
            let c1 = (v0 - r2 * x0) / (2.0 * gamma);
            let c2 = x0 - c1;
            let e1 = libm::exp(r1 * dt);
            let e2 = libm::exp(r2 * dt);
            let x = c1 * e1 + c2 * e2;
            let v = c1 * r1 * e1 + c2 * r2 * e2;
            (x, v)
        };

        self.position = self.target + x;
        self.velocity = v;

        if self.within_epsilon() {
            self.position = self.target;
            self.velocity = 0.0;
            self.settled = true;
        } else {
            self.settled = false;
        }

        self.position
    }

    #[inline]
    fn within_epsilon(&self) -> bool {
        libm::fabs(self.position - self.target) <= self.pos_epsilon
            && libm::fabs(self.velocity) <= self.vel_epsilon
    }
}

/// Parametric cubic-bezier timing curve for non-spring transitions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MotionCurve {
    /// Linear interpolation `cubic-bezier(0, 0, 1, 1)`.
    Linear,
    /// Fast exponential ease-out `cubic-bezier(0.16, 1.0, 0.3, 1.0)`.
    EaseOutExpo,
    /// Smooth symmetric cubic ease-in-out `cubic-bezier(0.65, 0.0, 0.35, 1.0)`.
    EaseInOutCubic,
    /// Arbitrary cubic-bezier `(x1, y1, x2, y2)` with `x1, x2` clamped to `[0, 1]`.
    CubicBezier(f32, f32, f32, f32),
}

impl MotionCurve {
    /// Returns the cubic-bezier control points `(x1, y1, x2, y2)`.
    #[inline]
    pub fn control_points(self) -> (f64, f64, f64, f64) {
        match self {
            MotionCurve::Linear => (0.0, 0.0, 1.0, 1.0),
            MotionCurve::EaseOutExpo => (0.16, 1.0, 0.3, 1.0),
            MotionCurve::EaseInOutCubic => (0.65, 0.0, 0.35, 1.0),
            MotionCurve::CubicBezier(x1, y1, x2, y2) => (
                (x1 as f64).clamp(0.0, 1.0),
                y1 as f64,
                (x2 as f64).clamp(0.0, 1.0),
                y2 as f64,
            ),
        }
    }

    /// Evaluates the easing curve at normalized time `t` in `[0.0, 1.0]`.
    pub fn sample(self, t: f32) -> f32 {
        if !t.is_finite() || t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        if matches!(self, MotionCurve::Linear) {
            return t;
        }

        let (x1, y1, x2, y2) = self.control_points();
        let target_x = t as f64;
        let u = solve_bezier_x(target_x, x1, x2);
        eval_bezier_1d(u, y1, y2) as f32
    }

    /// Interpolates between `from` and `to` using this curve at normalized time `t`.
    #[inline]
    pub fn lerp(self, from: f32, to: f32, t: f32) -> f32 {
        let p = self.sample(t);
        from + (to - from) * p
    }
}

/// Evaluates a 1D cubic Bezier with endpoints `(0, p1, p2, 1)` at parameter `u`.
#[inline]
fn eval_bezier_1d(u: f64, p1: f64, p2: f64) -> f64 {
    // Horner form: ((3*p1 - 3*p2 + 1)*u + (3*p2 - 6*p1))*u + 3*p1)*u
    let a = 3.0 * p1 - 3.0 * p2 + 1.0;
    let b = 3.0 * p2 - 6.0 * p1;
    let c = 3.0 * p1;
    ((a * u + b) * u + c) * u
}

/// Derivative of `eval_bezier_1d` with respect to `u`.
#[inline]
fn eval_bezier_1d_deriv(u: f64, p1: f64, p2: f64) -> f64 {
    let a = 3.0 * p1 - 3.0 * p2 + 1.0;
    let b = 3.0 * p2 - 6.0 * p1;
    let c = 3.0 * p1;
    (3.0 * a * u + 2.0 * b) * u + c
}

/// Solves `eval_bezier_1d(u, x1, x2) == target_x` for `u` in `[0, 1]` using
/// safeguarded Newton-Raphson with bisection fallback.
fn solve_bezier_x(target_x: f64, x1: f64, x2: f64) -> f64 {
    let mut lo = 0.0f64;
    let mut hi = 1.0f64;
    let mut u = target_x;

    for _ in 0..8 {
        let x = eval_bezier_1d(u, x1, x2) - target_x;
        if libm::fabs(x) < 1e-9 {
            return u;
        }
        if x < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let d = eval_bezier_1d_deriv(u, x1, x2);
        if libm::fabs(d) > 1e-7 {
            let next = u - x / d;
            if next > lo && next < hi {
                u = next;
                continue;
            }
        }
        u = 0.5 * (lo + hi);
    }

    // Refine with bisection if Newton didn't hit tolerance.
    for _ in 0..24 {
        let x = eval_bezier_1d(u, x1, x2) - target_x;
        if libm::fabs(x) < 1e-9 {
            break;
        }
        if x < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    u
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytical_critically_damped_springs_converge_monotonically_without_overshoot() {
        for config in [
            SpringConfig::Snappy,
            SpringConfig::MacSheet,
            SpringConfig::Gentle,
        ] {
            let mut spring = SpringAnimator::new(config, 0.0);
            spring.set_target(100.0);
            assert!(!spring.is_settled());

            let dt = 1.0 / 120.0;
            let mut prev = 0.0f32;
            for _ in 0..600 {
                let pos = spring.step(dt);
                assert!(
                    pos >= prev - 1e-4,
                    "{config:?} moved backwards: {pos} < {prev}"
                );
                assert!(
                    pos <= 100.0 + 1e-4,
                    "{config:?} overshot target: {pos} > 100.0"
                );
                prev = pos;
                if spring.is_settled() {
                    break;
                }
            }
            assert!(spring.is_settled(), "{config:?} failed to settle in 5s");
            assert_eq!(spring.position(), 100.0);
            assert_eq!(spring.velocity(), 0.0);
        }
    }

    #[test]
    fn bouncy_underdamped_spring_overshoots_and_settles() {
        let mut spring = SpringAnimator::new(SpringConfig::Bouncy, 0.0);
        spring.set_target(100.0);

        let mut max_pos = 0.0f32;
        for _ in 0..600 {
            let pos = spring.step(1.0 / 120.0);
            max_pos = max_pos.max(pos);
            if spring.is_settled() {
                break;
            }
        }

        assert!(
            max_pos > 108.0 && max_pos < 125.0,
            "expected controlled bouncy overshoot, got max_pos={max_pos}"
        );
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 100.0);
    }

    #[test]
    fn mid_flight_retargeting_preserves_instantaneous_velocity() {
        let mut spring = SpringAnimator::new(SpringConfig::MacSheet, 0.0);
        spring.set_target(200.0);

        // Advance 60ms so the spring has strong positive velocity.
        for _ in 0..6 {
            spring.step(0.01);
        }
        let pos_before = spring.position();
        let vel_before = spring.velocity();
        assert!(vel_before > 100.0, "expected strong mid-flight velocity, got {vel_before}");

        // Retarget backwards to 0.0 mid-flight.
        spring.set_target(0.0);
        assert_eq!(spring.position(), pos_before);
        assert_eq!(spring.velocity(), vel_before);
        assert!(!spring.is_settled());

        // Immediately after retargeting (tiny dt), inertia carries position slightly forward
        // before decelerating smoothly back toward 0.0 (no discontinuous velocity jump).
        let pos_after_tiny = spring.step(0.001);
        assert!(
            pos_after_tiny > pos_before,
            "inertia should carry forward briefly: {pos_after_tiny} vs {pos_before}"
        );

        // Eventually settles cleanly at the new target 0.0.
        for _ in 0..600 {
            spring.step(1.0 / 120.0);
            if spring.is_settled() {
                break;
            }
        }
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 0.0);
    }

    #[test]
    fn reduced_motion_instant_snaps_immediately() {
        let mut spring = SpringAnimator::new(SpringConfig::ReducedMotionInstant, 10.0);
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 10.0);

        spring.set_target(250.0);
        assert!(spring.is_settled());
        assert_eq!(spring.position(), 250.0);
        assert_eq!(spring.velocity(), 0.0);

        // Stepping does not disturb settled state.
        assert_eq!(spring.step(1.0 / 60.0), 250.0);
        assert!(spring.is_settled());
    }

    #[test]
    fn frame_rate_invariance_240hz_matches_60hz_and_no_explosion_at_low_hz() {
        for config in [
            SpringConfig::Snappy,
            SpringConfig::MacSheet,
            SpringConfig::Bouncy,
            SpringConfig::Custom {
                stiffness: 200.0,
                damping: 40.0, // overdamped: zeta = 40 / (2*sqrt(200)) ≈ 1.414
                mass: 1.0,
            },
        ] {
            let mut s60 = SpringAnimator::new(config, 0.0).with_epsilon(1e-7, 1e-7);
            let mut s240 = SpringAnimator::new(config, 0.0).with_epsilon(1e-7, 1e-7);
            s60.set_target(500.0);
            s240.set_target(500.0);

            // Simulate 0.5 seconds: 30 frames at 60 Hz vs 120 frames at 240 Hz.
            for _ in 0..30 {
                s60.step_f64(1.0 / 60.0);
                for _ in 0..4 {
                    s240.step_f64(1.0 / 240.0);
                }
                let pos_err = libm::fabs(s60.position_f64() - s240.position_f64());
                let vel_err = libm::fabs(s60.velocity_f64() - s240.velocity_f64());
                assert!(
                    pos_err < 1e-6,
                    "{config:?} 60Hz vs 240Hz position drift: {pos_err}"
                );
                assert!(
                    vel_err < 1e-5,
                    "{config:?} 60Hz vs 240Hz velocity drift: {vel_err}"
                );
            }

            // Extreme large dt (e.g. 10-second hitch or 30 Hz step) never explodes.
            let mut hitch = SpringAnimator::new(config, 0.0);
            hitch.set_target(500.0);
            let p = hitch.step(10.0);
            assert!(p.is_finite());
            assert!((p - 500.0).abs() < 1e-2);
        }
    }

    #[test]
    fn motion_curves_satisfy_endpoints_monotonicity_and_shape() {
        for curve in [
            MotionCurve::Linear,
            MotionCurve::EaseOutExpo,
            MotionCurve::EaseInOutCubic,
        ] {
            assert_eq!(curve.sample(0.0), 0.0);
            assert_eq!(curve.sample(1.0), 1.0);
            assert_eq!(curve.sample(-0.5), 0.0);
            assert_eq!(curve.sample(1.5), 1.0);

            let mut prev = 0.0f32;
            for i in 1..=20 {
                let t = i as f32 / 20.0;
                let y = curve.sample(t);
                assert!(y >= prev - 1e-6, "{curve:?} non-monotonic at t={t}: {y} < {prev}");
                prev = y;
            }
        }

        // EaseOutExpo rises rapidly early on.
        assert!(MotionCurve::EaseOutExpo.sample(0.25) > 0.70);
        assert!(MotionCurve::EaseOutExpo.sample(0.5) > 0.90);

        // EaseInOutCubic is symmetric around (0.5, 0.5) and slow at the ends.
        assert!((MotionCurve::EaseInOutCubic.sample(0.5) - 0.5).abs() < 1e-4);
        assert!(MotionCurve::EaseInOutCubic.sample(0.1) < 0.05);
        assert!(MotionCurve::EaseInOutCubic.sample(0.9) > 0.95);
        assert!((MotionCurve::EaseInOutCubic.lerp(10.0, 30.0, 0.5) - 20.0).abs() < 1e-3);
    }
}
