// SPDX-License-Identifier: GPL-3.0-only
//! Piecewise-linear thermal fan curve controller with hysteresis, acoustic
//! slew-rate limiting, critical thermal override, and built-in presets.
//!
//! Zero-heap, `#![no_std]`-compatible, and host-testable (`rustc --edition=2021 --test`).
//!
//! - [`FanCurve`]: sorted `(temp_mc, duty_pct)` piecewise-linear transfer function
//!   (temperatures in millidegrees Celsius, duty cycle in `0..=100`%).
//! - [`FanPreset`]: built-in `Silent`, `Balanced`, and `Performance` curves and
//!   acoustic/thermal policies.
//! - [`FanController`]: stateful controller applying cooling hysteresis to
//!   eliminate fan hunting, asymmetric ramp-up / ramp-down slew-rate limiting
//!   (in fixed-point milli-percent so short polling intervals never stall), and
//!   an immediate 100% PWM emergency critical-temperature override.

/// Maximum number of `(temp_mc, duty_pct)` control points in a [`FanCurve`].
pub const MAX_CURVE_POINTS: usize = 16;

/// Millidegrees Celsius per degree Celsius.
pub const MC_PER_C: i32 = 1_000;

/// Maximum PWM duty cycle percentage.
pub const MAX_DUTY_PCT: u8 = 100;

/// Fixed-point scaling: milli-percent per percent (`100_000` = 100.000%).
const MPCT_PER_PCT: u32 = 1_000;
const MAX_DUTY_MPCT: u32 = (MAX_DUTY_PCT as u32) * MPCT_PER_PCT;

/// Errors returned when constructing or validating a [`FanCurve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveError {
    /// Curve must contain at least one control point.
    Empty,
    /// More than [`MAX_CURVE_POINTS`] control points were supplied.
    TooManyPoints,
    /// Control point temperatures must be strictly ascending (`t[i] < t[i + 1]`).
    NotStrictlyAscending,
    /// A control point duty cycle exceeded `100%`.
    DutyOutOfRange,
}

/// A single `(temperature_mc, duty_pct)` control point on a [`FanCurve`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControlPoint {
    /// Temperature in millidegrees Celsius (e.g. `45_000` = 45.0°C).
    pub temp_mc: i32,
    /// Target fan PWM duty cycle in percent (`0..=100`).
    pub duty_pct: u8,
}

impl ControlPoint {
    pub const fn new(temp_mc: i32, duty_pct: u8) -> Self {
        Self { temp_mc, duty_pct }
    }

    pub const fn from_celsius(temp_c: i32, duty_pct: u8) -> Self {
        Self {
            temp_mc: temp_c * MC_PER_C,
            duty_pct,
        }
    }
}

/// Piecewise-linear temperature-to-PWM% fan curve.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanCurve {
    points: [ControlPoint; MAX_CURVE_POINTS],
    len: usize,
}

impl FanCurve {
    /// Constructs a validated [`FanCurve`] from a slice of `(temp_mc, duty_pct)` pairs.
    pub fn from_pairs(pairs: &[(i32, u8)]) -> Result<Self, CurveError> {
        if pairs.is_empty() {
            return Err(CurveError::Empty);
        }
        if pairs.len() > MAX_CURVE_POINTS {
            return Err(CurveError::TooManyPoints);
        }

        let mut points = [ControlPoint::new(0, 0); MAX_CURVE_POINTS];
        let mut prev_temp: Option<i32> = None;

        for (i, &(temp_mc, duty_pct)) in pairs.iter().enumerate() {
            if duty_pct > MAX_DUTY_PCT {
                return Err(CurveError::DutyOutOfRange);
            }
            if let Some(prev) = prev_temp {
                if temp_mc <= prev {
                    return Err(CurveError::NotStrictlyAscending);
                }
            }
            points[i] = ControlPoint::new(temp_mc, duty_pct);
            prev_temp = Some(temp_mc);
        }

        Ok(Self {
            points,
            len: pairs.len(),
        })
    }

    /// Constructs a validated [`FanCurve`] from a slice of [`ControlPoint`]s.
    pub fn from_points(pts: &[ControlPoint]) -> Result<Self, CurveError> {
        if pts.is_empty() {
            return Err(CurveError::Empty);
        }
        if pts.len() > MAX_CURVE_POINTS {
            return Err(CurveError::TooManyPoints);
        }

        let mut points = [ControlPoint::new(0, 0); MAX_CURVE_POINTS];
        let mut prev_temp: Option<i32> = None;

        for (i, &pt) in pts.iter().enumerate() {
            if pt.duty_pct > MAX_DUTY_PCT {
                return Err(CurveError::DutyOutOfRange);
            }
            if let Some(prev) = prev_temp {
                if pt.temp_mc <= prev {
                    return Err(CurveError::NotStrictlyAscending);
                }
            }
            points[i] = pt;
            prev_temp = Some(pt.temp_mc);
        }

        Ok(Self {
            points,
            len: pts.len(),
        })
    }

    /// Returns the active sorted control points.
    pub fn points(&self) -> &[ControlPoint] {
        &self.points[..self.len]
    }

    /// Number of control points in the curve.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Always false for valid curves, provided for completeness.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Evaluates the piecewise-linear curve at `temp_mc` (millidegrees Celsius),
    /// returning the target PWM duty in milli-percent (`0..=100_000`).
    pub fn eval_mpct(&self, temp_mc: i32) -> u32 {
        let pts = self.points();
        debug_assert!(!pts.is_empty());

        if temp_mc <= pts[0].temp_mc {
            return (pts[0].duty_pct as u32) * MPCT_PER_PCT;
        }
        let last = pts[pts.len() - 1];
        if temp_mc >= last.temp_mc {
            return (last.duty_pct as u32) * MPCT_PER_PCT;
        }

        // Binary search for the segment containing `temp_mc`:
        // pts[lo].temp_mc <= temp_mc < pts[lo + 1].temp_mc.
        let mut lo = 0usize;
        let mut hi = pts.len() - 1;
        while lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            if pts[mid].temp_mc <= temp_mc {
                lo = mid;
            } else {
                hi = mid;
            }
        }

        let p0 = pts[lo];
        let p1 = pts[lo + 1];
        let dt_total = (p1.temp_mc as i64) - (p0.temp_mc as i64);
        let dt_part = (temp_mc as i64) - (p0.temp_mc as i64);
        let d0 = (p0.duty_pct as i64) * (MPCT_PER_PCT as i64);
        let d1 = (p1.duty_pct as i64) * (MPCT_PER_PCT as i64);
        let dd = d1 - d0;

        // Round half away from zero for deterministic integer interpolation.
        let numer = dt_part * dd;
        let rounded_delta = if numer >= 0 {
            (numer + dt_total / 2) / dt_total
        } else {
            (numer - dt_total / 2) / dt_total
        };

        let result = (d0 + rounded_delta).clamp(0, MAX_DUTY_MPCT as i64);
        result as u32
    }

    /// Evaluates the piecewise-linear curve at `temp_mc` (millidegrees Celsius),
    /// returning the rounded target PWM duty percentage (`0..=100`).
    pub fn eval(&self, temp_mc: i32) -> u8 {
        mpct_to_pct_rounded(self.eval_mpct(temp_mc))
    }
}

/// Built-in thermal/acoustic fan presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FanPreset {
    /// Whisper-quiet acoustics: 0 RPM below 50°C, gentle ramp, 4°C hysteresis.
    Silent = 0,
    /// Everyday laptop balance: light airflow at 45°C, linear ramp, 3°C hysteresis.
    Balanced = 1,
    /// Aggressive cooling for sustained loads: early ramp, fast slew, 2°C hysteresis.
    Performance = 2,
}

impl FanPreset {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Silent),
            1 => Some(Self::Balanced),
            2 => Some(Self::Performance),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    /// Returns the built-in piecewise-linear [`FanCurve`] for this preset.
    pub fn curve(self) -> FanCurve {
        let pairs: &[(i32, u8)] = match self {
            Self::Silent => &[
                (40_000, 0),
                (50_000, 0),
                (60_000, 20),
                (70_000, 40),
                (80_000, 65),
                (90_000, 90),
                (95_000, 100),
            ],
            Self::Balanced => &[
                (35_000, 0),
                (45_000, 20),
                (55_000, 35),
                (65_000, 55),
                (75_000, 75),
                (85_000, 95),
                (90_000, 100),
            ],
            Self::Performance => &[
                (30_000, 20),
                (40_000, 35),
                (50_000, 50),
                (60_000, 70),
                (70_000, 85),
                (80_000, 100),
            ],
        };
        // Built-in tables are statically valid.
        FanCurve::from_pairs(pairs).expect("built-in fan preset curve is valid")
    }

    /// Returns the recommended [`FanControllerConfig`] for this preset.
    pub const fn config(self) -> FanControllerConfig {
        match self {
            Self::Silent => FanControllerConfig {
                hysteresis_mc: 4 * MC_PER_C,
                max_ramp_up_pct_per_sec: 10,
                max_ramp_down_pct_per_sec: 4,
                critical_temp_mc: 95 * MC_PER_C,
            },
            Self::Balanced => FanControllerConfig {
                hysteresis_mc: 3 * MC_PER_C,
                max_ramp_up_pct_per_sec: 15,
                max_ramp_down_pct_per_sec: 6,
                critical_temp_mc: 95 * MC_PER_C,
            },
            Self::Performance => FanControllerConfig {
                hysteresis_mc: 2 * MC_PER_C,
                max_ramp_up_pct_per_sec: 30,
                max_ramp_down_pct_per_sec: 10,
                critical_temp_mc: 90 * MC_PER_C,
            },
        }
    }
}

/// Configuration for [`FanController`] hysteresis, acoustic slew limits, and
/// emergency critical-temperature override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanControllerConfig {
    /// Cooling hysteresis deadband in millidegrees Celsius (e.g. `3_000` = 3°C).
    /// Temperature must drop by at least this much below the latched temperature
    /// before the controller lowers the target fan speed.
    pub hysteresis_mc: i32,
    /// Maximum upward PWM slew rate in percent per second (`0` disables limit).
    pub max_ramp_up_pct_per_sec: u8,
    /// Maximum downward PWM slew rate in percent per second (`0` disables limit).
    pub max_ramp_down_pct_per_sec: u8,
    /// Emergency critical temperature threshold in millidegrees Celsius.
    /// At or above this temperature, PWM is forced immediately to `100%`,
    /// bypassing the slew-rate limiter.
    pub critical_temp_mc: i32,
}

impl FanControllerConfig {
    pub const fn new(
        hysteresis_c: u8,
        max_ramp_up_pct_per_sec: u8,
        max_ramp_down_pct_per_sec: u8,
        critical_temp_c: i32,
    ) -> Self {
        Self {
            hysteresis_mc: (hysteresis_c as i32) * MC_PER_C,
            max_ramp_up_pct_per_sec,
            max_ramp_down_pct_per_sec,
            critical_temp_mc: critical_temp_c * MC_PER_C,
        }
    }
}

/// Output produced by [`FanController::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanUpdate {
    /// Applied PWM duty cycle (`0..=100`%) after hysteresis, slew limiting, and
    /// critical override.
    pub duty_pct: u8,
    /// Unclamped target PWM duty cycle (`0..=100`%) from the curve (or `100`
    /// during critical override).
    pub target_duty_pct: u8,
    /// Effective temperature in millidegrees Celsius after hysteresis filtering.
    pub effective_temp_mc: i32,
    /// `true` when emergency critical-temperature override (`100%` PWM) is active.
    pub critical_override: bool,
    /// `true` when the acoustic slew-rate limiter constrained this update step.
    pub slew_clamped: bool,
}

/// Stateful fan controller implementing piecewise-linear curves, cooling
/// hysteresis, acoustic slew-rate limiting, and critical thermal override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanController {
    curve: FanCurve,
    config: FanControllerConfig,
    latched_temp_mc: Option<i32>,
    current_duty_mpct: Option<u32>,
    critical_active: bool,
}

impl FanController {
    /// Creates a new controller with an explicit [`FanCurve`] and [`FanControllerConfig`].
    pub const fn new(curve: FanCurve, config: FanControllerConfig) -> Self {
        Self {
            curve,
            config,
            latched_temp_mc: None,
            current_duty_mpct: None,
            critical_active: false,
        }
    }

    /// Creates a new controller initialized from a built-in [`FanPreset`].
    pub fn from_preset(preset: FanPreset) -> Self {
        Self::new(preset.curve(), preset.config())
    }

    /// Switches to a built-in [`FanPreset`], preserving current duty for smooth
    /// slew transition to the new curve.
    pub fn set_preset(&mut self, preset: FanPreset) {
        self.curve = preset.curve();
        self.config = preset.config();
    }

    /// Replaces the active [`FanCurve`], preserving current slew state.
    pub fn set_curve(&mut self, curve: FanCurve) {
        self.curve = curve;
    }

    /// Replaces the active [`FanControllerConfig`].
    pub fn set_config(&mut self, config: FanControllerConfig) {
        self.config = config;
    }

    pub const fn curve(&self) -> &FanCurve {
        &self.curve
    }

    pub const fn config(&self) -> FanControllerConfig {
        self.config
    }

    pub const fn is_critical_override(&self) -> bool {
        self.critical_active
    }

    pub fn current_duty_pct(&self) -> Option<u8> {
        self.current_duty_mpct.map(mpct_to_pct_rounded)
    }

    /// Resets latched hysteresis, slew, and critical override state.
    pub fn reset(&mut self) {
        self.latched_temp_mc = None;
        self.current_duty_mpct = None;
        self.critical_active = false;
    }

    /// Advances the fan controller by `dt_ms` milliseconds given the latest
    /// sensor temperature `temp_mc` (millidegrees Celsius).
    pub fn update(&mut self, temp_mc: i32, dt_ms: u32) -> FanUpdate {
        let hyst = self.config.hysteresis_mc.max(0);

        // 1. Update cooling hysteresis latch.
        //    Rising temperatures track immediately; falling temperatures must
        //    drop at least `hysteresis_mc` below the latched temperature before
        //    lowering the effective temperature.
        let effective_temp_mc = match self.latched_temp_mc {
            None => temp_mc,
            Some(latched) => {
                if temp_mc >= latched {
                    temp_mc
                } else if latched.saturating_sub(temp_mc) >= hyst {
                    temp_mc
                } else {
                    latched
                }
            }
        };
        self.latched_temp_mc = Some(effective_temp_mc);

        // 2. Evaluate emergency critical override with release hysteresis.
        if temp_mc >= self.config.critical_temp_mc {
            self.critical_active = true;
        } else if self.critical_active {
            let release_temp = self.config.critical_temp_mc.saturating_sub(hyst);
            if temp_mc <= release_temp {
                self.critical_active = false;
            }
        }

        if self.critical_active {
            self.current_duty_mpct = Some(MAX_DUTY_MPCT);
            return FanUpdate {
                duty_pct: MAX_DUTY_PCT,
                target_duty_pct: MAX_DUTY_PCT,
                effective_temp_mc,
                critical_override: true,
                slew_clamped: false,
            };
        }

        // 3. Evaluate piecewise-linear target duty in milli-percent.
        let target_mpct = self.curve.eval_mpct(effective_temp_mc);
        let target_duty_pct = mpct_to_pct_rounded(target_mpct);

        // 4. Apply acoustic slew-rate limiter (first sample initializes directly).
        let (applied_mpct, slew_clamped) = match self.current_duty_mpct {
            None => (target_mpct, false),
            Some(curr_mpct) => {
                if target_mpct > curr_mpct {
                    let rate = self.config.max_ramp_up_pct_per_sec as u64;
                    if rate == 0 {
                        (target_mpct, false)
                    } else {
                        // rate (%/sec) * dt_ms (ms) = max delta in milli-percent.
                        let max_delta = rate.saturating_mul(dt_ms as u64).min(MAX_DUTY_MPCT as u64) as u32;
                        let wanted = target_mpct - curr_mpct;
                        if wanted > max_delta {
                            (curr_mpct.saturating_add(max_delta).min(MAX_DUTY_MPCT), true)
                        } else {
                            (target_mpct, false)
                        }
                    }
                } else if target_mpct < curr_mpct {
                    let rate = self.config.max_ramp_down_pct_per_sec as u64;
                    if rate == 0 {
                        (target_mpct, false)
                    } else {
                        let max_delta = rate.saturating_mul(dt_ms as u64).min(MAX_DUTY_MPCT as u64) as u32;
                        let wanted = curr_mpct - target_mpct;
                        if wanted > max_delta {
                            (curr_mpct.saturating_sub(max_delta), true)
                        } else {
                            (target_mpct, false)
                        }
                    }
                } else {
                    (curr_mpct, false)
                }
            }
        };

        self.current_duty_mpct = Some(applied_mpct);

        FanUpdate {
            duty_pct: mpct_to_pct_rounded(applied_mpct),
            target_duty_pct,
            effective_temp_mc,
            critical_override: false,
            slew_clamped,
        }
    }
}

#[inline]
fn mpct_to_pct_rounded(mpct: u32) -> u8 {
    let pct = (mpct.saturating_add(MPCT_PER_PCT / 2)) / MPCT_PER_PCT;
    pct.min(MAX_DUTY_PCT as u32) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_validation_rejects_invalid_inputs() {
        assert_eq!(FanCurve::from_pairs(&[]), Err(CurveError::Empty));
        assert_eq!(
            FanCurve::from_pairs(&[(50_000, 101)]),
            Err(CurveError::DutyOutOfRange)
        );
        assert_eq!(
            FanCurve::from_pairs(&[(50_000, 20), (50_000, 40)]),
            Err(CurveError::NotStrictlyAscending)
        );
        assert_eq!(
            FanCurve::from_pairs(&[(60_000, 40), (50_000, 20)]),
            Err(CurveError::NotStrictlyAscending)
        );

        let too_many = [(0, 0); MAX_CURVE_POINTS + 1];
        assert_eq!(FanCurve::from_pairs(&too_many), Err(CurveError::TooManyPoints));
    }

    #[test]
    fn piecewise_linear_interpolation_and_clamping() {
        let curve = FanCurve::from_pairs(&[
            (40_000, 0),
            (60_000, 40),
            (80_000, 100),
        ])
        .unwrap();

        // Below minimum and above maximum clamp to endpoint duties.
        assert_eq!(curve.eval(20_000), 0);
        assert_eq!(curve.eval(40_000), 0);
        assert_eq!(curve.eval(80_000), 100);
        assert_eq!(curve.eval(105_000), 100);

        // Exact midpoints on each linear segment.
        assert_eq!(curve.eval(50_000), 20);
        assert_eq!(curve.eval(70_000), 70);

        // Quarter-segment interpolation.
        assert_eq!(curve.eval(45_000), 10);
        assert_eq!(curve.eval(75_000), 85);
    }

    #[test]
    fn hysteresis_eliminates_fan_hunting_on_oscillating_temp() {
        let curve = FanCurve::from_pairs(&[
            (40_000, 0),
            (80_000, 100),
        ])
        .unwrap();
        // 4°C hysteresis, slew disabled so only hysteresis is under test.
        let cfg = FanControllerConfig::new(4, 0, 0, 95);
        let mut ctrl = FanController::new(curve, cfg);

        // Rise to 64°C -> 60% duty.
        let u0 = ctrl.update(64_000, 1_000);
        assert_eq!(u0.effective_temp_mc, 64_000);
        assert_eq!(u0.duty_pct, 60);

        // Oscillate between 61°C and 64°C (3°C swing < 4°C hysteresis band).
        for temp in [61_000, 63_000, 61_500, 64_000, 60_500, 63_500] {
            let u = ctrl.update(temp, 1_000);
            assert_eq!(u.effective_temp_mc, 64_000);
            assert_eq!(u.duty_pct, 60);
        }

        // Drop by full 4°C to 60°C -> latch releases and duty drops to 50%.
        let u_cool = ctrl.update(60_000, 1_000);
        assert_eq!(u_cool.effective_temp_mc, 60_000);
        assert_eq!(u_cool.duty_pct, 50);

        // Rising edge responds immediately (no delay on heat rise).
        let u_hot = ctrl.update(62_000, 1_000);
        assert_eq!(u_hot.effective_temp_mc, 62_000);
        assert_eq!(u_hot.duty_pct, 55);
    }

    #[test]
    fn slew_rate_limiter_clamps_ramp_up_and_ramp_down() {
        let curve = FanCurve::from_pairs(&[
            (40_000, 0),
            (80_000, 100),
        ])
        .unwrap();
        // 0°C hysteresis, +10%/s ramp up, -5%/s ramp down.
        let cfg = FanControllerConfig::new(0, 10, 5, 95);
        let mut ctrl = FanController::new(curve, cfg);

        // Initial sample sets baseline directly at 40°C -> 0%.
        let u0 = ctrl.update(40_000, 1_000);
        assert_eq!(u0.duty_pct, 0);
        assert!(!u0.slew_clamped);

        // Step jump to 80°C (target 100%) over 1s -> clamped to +10%.
        let u1 = ctrl.update(80_000, 1_000);
        assert_eq!(u1.target_duty_pct, 100);
        assert_eq!(u1.duty_pct, 10);
        assert!(u1.slew_clamped);

        // Sub-second ticks (5 x 200ms = 1s) should smoothly advance another +10% to 20%.
        for _ in 0..5 {
            ctrl.update(80_000, 200);
        }
        assert_eq!(ctrl.current_duty_pct(), Some(20));

        // Drop target to 0% (40°C) over 1s -> clamped to -5% -> 15%.
        let u_down = ctrl.update(40_000, 1_000);
        assert_eq!(u_down.target_duty_pct, 0);
        assert_eq!(u_down.duty_pct, 15);
        assert!(u_down.slew_clamped);

        // 3 more seconds at -5%/s brings duty smoothly to 0% without clamping at the end.
        let u_done = ctrl.update(40_000, 3_000);
        assert_eq!(u_done.duty_pct, 0);
        assert!(!u_done.slew_clamped);
    }

    #[test]
    fn critical_override_forces_100_percent_bypassing_slew_and_releases_with_hysteresis() {
        let mut ctrl = FanController::from_preset(FanPreset::Silent);

        // Baseline cool idle: 45°C -> 0% duty.
        let idle = ctrl.update(45_000, 1_000);
        assert_eq!(idle.duty_pct, 0);
        assert!(!idle.critical_override);

        // Sudden thermal spike to 95°C (Silent critical threshold): must snap to 100% immediately
        // even with a tiny 100ms dt (bypassing the 10%/s ramp-up limiter).
        let crit = ctrl.update(95_000, 100);
        assert!(crit.critical_override);
        assert_eq!(crit.duty_pct, 100);
        assert!(!crit.slew_clamped);

        // Slightly below critical (92°C, within 4°C Silent hysteresis) stays in critical override.
        let still_crit = ctrl.update(92_000, 1_000);
        assert!(still_crit.critical_override);
        assert_eq!(still_crit.duty_pct, 100);

        // Drop to 91°C (95 - 4 = 91°C) releases critical override and resumes slew-limited control.
        let released = ctrl.update(91_000, 1_000);
        assert!(!released.critical_override);
        // Curve target at 91°C is ~92%, ramp down is 4%/s so 100 -> 96%.
        assert_eq!(released.duty_pct, 96);
        assert!(released.slew_clamped);
    }

    #[test]
    fn built_in_presets_are_ordered_aggressively() {
        let silent = FanPreset::Silent.curve();
        let balanced = FanPreset::Balanced.curve();
        let perf = FanPreset::Performance.curve();

        // At 60°C, Performance >= Balanced >= Silent.
        assert!(perf.eval(60_000) >= balanced.eval(60_000));
        assert!(balanced.eval(60_000) >= silent.eval(60_000));

        // Silent allows 0 RPM at 50°C while Performance is already actively cooling.
        assert_eq!(silent.eval(50_000), 0);
        assert!(perf.eval(50_000) >= 50);

        // Preset round-trip by u8.
        assert_eq!(FanPreset::from_u8(0), Some(FanPreset::Silent));
        assert_eq!(FanPreset::from_u8(1), Some(FanPreset::Balanced));
        assert_eq!(FanPreset::from_u8(2), Some(FanPreset::Performance));
        assert_eq!(FanPreset::from_u8(3), None);
    }
}
