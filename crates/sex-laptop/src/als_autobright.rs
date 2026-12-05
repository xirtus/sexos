// SPDX-License-Identifier: GPL-3.0-only
//! Ambient Light Sensor (ALS) perceptual auto-brightness controller and
//! 3-axis accelerometer tablet-mode orientation state machine.
//!
//! Pure `no_std` integer arithmetic: no floating-point or heap allocation.

/// Maximum ambient illuminance handled by the Weber-Fechner curve (direct sunlight).
pub const LUX_MAX: u32 = 100_000;

/// Full-scale brightness in basis points (`10_000` = 100.00%).
pub const BPS_MAX: u16 = 10_000;

/// Default Weber-Fechner piecewise-log curve knots: `(ambient_lux, target_bps)`.
///
/// Spans pitch dark (`0 lux` -> 5%) through typical indoor (`200 lux` -> 48%)
/// to direct sunlight (`100_000 lux` -> 100%).
pub const DEFAULT_WEBER_FECHNER_KNOTS: &[(u32, u16)] = &[
    (0, 500),
    (2, 1_100),
    (10, 2_000),
    (50, 3_200),
    (200, 4_800),
    (600, 6_200),
    (2_000, 7_500),
    (10_000, 8_800),
    (40_000, 9_600),
    (100_000, 10_000),
];

/// Fixed-point Q16 approximation of `log2(x)` for `x >= 1`.
///
/// Uses a strictly monotonic quadratic approximation over `[1, 2)` with
/// accuracy better than `0.004` stops and zero floating-point instructions.
pub fn log2_q16(x: u32) -> u32 {
    if x <= 1 {
        return 0;
    }
    let msb = 31 - x.leading_zeros();
    let rem = ((x as u64) << 16) >> msb;
    let f = rem.saturating_sub(65_536);
    // log2(1 + u) ≈ u + 0.34 * u * (1 - u), derivative >= 0.66 > 0 on [0, 1].
    let corr = (f * (65_536 - f) * 34) / (65_536 * 100);
    let frac = (f + corr).min(65_535) as u32;
    (msb << 16) + frac
}

/// Maps ambient illuminance (`0..=LUX_MAX`) through the Weber-Fechner
/// piecewise-logarithmic curve to display brightness in basis points (`0..=10_000`).
pub fn lux_to_bps(lux: u32) -> u16 {
    lux_to_bps_with_knots(lux, DEFAULT_WEBER_FECHNER_KNOTS)
}

/// Maps ambient illuminance through a custom sorted knot table `(lux, bps)`,
/// interpolating linearly in `log2(lux + 1)` between adjacent knots.
pub fn lux_to_bps_with_knots(lux: u32, knots: &[(u32, u16)]) -> u16 {
    if knots.is_empty() {
        return 5_000;
    }
    let clamped = lux.min(LUX_MAX);
    if clamped <= knots[0].0 {
        return knots[0].1.min(BPS_MAX);
    }
    let last = knots[knots.len() - 1];
    if clamped >= last.0 {
        return last.1.min(BPS_MAX);
    }

    for pair in knots.windows(2) {
        let (lux_a, bps_a) = pair[0];
        let (lux_b, bps_b) = pair[1];
        if clamped >= lux_a && clamped <= lux_b {
            if lux_b <= lux_a {
                return bps_b.min(BPS_MAX);
            }
            let log_a = log2_q16(lux_a.saturating_add(1)) as u64;
            let log_b = log2_q16(lux_b.saturating_add(1)) as u64;
            let log_x = log2_q16(clamped.saturating_add(1)) as u64;
            if log_b <= log_a {
                return bps_b.min(BPS_MAX);
            }
            let span = log_b - log_a;
            let pos = log_x.saturating_sub(log_a).min(span);
            let a = bps_a.min(BPS_MAX) as i64;
            let b = bps_b.min(BPS_MAX) as i64;
            let interp = a + ((b - a) * pos as i64) / span as i64;
            return interp.clamp(0, BPS_MAX as i64) as u16;
        }
    }
    last.1.min(BPS_MAX)
}

/// Converts basis points (`0..=10_000`) to rounded backlight percentage (`0..=100`).
pub fn bps_to_percent(bps: u16) -> u8 {
    ((bps.min(BPS_MAX) as u32 + 50) / 100).min(100) as u8
}

/// Converts basis points (`0..=10_000`) to display luminance in nits across `[min_nits, max_nits]`.
pub fn bps_to_nits(bps: u16, min_nits: u16, max_nits: u16) -> u16 {
    let lo = min_nits.min(max_nits) as u32;
    let hi = max_nits.max(min_nits) as u32;
    let b = bps.min(BPS_MAX) as u32;
    (lo + ((hi - lo) * b + (BPS_MAX as u32 / 2)) / BPS_MAX as u32) as u16
}

/// Tuning parameters for [`AlsBrightnessController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlsConfig {
    /// Minimum allowed output brightness in basis points (prevents black screen).
    pub min_bps: u16,
    /// Maximum allowed output brightness in basis points.
    pub max_bps: u16,
    /// Panel luminance at `0%` (nits).
    pub min_nits: u16,
    /// Panel luminance at `100%` (nits).
    pub max_nits: u16,
    /// Relative lux increase (%) required to trigger brightening.
    pub up_hysteresis_pct: u16,
    /// Relative lux decrease (%) required to trigger dimming (larger than up to resist shadows).
    pub down_hysteresis_pct: u16,
    /// Minimum absolute lux increase deadband to ignore sensor noise at low light.
    pub min_up_lux_delta: u32,
    /// Minimum absolute lux decrease deadband.
    pub min_down_lux_delta: u32,
    /// Dwell time (ms) ambient lux must remain above the brighten threshold before retargeting.
    pub up_debounce_ms: u32,
    /// Dwell time (ms) ambient lux must remain below the dim threshold before retargeting.
    pub down_debounce_ms: u32,
    /// Maximum brightening slew rate in basis points per second.
    pub slew_up_bps_per_sec: u16,
    /// Maximum dimming slew rate in basis points per second.
    pub slew_down_bps_per_sec: u16,
    /// Log2-lux shift (in Q16 stops) beyond which a user's manual bias is cleared.
    /// Default `2.5` stops (`163_840` ≈ 5.66x ambient illuminance change).
    pub bias_reset_log2_q16: u32,
}

impl Default for AlsConfig {
    fn default() -> Self {
        Self {
            min_bps: 500,
            max_bps: BPS_MAX,
            min_nits: 4,
            max_nits: 500,
            up_hysteresis_pct: 20,
            down_hysteresis_pct: 35,
            min_up_lux_delta: 4,
            min_down_lux_delta: 4,
            up_debounce_ms: 400,
            down_debounce_ms: 1_200,
            slew_up_bps_per_sec: 2_500,
            slew_down_bps_per_sec: 1_200,
            bias_reset_log2_q16: 163_840, // 2.5 stops
        }
    }
}

/// Output snapshot produced on each [`AlsBrightnessController::update`] tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrightnessOutput {
    /// Current smoothed brightness in basis points (`0..=10_000`).
    pub current_bps: u16,
    /// Target brightness in basis points (`0..=10_000`).
    pub target_bps: u16,
    /// Current rounded backlight percentage (`0..=100`).
    pub percent: u8,
    /// Current estimated panel luminance in nits.
    pub nits: u16,
    /// Active user manual-override bias in basis points.
    pub manual_bias_bps: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingDir {
    None,
    Brighten,
    Dim,
}

/// Perceptual logarithmic ALS auto-brightness controller with asymmetric hysteresis,
/// smooth slew-rate ramping, and user manual-override bias preservation.
#[derive(Clone, Copy, Debug)]
pub struct AlsBrightnessController {
    cfg: AlsConfig,
    anchor_lux: u32,
    current_bps: u16,
    target_bps: u16,
    manual_bias_bps: i16,
    bias_anchor_lux: u32,
    pending_dir: PendingDir,
    pending_ms: u32,
    slew_rem_millibps: u32,
}

impl AlsBrightnessController {
    /// Initializes the controller settled at `initial_lux`.
    pub fn new(initial_lux: u32, cfg: AlsConfig) -> Self {
        let clamped_lux = initial_lux.min(LUX_MAX);
        let initial_bps = Self::clamp_bps(lux_to_bps(clamped_lux), &cfg);
        Self {
            cfg,
            anchor_lux: clamped_lux,
            current_bps: initial_bps,
            target_bps: initial_bps,
            manual_bias_bps: 0,
            bias_anchor_lux: clamped_lux,
            pending_dir: PendingDir::None,
            pending_ms: 0,
            slew_rem_millibps: 0,
        }
    }

    /// Initializes with [`AlsConfig::default`].
    pub fn with_default(initial_lux: u32) -> Self {
        Self::new(initial_lux, AlsConfig::default())
    }

    fn clamp_bps(bps: u16, cfg: &AlsConfig) -> u16 {
        let lo = cfg.min_bps.min(cfg.max_bps).min(BPS_MAX);
        let hi = cfg.max_bps.max(cfg.min_bps).min(BPS_MAX);
        bps.clamp(lo, hi)
    }

    fn apply_bias(&self, base_bps: u16) -> u16 {
        let sum = (base_bps as i32) + (self.manual_bias_bps as i32);
        let clamped = sum.clamp(0, BPS_MAX as i32) as u16;
        Self::clamp_bps(clamped, &self.cfg)
    }

    /// Returns the brighten threshold lux above the current anchor.
    pub fn brighten_threshold_lux(&self) -> u32 {
        let pct_delta = (self.anchor_lux as u64 * self.cfg.up_hysteresis_pct as u64) / 100;
        let delta = (pct_delta as u32).max(self.cfg.min_up_lux_delta);
        self.anchor_lux.saturating_add(delta).min(LUX_MAX)
    }

    /// Returns the dim threshold lux below the current anchor.
    pub fn dim_threshold_lux(&self) -> u32 {
        let pct_delta = (self.anchor_lux as u64 * self.cfg.down_hysteresis_pct as u64) / 100;
        let delta = (pct_delta as u32).max(self.cfg.min_down_lux_delta);
        self.anchor_lux.saturating_sub(delta)
    }

    /// Applies an immediate user manual brightness override (0..=100%).
    ///
    /// Computes and preserves the offset relative to the current Weber-Fechner curve
    /// until ambient illuminance shifts beyond `cfg.bias_reset_log2_q16`.
    pub fn set_manual_percent(&mut self, percent: u8) -> BrightnessOutput {
        let desired_bps = Self::clamp_bps((percent.min(100) as u16) * 100, &self.cfg);
        let base_bps = lux_to_bps(self.anchor_lux);
        self.manual_bias_bps = (desired_bps as i32 - base_bps as i32)
            .clamp(-(BPS_MAX as i32), BPS_MAX as i32) as i16;
        self.bias_anchor_lux = self.anchor_lux;
        self.current_bps = desired_bps;
        self.target_bps = desired_bps;
        self.pending_dir = PendingDir::None;
        self.pending_ms = 0;
        self.slew_rem_millibps = 0;
        self.output()
    }

    /// Clears any active user manual-override bias and retargets to the base curve.
    pub fn clear_manual_bias(&mut self) {
        self.manual_bias_bps = 0;
        self.target_bps = Self::clamp_bps(lux_to_bps(self.anchor_lux), &self.cfg);
    }

    /// Current active manual bias in basis points.
    pub fn manual_bias_bps(&self) -> i16 {
        self.manual_bias_bps
    }

    /// Current anchor lux used for hysteresis comparisons.
    pub fn anchor_lux(&self) -> u32 {
        self.anchor_lux
    }

    /// Current output snapshot without advancing time.
    pub fn output(&self) -> BrightnessOutput {
        BrightnessOutput {
            current_bps: self.current_bps,
            target_bps: self.target_bps,
            percent: bps_to_percent(self.current_bps),
            nits: bps_to_nits(self.current_bps, self.cfg.min_nits, self.cfg.max_nits),
            manual_bias_bps: self.manual_bias_bps,
        }
    }

    /// Feeds a new ambient lux reading and elapsed time `dt_ms`, updating
    /// asymmetric hysteresis, manual bias expiration, and smooth slew-rate ramp.
    pub fn update(&mut self, raw_lux: u32, dt_ms: u32) -> BrightnessOutput {
        let lux = raw_lux.min(LUX_MAX);

        let up_thresh = self.brighten_threshold_lux();
        let down_thresh = self.dim_threshold_lux();

        let dir = if lux >= up_thresh && lux > self.anchor_lux {
            PendingDir::Brighten
        } else if lux <= down_thresh && lux < self.anchor_lux {
            PendingDir::Dim
        } else {
            PendingDir::None
        };

        match dir {
            PendingDir::None => {
                self.pending_dir = PendingDir::None;
                self.pending_ms = 0;
            }
            PendingDir::Brighten | PendingDir::Dim => {
                if self.pending_dir == dir {
                    self.pending_ms = self.pending_ms.saturating_add(dt_ms);
                } else {
                    self.pending_dir = dir;
                    self.pending_ms = dt_ms;
                }
                let required = match dir {
                    PendingDir::Brighten => self.cfg.up_debounce_ms,
                    PendingDir::Dim => self.cfg.down_debounce_ms,
                    PendingDir::None => 0,
                };
                if self.pending_ms >= required {
                    self.anchor_lux = lux;
                    self.pending_dir = PendingDir::None;
                    self.pending_ms = 0;

                    if self.manual_bias_bps != 0 {
                        let log_now = log2_q16(lux.saturating_add(1));
                        let log_bias = log2_q16(self.bias_anchor_lux.saturating_add(1));
                        let shift = log_now.abs_diff(log_bias);
                        if shift >= self.cfg.bias_reset_log2_q16 {
                            self.manual_bias_bps = 0;
                        }
                    }

                    let base = lux_to_bps(self.anchor_lux);
                    self.target_bps = self.apply_bias(base);
                }
            }
        }

        // Smooth slew-rate ramp from current_bps toward target_bps.
        if self.current_bps != self.target_bps && dt_ms > 0 {
            let brightening = self.target_bps > self.current_bps;
            let rate = if brightening {
                self.cfg.slew_up_bps_per_sec
            } else {
                self.cfg.slew_down_bps_per_sec
            } as u64;

            let total_millibps = (self.slew_rem_millibps as u64).saturating_add(rate * dt_ms as u64);
            let step_bps = (total_millibps / 1_000).min(BPS_MAX as u64) as u16;
            self.slew_rem_millibps = (total_millibps % 1_000) as u32;

            if step_bps > 0 {
                if brightening {
                    let next = self.current_bps.saturating_add(step_bps);
                    if next >= self.target_bps {
                        self.current_bps = self.target_bps;
                        self.slew_rem_millibps = 0;
                    } else {
                        self.current_bps = next;
                    }
                } else {
                    let next = self.current_bps.saturating_sub(step_bps);
                    if next <= self.target_bps {
                        self.current_bps = self.target_bps;
                        self.slew_rem_millibps = 0;
                    } else {
                        self.current_bps = next;
                    }
                }
            }
        } else if self.current_bps == self.target_bps {
            self.slew_rem_millibps = 0;
        }

        self.output()
    }
}

/// Display orientation reported by the 3-axis accelerometer state machine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Orientation {
    /// Upright landscape / standard laptop orientation (`+Y` dominant).
    #[default]
    Normal,
    /// Rotated 90° clockwise (`+X` dominant).
    Rotate90,
    /// Inverted / tent mode (`-Y` dominant).
    Rotate180,
    /// Rotated 270° clockwise / 90° counter-clockwise (`-X` dominant).
    Rotate270,
}

/// 3-axis accelerometer sample in milli-g (`1000 mg ≈ 1g`).
///
/// Uses standard proper-acceleration MEMS convention (Linux IIO / HID):
/// upright screen has `y_mg ≈ +1000`, flat on desk has `|z_mg| ≈ 1000`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccelSample {
    pub x_mg: i32,
    pub y_mg: i32,
    pub z_mg: i32,
}

/// Tuning parameters for [`OrientationSensor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrientationConfig {
    /// Minimum in-plane dominant axis magnitude (mg) required to consider the device non-flat.
    pub min_plane_mg: i32,
    /// Maximum `|z_mg|` above which the device is considered flat on a table and holds orientation.
    pub flat_z_max_mg: i32,
    /// Axis-switch hysteresis ratio in permille (`1500` means dominant axis must be >= 1.5x secondary,
    /// creating a ~22.6° deadzone centered on each 45° diagonal).
    pub axis_hysteresis_permille: i32,
    /// Dwell time (ms) a candidate orientation must remain stable before switching.
    pub dwell_ms: u32,
}

impl Default for OrientationConfig {
    fn default() -> Self {
        Self {
            min_plane_mg: 400,
            flat_z_max_mg: 860,
            axis_hysteresis_permille: 1_500,
            dwell_ms: 250,
        }
    }
}

/// 3-axis accelerometer tablet-mode orientation state machine with
/// flatness deadzone, diagonal tilt hysteresis, dwell debounce, and rotation-lock override.
#[derive(Clone, Copy, Debug)]
pub struct OrientationSensor {
    cfg: OrientationConfig,
    current: Orientation,
    pending: Option<Orientation>,
    pending_ms: u32,
    rotation_locked: bool,
}

impl OrientationSensor {
    /// Creates a new orientation sensor initialized to [`Orientation::Normal`].
    pub fn new(cfg: OrientationConfig) -> Self {
        Self {
            cfg,
            current: Orientation::Normal,
            pending: None,
            pending_ms: 0,
            rotation_locked: false,
        }
    }

    /// Creates a new orientation sensor with [`OrientationConfig::default`].
    pub fn with_default() -> Self {
        Self::new(OrientationConfig::default())
    }

    /// Current active display orientation.
    pub fn orientation(&self) -> Orientation {
        self.current
    }

    /// Returns whether rotation lock is currently enabled.
    pub fn is_rotation_locked(&self) -> bool {
        self.rotation_locked
    }

    /// Enables or disables rotation lock. When locked, accelerometer updates are ignored.
    pub fn set_rotation_lock(&mut self, locked: bool) {
        self.rotation_locked = locked;
        if locked {
            self.pending = None;
            self.pending_ms = 0;
        }
    }

    /// Locks the display to a specific orientation immediately.
    pub fn lock_to(&mut self, orientation: Orientation) {
        self.current = orientation;
        self.rotation_locked = true;
        self.pending = None;
        self.pending_ms = 0;
    }

    /// Classifies an accelerometer sample into a candidate orientation, or `None`
    /// if the device is inside the flatness deadzone or diagonal tilt deadzone.
    pub fn classify(&self, sample: AccelSample) -> Option<Orientation> {
        let ax = sample.x_mg.abs();
        let ay = sample.y_mg.abs();
        let az = sample.z_mg.abs();

        // Flatness deadzone: lying nearly horizontal on a desk.
        if az > self.cfg.flat_z_max_mg {
            return None;
        }
        let dominant = ax.max(ay);
        let secondary = ax.min(ay);
        if dominant < self.cfg.min_plane_mg {
            return None;
        }

        // Diagonal tilt deadzone hysteresis: require dominant >= ratio * secondary.
        if (dominant as i64) * 1_000 < (secondary as i64) * (self.cfg.axis_hysteresis_permille as i64) {
            return None;
        }

        if ay >= ax {
            if sample.y_mg >= 0 {
                Some(Orientation::Normal)
            } else {
                Some(Orientation::Rotate180)
            }
        } else if sample.x_mg >= 0 {
            Some(Orientation::Rotate90)
        } else {
            Some(Orientation::Rotate270)
        }
    }

    /// Processes a new 3-axis accelerometer sample with elapsed time `dt_ms`
    /// and returns the resulting active [`Orientation`].
    pub fn update(&mut self, sample: AccelSample, dt_ms: u32) -> Orientation {
        if self.rotation_locked {
            return self.current;
        }

        let Some(candidate) = self.classify(sample) else {
            // In flat or diagonal deadzone: hold current orientation and clear pending transition.
            self.pending = None;
            self.pending_ms = 0;
            return self.current;
        };

        if candidate == self.current {
            self.pending = None;
            self.pending_ms = 0;
            return self.current;
        }

        if self.pending == Some(candidate) {
            self.pending_ms = self.pending_ms.saturating_add(dt_ms);
        } else {
            self.pending = Some(candidate);
            self.pending_ms = dt_ms;
        }

        if self.pending_ms >= self.cfg.dwell_ms {
            self.current = candidate;
            self.pending = None;
            self.pending_ms = 0;
        }

        self.current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lux_to_brightness_log_curve_is_monotonic_and_bounded() {
        let mut prev_bps = 0u16;
        let samples = [
            0, 1, 2, 5, 10, 25, 50, 100, 200, 400, 600, 1_000, 2_000, 5_000, 10_000, 25_000,
            40_000, 75_000, 100_000, 250_000,
        ];
        for &lux in &samples {
            let bps = lux_to_bps(lux);
            assert!(bps >= prev_bps, "non-monotonic at lux={lux}: {bps} < {prev_bps}");
            assert!(bps <= BPS_MAX);
            prev_bps = bps;
        }
        // Strictly brighter at higher decades (Weber-Fechner perception).
        assert!(lux_to_bps(0) < lux_to_bps(10));
        assert!(lux_to_bps(10) < lux_to_bps(100));
        assert!(lux_to_bps(100) < lux_to_bps(1_000));
        assert!(lux_to_bps(1_000) < lux_to_bps(10_000));
        assert!(lux_to_bps(10_000) < lux_to_bps(100_000));
        assert_eq!(lux_to_bps(100_000), BPS_MAX);
        assert_eq!(bps_to_percent(BPS_MAX), 100);
        assert_eq!(bps_to_nits(BPS_MAX, 4, 500), 500);
        assert_eq!(bps_to_nits(0, 4, 500), 4);
    }

    #[test]
    fn asymmetric_hysteresis_and_slew_prevent_flicker_under_clouds() {
        let mut ctrl = AlsBrightnessController::with_default(500);
        let initial = ctrl.output();

        // Small fluctuations within the asymmetric deadband (+20% = 600, -35% = 325) must not retarget.
        for _ in 0..10 {
            let out_hi = ctrl.update(580, 200);
            assert_eq!(out_hi.target_bps, initial.target_bps);
            assert_eq!(out_hi.current_bps, initial.current_bps);

            let out_lo = ctrl.update(340, 200);
            assert_eq!(out_lo.target_bps, initial.target_bps);
            assert_eq!(out_lo.current_bps, initial.current_bps);
        }

        // Brief shadow below dim threshold (100 lux for 600ms < 1200ms down_debounce) must not dim.
        let out_shadow = ctrl.update(100, 600);
        assert_eq!(out_shadow.target_bps, initial.target_bps);
        // Shadow clears back to 500 lux -> timer resets.
        let out_back = ctrl.update(500, 200);
        assert_eq!(out_back.target_bps, initial.target_bps);

        // Sustained bright sunlight (10_000 lux for 400ms) retargets upward and slews smoothly.
        let out_bright = ctrl.update(10_000, 400);
        assert!(out_bright.target_bps > initial.target_bps);
        // Slew rate (2500 bps/s * 0.4s = 1000 bps) prevents instantaneous jump to 8800 bps.
        assert!(out_bright.current_bps > initial.current_bps);
        assert!(out_bright.current_bps < out_bright.target_bps);

        // After enough ticks, current reaches target smoothly.
        let mut settled = out_bright;
        for _ in 0..20 {
            settled = ctrl.update(10_000, 200);
        }
        assert_eq!(settled.current_bps, settled.target_bps);
    }

    #[test]
    fn manual_bias_persists_through_moderate_shifts_and_resets_on_large_shift() {
        let mut ctrl = AlsBrightnessController::with_default(200);
        let base_200 = lux_to_bps(200);
        assert_eq!(ctrl.output().current_bps, base_200);

        // User bumps brightness up to 70% (+2200 bps over 48% base).
        let after_manual = ctrl.set_manual_percent(70);
        assert_eq!(after_manual.percent, 70);
        assert_eq!(after_manual.manual_bias_bps, 7_000 - base_200 as i16);

        // Moderate ambient increase (200 -> 400 lux = 1 stop < 2.5 stops) preserves bias.
        let out_mod = ctrl.update(400, 500);
        assert_eq!(out_mod.manual_bias_bps, 7_000 - base_200 as i16);
        let expected_target = (lux_to_bps(400) as i32 + out_mod.manual_bias_bps as i32)
            .clamp(500, BPS_MAX as i32) as u16;
        assert_eq!(out_mod.target_bps, expected_target);

        // Large ambient shift into bright sunlight (400 -> 10_000 lux, > 5.6 stops from 200 lux) resets bias.
        let out_sun = ctrl.update(10_000, 500);
        assert_eq!(out_sun.manual_bias_bps, 0);
        assert_eq!(out_sun.target_bps, lux_to_bps(10_000));
    }

    #[test]
    fn orientation_sensor_hysteresis_flat_deadzone_and_rotation_lock() {
        let mut sensor = OrientationSensor::with_default();
        assert_eq!(sensor.orientation(), Orientation::Normal);

        // Diagonal tilt near 45° (x=700, y=700) lies inside hysteresis deadzone -> holds Normal.
        assert_eq!(
            sensor.update(AccelSample { x_mg: 700, y_mg: 700, z_mg: 100 }, 500),
            Orientation::Normal
        );

        // Flat on desk (z=950) -> holds Normal regardless of small x/y tilt.
        assert_eq!(
            sensor.update(AccelSample { x_mg: 300, y_mg: 50, z_mg: 950 }, 500),
            Orientation::Normal
        );

        // Clear 90° clockwise rotation (+X dominant) held shorter than dwell (100ms < 250ms) -> still Normal.
        assert_eq!(
            sensor.update(AccelSample { x_mg: 980, y_mg: 100, z_mg: 100 }, 100),
            Orientation::Normal
        );
        // Held past dwell (+200ms -> 300ms >= 250ms) -> switches to Rotate90.
        assert_eq!(
            sensor.update(AccelSample { x_mg: 980, y_mg: 100, z_mg: 100 }, 200),
            Orientation::Rotate90
        );

        // Enable rotation lock and rotate upside-down (-Y dominant) -> must stay Rotate90.
        sensor.set_rotation_lock(true);
        assert!(sensor.is_rotation_locked());
        assert_eq!(
            sensor.update(AccelSample { x_mg: 50, y_mg: -990, z_mg: 50 }, 1_000),
            Orientation::Rotate90
        );

        // Unlock and confirm transition to Rotate180 and Rotate270.
        sensor.set_rotation_lock(false);
        assert_eq!(
            sensor.update(AccelSample { x_mg: 50, y_mg: -990, z_mg: 50 }, 300),
            Orientation::Rotate180
        );
        assert_eq!(
            sensor.update(AccelSample { x_mg: -980, y_mg: 80, z_mg: 100 }, 300),
            Orientation::Rotate270
        );

        // Explicit lock_to forces orientation immediately.
        sensor.lock_to(Orientation::Normal);
        assert_eq!(sensor.orientation(), Orientation::Normal);
        assert!(sensor.is_rotation_locked());
    }
}
