// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` smooth inertial scroll controller with wheel impulses,
//! exponential glide, critically-damped spring targeting/overscroll bounce,
//! hard-clamp option, and instant stop on jump.

/// Tuning parameters for [`SmoothScroll`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SmoothScrollConfig {
    /// Exponential velocity decay rate (1/s) during free inertial coasting.
    pub decay_rate: f32,
    /// Angular frequency `omega` (rad/s) for critically-damped target glide and
    /// overscroll return spring. Higher values settle faster.
    pub spring_omega: f32,
    /// Maximum rubber-band overscroll distance in pixels when `bounce` is true.
    pub max_overscroll: f32,
    /// Velocity/distance threshold below which motion snaps to rest.
    pub stop_epsilon: f32,
    /// When `true`, scrolling past `[0, max_scroll]` rubber-bands and bounces back;
    /// when `false`, position is hard-clamped to `[0, max_scroll]`.
    pub bounce: bool,
}

impl Default for SmoothScrollConfig {
    fn default() -> Self {
        Self {
            decay_rate: 8.5,
            spring_omega: 14.0,
            max_overscroll: 96.0,
            stop_epsilon: 0.25,
            bounce: true,
        }
    }
}

impl SmoothScrollConfig {
    /// Preset with hard clamping at scroll bounds (no rubber-band overscroll).
    pub const fn clamped() -> Self {
        Self {
            decay_rate: 8.5,
            spring_omega: 14.0,
            max_overscroll: 0.0,
            stop_epsilon: 0.25,
            bounce: false,
        }
    }
}

/// `#![no_std]` 1-D smooth inertial scroll controller.
#[derive(Clone, Copy, Debug)]
pub struct SmoothScroll {
    position: f32,
    target: f32,
    velocity: f32,
    max_scroll: f32,
    config: SmoothScrollConfig,
    gliding_to_target: bool,
}

impl SmoothScroll {
    /// Creates a new controller at position `0.0` with scroll range `0..=max_scroll`.
    pub fn new(max_scroll: f32) -> Self {
        Self::with_config(max_scroll, SmoothScrollConfig::default())
    }

    /// Creates a new controller with custom [`SmoothScrollConfig`].
    pub fn with_config(max_scroll: f32, config: SmoothScrollConfig) -> Self {
        Self {
            position: 0.0,
            target: 0.0,
            velocity: 0.0,
            max_scroll: max_scroll.max(0.0),
            config,
            gliding_to_target: false,
        }
    }

    /// Current floating-point scroll offset in pixels.
    #[inline]
    pub fn position(&self) -> f32 {
        self.position
    }

    /// Current scroll offset rounded to the nearest integer pixel.
    #[inline]
    pub fn position_px(&self) -> i32 {
        libm::roundf(self.position) as i32
    }

    /// Current scroll velocity in pixels per second.
    #[inline]
    pub fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Current maximum scroll offset (`>= 0.0`).
    #[inline]
    pub fn max_scroll(&self) -> f32 {
        self.max_scroll
    }

    /// Active configuration.
    #[inline]
    pub fn config(&self) -> SmoothScrollConfig {
        self.config
    }

    /// Updates the scrollable range (e.g. after document relayout or window resize).
    pub fn set_bounds(&mut self, max_scroll: f32) {
        self.max_scroll = max_scroll.max(0.0);
        self.target = self.target.clamp(0.0, self.max_scroll);
        if !self.config.bounce {
            self.position = self.position.clamp(0.0, self.max_scroll);
        } else {
            // A shrinking range must not leave the position beyond the overscroll band.
            let max_over = self.config.max_overscroll.max(0.0);
            self.position = self.position.clamp(-max_over, self.max_scroll + max_over);
        }
    }

    /// Applies a wheel or trackpad impulse representing `delta_px` of desired
    /// scroll travel (positive = scroll down, negative = scroll up).
    ///
    /// Converts `delta_px` into initial velocity `delta_px * decay_rate` so that
    /// integrated exponential decay travels exactly `delta_px` pixels when unobstructed.
    pub fn impulse(&mut self, delta_px: f32) {
        if !delta_px.is_finite() || delta_px == 0.0 {
            return;
        }
        self.gliding_to_target = false;
        let k = self.config.decay_rate.max(0.5);
        let mut dv = delta_px * k;
        // Apply rubber-band resistance when pushing further past bounds.
        if self.config.bounce && self.config.max_overscroll > 0.0 {
            let over = self.overscroll_amount();
            if (over < 0.0 && dv < 0.0) || (over > 0.0 && dv > 0.0) {
                let ratio = (over.abs() / self.config.max_overscroll).clamp(0.0, 1.0);
                dv *= (1.0 - ratio) * 0.5;
            }
        }
        self.velocity += dv;
    }

    /// Smoothly glides to `target_px` (clamped to `[0, max_scroll]`) using a
    /// critically-damped spring.
    pub fn scroll_to(&mut self, target_px: f32) {
        if !target_px.is_finite() {
            return;
        }
        self.target = target_px.clamp(0.0, self.max_scroll);
        self.gliding_to_target = true;
    }

    /// Instantly jumps to `pos_px` (clamped to `[0, max_scroll]`), zeroing velocity
    /// and cancelling any active glide or bounce.
    pub fn jump_to(&mut self, pos_px: f32) {
        let clamped = if pos_px.is_finite() {
            pos_px.clamp(0.0, self.max_scroll)
        } else {
            0.0
        };
        self.position = clamped;
        self.target = clamped;
        self.velocity = 0.0;
        self.gliding_to_target = false;
    }

    /// Immediately halts inertial motion and clamps to valid bounds.
    pub fn stop(&mut self) {
        self.position = self.position.clamp(0.0, self.max_scroll);
        self.target = self.position;
        self.velocity = 0.0;
        self.gliding_to_target = false;
    }

    /// Signed distance past `[0, max_scroll]`: negative above top, positive below bottom,
    /// `0.0` when inside bounds.
    #[inline]
    pub fn overscroll_amount(&self) -> f32 {
        if self.position < 0.0 {
            self.position
        } else if self.position > self.max_scroll {
            self.position - self.max_scroll
        } else {
            0.0
        }
    }

    /// Returns `true` if the controller is still moving or returning from overscroll.
    pub fn is_animating(&self) -> bool {
        let eps = self.config.stop_epsilon;
        if self.gliding_to_target {
            (self.position - self.target).abs() > eps || self.velocity.abs() > eps
        } else {
            self.velocity.abs() > eps || self.overscroll_amount().abs() > eps
        }
    }

    /// Advances the scroll simulation by `dt_secs` seconds.
    ///
    /// Returns `true` while motion is still active (the caller should schedule
    /// another animation frame) and `false` once settled.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return self.is_animating();
        }
        // Clamp large frame hiccups so the animation never teleports harshly.
        let dt = dt_secs.min(0.1);
        let eps = self.config.stop_epsilon;

        if self.gliding_to_target {
            let w = self.config.spring_omega.max(1.0);
            let x0 = self.position - self.target;
            let v0 = self.velocity;
            let (x1, v1) = critically_damped_step(x0, v0, w, dt);
            // A glide started with leftover fling velocity can overshoot the target;
            // keep it inside the same band free coasting is held to.
            let max_over = if self.config.bounce { self.config.max_overscroll.max(0.0) } else { 0.0 };
            self.position = (self.target + x1).clamp(-max_over, self.max_scroll + max_over);
            self.velocity = v1;
            if (self.position - self.target).abs() <= eps && self.velocity.abs() <= eps {
                self.position = self.target;
                self.velocity = 0.0;
                self.gliding_to_target = false;
                return false;
            }
            return true;
        }

        // Free inertial coasting.
        let over = self.overscroll_amount();
        if over != 0.0 && self.config.bounce {
            let bound = if over < 0.0 { 0.0 } else { self.max_scroll };
            let w = self.config.spring_omega.max(1.0);
            let (x1, v1) = critically_damped_step(over, self.velocity, w, dt);
            let max_over = self.config.max_overscroll.max(0.0);
            self.position = (bound + x1).clamp(-max_over, self.max_scroll + max_over);
            self.velocity = v1;
            if (self.position - bound).abs() <= eps && self.velocity.abs() <= eps {
                self.position = bound;
                self.velocity = 0.0;
                return false;
            }
            return true;
        }

        // Inside bounds: exact exponential velocity decay.
        let k = self.config.decay_rate.max(0.5);
        let decay = libm::expf(-k * dt);
        let disp = self.velocity * (1.0 - decay) / k;
        self.position += disp;
        self.velocity *= decay;

        if !self.config.bounce {
            if self.position < 0.0 {
                self.position = 0.0;
                self.velocity = 0.0;
            } else if self.position > self.max_scroll {
                self.position = self.max_scroll;
                self.velocity = 0.0;
            }
        } else {
            let max_over = self.config.max_overscroll.max(0.0);
            if self.position < -max_over {
                self.position = -max_over;
                self.velocity = 0.0;
            } else if self.position > self.max_scroll + max_over {
                self.position = self.max_scroll + max_over;
                self.velocity = 0.0;
            }
        }

        if self.velocity.abs() <= eps && self.overscroll_amount().abs() <= eps {
            self.position = self.position.clamp(0.0, self.max_scroll);
            self.velocity = 0.0;
            return false;
        }
        true
    }
}

/// Analytical step for a critically-damped harmonic oscillator around 0:
/// `x'' + 2 w x' + w^2 x = 0`. Unconditionally stable for any `dt >= 0`.
#[inline]
fn critically_damped_step(x0: f32, v0: f32, w: f32, dt: f32) -> (f32, f32) {
    let e = libm::expf(-w * dt);
    let c2 = v0 + w * x0;
    let x1 = (x0 + c2 * dt) * e;
    let v1 = (v0 - w * c2 * dt) * e;
    (x1, v1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_impulse_glides_and_settles_near_delta() {
        let mut sc = SmoothScroll::new(2000.0);
        sc.impulse(120.0);
        assert!(sc.is_animating());

        let mut steps = 0;
        while sc.step(1.0 / 60.0) && steps < 300 {
            steps += 1;
        }
        assert!(!sc.is_animating(), "controller should settle");
        assert!((sc.position() - 120.0).abs() < 2.0, "expected ~120px, got {}", sc.position());
        assert_eq!(sc.velocity(), 0.0);
    }

    #[test]
    fn bounce_returns_to_bounds_and_clamped_never_overscrolls() {
        // Bouncing mode overscrolls past 0 then returns cleanly to 0.
        let mut bouncing = SmoothScroll::new(500.0);
        bouncing.impulse(-80.0);
        bouncing.step(1.0 / 60.0);
        assert!(bouncing.position() < 0.0, "expected negative overscroll");
        for _ in 0..240 {
            if !bouncing.step(1.0 / 60.0) {
                break;
            }
        }
        assert_eq!(bouncing.position(), 0.0);
        assert_eq!(bouncing.velocity(), 0.0);

        // Clamped mode never leaves [0, max_scroll].
        let mut clamped = SmoothScroll::with_config(500.0, SmoothScrollConfig::clamped());
        clamped.impulse(-80.0);
        clamped.step(1.0 / 60.0);
        assert_eq!(clamped.position(), 0.0);
        assert_eq!(clamped.velocity(), 0.0);

        clamped.jump_to(480.0);
        clamped.impulse(200.0);
        for _ in 0..120 {
            clamped.step(1.0 / 60.0);
            assert!(clamped.position() >= 0.0 && clamped.position() <= 500.0);
        }
        assert_eq!(clamped.position(), 500.0);
    }

    #[test]
    fn scroll_to_and_instant_jump_stop() {
        let mut sc = SmoothScroll::new(1000.0);
        sc.scroll_to(600.0);
        for _ in 0..120 {
            if !sc.step(1.0 / 60.0) {
                break;
            }
        }
        assert!((sc.position() - 600.0).abs() < 0.5);

        // Start a fast impulse, then instant jump_to must stop immediately.
        sc.impulse(400.0);
        assert!(sc.is_animating());
        sc.jump_to(150.0);
        assert_eq!(sc.position(), 150.0);
        assert_eq!(sc.position_px(), 150);
        assert_eq!(sc.velocity(), 0.0);
        assert!(!sc.is_animating());
    }

    #[test]
    fn bouncing_position_stays_in_the_overscroll_band_when_bounds_shrink() {
        // Found by fuzz_web_cache: shrinking the range left the position far past it.
        let cfg = SmoothScrollConfig::default();
        assert!(cfg.bounce);
        let mut sc = SmoothScroll::with_config(5000.0, cfg);
        sc.jump_to(5000.0);
        sc.set_bounds(100.0);
        assert!(sc.position() <= 100.0 + cfg.max_overscroll);
        // A glide that starts with a large fling velocity stays in the band too.
        sc.impulse(1.0e6);
        sc.scroll_to(100.0);
        for _ in 0..200 {
            sc.step(1.0 / 60.0);
            assert!(sc.position() <= 100.0 + cfg.max_overscroll + 1e-3, "{}", sc.position());
            assert!(sc.position() >= -cfg.max_overscroll - 1e-3);
        }
    }
}
