// SPDX-License-Identifier: GPL-3.0-only
//! Laptop power profiles and smooth EWMA battery ETA estimation.
//!
//! Zero-heap, `#![no_std]`-compatible, and host-testable (`rustc --test`).
//!
//! - [`PowerProfile`]: `Performance`, `Balanced`, and `Quiet` with explicit
//!   turbo, P-state cap, screen dim timeout, and tickless policy parameters.
//! - [`PowerProfileEngine`]: automatic AC/battery profile switching plus
//!   low-battery auto-drop to `Quiet` at `<= 15%`.
//! - [`EwmaRateEstimator`]: fixed-point (`alpha = 1/8`) milliwatt rate
//!   smoother that rejects transient spikes on AC plug/unplug transitions and
//!   computes rock-steady `minutes_remaining` and `time_to_full_min`.

/// Battery percentage threshold at or below which the engine auto-drops to `Quiet`
/// while running on battery power.
pub const LOW_BATTERY_THRESHOLD_PCT: u8 = 15;

/// Longest battery ETA worth reporting (48 hours = 2880 minutes).
pub const MAX_ETA_MINUTES: u16 = 48 * 60;

/// ACPI unknown-value sentinel for `_BST` rate/capacity fields.
pub const RATE_UNKNOWN: u64 = 0xFFFF_FFFF;

/// Upper plausibility bound for instantaneous battery rate (500 W = 500,000 mW).
pub const MAX_PLAUSIBLE_MW: u64 = 500_000;

/// Number of samples discarded immediately after an AC plug/unplug or
/// charge/discharge mode transition so firmware settle spikes do not pollute EWMA.
pub const TRANSITION_SETTLE_SAMPLES: u8 = 2;

/// Number of consecutive out-of-band samples required before accepting a genuine
/// step-change in sustained power draw.
pub const OUTLIER_CONFIRM_STREAK: u8 = 3;

/// Fixed-point scaling factor for Q8 EWMA arithmetic (no floating point, no drift).
const EWMA_SCALE: u64 = 256;

/// Turbo boost policy for a power profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurboMode {
    /// Full turbo boost allowed without throttling.
    Full,
    /// Adaptive turbo boost under balanced energy-performance preference.
    Adaptive,
    /// Turbo boost disabled; CPU P-state capped for cool/quiet operation.
    Capped,
}

/// Laptop power profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PowerProfile {
    /// Full turbo, 10-minute screen dim timeout.
    Performance = 0,
    /// Adaptive turbo, 5-minute screen dim timeout.
    Balanced = 1,
    /// Capped P-state, 2-minute screen dim timeout, aggressive tickless idle.
    Quiet = 2,
}

/// Concrete hardware/UX policy associated with a [`PowerProfile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePolicy {
    pub turbo: TurboMode,
    /// Maximum CPU P-state percentage (`1..=100`).
    pub pstate_cap_pct: u8,
    /// Display dim timeout in seconds.
    pub dim_timeout_secs: u16,
    /// Whether aggressive tickless idle scheduling is requested.
    pub aggressive_tickless: bool,
    /// Intel HWP / AMD CPPC energy-performance preference (`0x00`..=`0xFF`).
    pub epp: u8,
}

impl PowerProfile {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Performance),
            1 => Some(Self::Balanced),
            2 => Some(Self::Quiet),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::Quiet => "quiet",
        }
    }

    pub const fn policy(self) -> ProfilePolicy {
        match self {
            Self::Performance => ProfilePolicy {
                turbo: TurboMode::Full,
                pstate_cap_pct: 100,
                dim_timeout_secs: 10 * 60,
                aggressive_tickless: false,
                epp: 0x00,
            },
            Self::Balanced => ProfilePolicy {
                turbo: TurboMode::Adaptive,
                pstate_cap_pct: 100,
                dim_timeout_secs: 5 * 60,
                aggressive_tickless: false,
                epp: 0x80,
            },
            Self::Quiet => ProfilePolicy {
                turbo: TurboMode::Capped,
                pstate_cap_pct: 70,
                dim_timeout_secs: 2 * 60,
                aggressive_tickless: true,
                epp: 0xC0,
            },
        }
    }
}

/// Battery charge/discharge direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeState {
    /// Neither charging nor discharging (e.g., full on AC).
    Idle,
    /// Actively discharging on battery.
    Discharging,
    /// Actively charging from AC.
    Charging,
}

/// Fixed-point EWMA (`alpha = 1/8`) estimator for battery power rate (mW / mA).
///
/// Rejects transient outlier readings after AC plug/unplug transitions and
/// filters single-sample instantaneous spikes while adapting cleanly to
/// sustained workload changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EwmaRateEstimator {
    mode: ChargeState,
    /// Q8 fixed-point smoothed rate (`rate_mw * 256`). 0 means uninitialized.
    scaled_mw: u64,
    /// Number of accepted samples in the current mode.
    samples: u32,
    /// Remaining samples to ignore after a mode or AC transition.
    settle_remaining: u8,
    /// Consecutive out-of-band readings seen (allows sustained load shifts).
    outlier_streak: u8,
    /// Last rejected outlier sample, used to confirm a sustained shift.
    pending_outlier_mw: u64,
}

impl EwmaRateEstimator {
    pub const fn new() -> Self {
        Self {
            mode: ChargeState::Idle,
            scaled_mw: 0,
            samples: 0,
            settle_remaining: 0,
            outlier_streak: 0,
            pending_outlier_mw: 0,
        }
    }

    /// Reset smoothing state and arm the post-transition settle window.
    pub fn on_power_transition(&mut self, new_mode: ChargeState) {
        self.mode = new_mode;
        self.scaled_mw = 0;
        self.samples = 0;
        self.settle_remaining = TRANSITION_SETTLE_SAMPLES;
        self.outlier_streak = 0;
        self.pending_outlier_mw = 0;
    }

    /// Current charge/discharge mode tracked by the estimator.
    pub const fn mode(&self) -> ChargeState {
        self.mode
    }

    /// Current smoothed rate in mW (or mA, matching firmware units), if ready.
    pub const fn smoothed_rate_mw(&self) -> Option<u32> {
        if self.scaled_mw == 0 {
            None
        } else {
            Some(((self.scaled_mw + EWMA_SCALE / 2) / EWMA_SCALE) as u32)
        }
    }

    /// Number of accepted samples since the last mode transition.
    pub const fn sample_count(&self) -> u32 {
        self.samples
    }

    /// Feed a new instantaneous rate sample. Returns `true` if accepted into
    /// the EWMA, `false` if rejected as invalid, settling, or an outlier spike.
    pub fn observe(&mut self, mode: ChargeState, rate_mw: u64) -> bool {
        if mode != self.mode {
            if self.samples > 0 || self.mode != ChargeState::Idle {
                self.on_power_transition(mode);
            } else {
                // First observation from cold start: enter mode immediately without blanking.
                self.mode = mode;
            }
        }

        if mode == ChargeState::Idle {
            self.scaled_mw = 0;
            self.samples = 0;
            self.outlier_streak = 0;
            return false;
        }

        if rate_mw == 0 || rate_mw == RATE_UNKNOWN || rate_mw > MAX_PLAUSIBLE_MW {
            return false;
        }

        if self.settle_remaining > 0 {
            self.settle_remaining -= 1;
            return false;
        }

        if self.scaled_mw == 0 {
            self.scaled_mw = rate_mw * EWMA_SCALE;
            self.samples = 1;
            self.outlier_streak = 0;
            return true;
        }

        let current_mw = (self.scaled_mw + EWMA_SCALE / 2) / EWMA_SCALE;
        // Once warmed up (>= 3 samples), reject single-sample spikes that exceed
        // 3x or drop below 1/4x of the smoothed rate unless sustained for
        // OUTLIER_CONFIRM_STREAK consecutive readings.
        let is_outlier = self.samples >= 3
            && (rate_mw > current_mw.saturating_mul(3) || rate_mw.saturating_mul(4) < current_mw);

        if is_outlier {
            let same_side = (rate_mw > current_mw) == (self.pending_outlier_mw > current_mw)
                || self.outlier_streak == 0;
            if same_side {
                self.outlier_streak = self.outlier_streak.saturating_add(1);
            } else {
                self.outlier_streak = 1;
            }
            self.pending_outlier_mw = rate_mw;

            if self.outlier_streak < OUTLIER_CONFIRM_STREAK {
                return false;
            }
            // Sustained regime change confirmed: accept and clear streak.
            self.outlier_streak = 0;
        } else {
            self.outlier_streak = 0;
        }

        // Exact alpha = 1/8 EWMA in Q8 fixed-point:
        // scaled_new = (scaled_old * 7 + rate_mw * 256 + 4) / 8
        let target = rate_mw * EWMA_SCALE;
        self.scaled_mw = (self.scaled_mw * 7 + target + 4) / 8;
        self.samples = self.samples.saturating_add(1);
        true
    }

    /// Estimated minutes until battery empty while discharging.
    pub fn minutes_remaining(&self, remaining_mwh: u64) -> Option<u16> {
        if self.mode != ChargeState::Discharging {
            return None;
        }
        let rate = self.smoothed_rate_mw()? as u64;
        if rate == 0 || remaining_mwh == 0 {
            return None;
        }
        let mins = (remaining_mwh.saturating_mul(60) + rate / 2) / rate;
        Some(mins.min(MAX_ETA_MINUTES as u64) as u16)
    }

    /// Estimated minutes until battery full while charging.
    pub fn time_to_full_min(&self, remaining_mwh: u64, full_mwh: u64) -> Option<u16> {
        if self.mode != ChargeState::Charging {
            return None;
        }
        if full_mwh <= remaining_mwh {
            return Some(0);
        }
        let rate = self.smoothed_rate_mw()? as u64;
        if rate == 0 {
            return None;
        }
        let deficit = full_mwh - remaining_mwh;
        let mins = (deficit.saturating_mul(60) + rate / 2) / rate;
        Some(mins.min(MAX_ETA_MINUTES as u64) as u16)
    }
}

/// Snapshot of battery and AC telemetry fed into [`PowerProfileEngine::update`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerSample {
    /// Whether AC adapter is connected (`None` if unknown).
    pub on_ac: Option<bool>,
    /// Battery charge percentage (`0..=100`, `None` if absent).
    pub battery_percent: Option<u8>,
    /// True if actively charging.
    pub charging: bool,
    /// True if actively discharging.
    pub discharging: bool,
    /// Instantaneous rate in mW (or mA), `0` or `RATE_UNKNOWN` if unavailable.
    pub rate_mw: u64,
    /// Remaining energy in mWh (or mAh).
    pub remaining_mwh: u64,
    /// Last-full (or design) capacity in mWh (or mAh).
    pub full_mwh: u64,
}

/// Output produced by [`PowerProfileEngine::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerDecision {
    /// Active effective power profile after AC/battery & low-battery rules.
    pub active_profile: PowerProfile,
    /// Hardware/UX policy for `active_profile`.
    pub policy: ProfilePolicy,
    /// True if `active_profile` changed on this update.
    pub profile_changed: bool,
    /// True if low-battery auto-drop (`<= 15%`) is currently forcing `Quiet`.
    pub low_battery_forced: bool,
    /// Smoothed rate in mW, if available.
    pub smoothed_rate_mw: Option<u32>,
    /// Smoothed minutes remaining (when discharging).
    pub minutes_remaining: Option<u16>,
    /// Smoothed minutes until full (when charging).
    pub time_to_full_min: Option<u16>,
}

/// Laptop power profile controller with automatic AC/battery switching,
/// low-battery auto-drop to `Quiet` at `<= 15%`, and EWMA battery ETA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerProfileEngine {
    ac_profile: PowerProfile,
    battery_profile: PowerProfile,
    active_profile: PowerProfile,
    on_ac: Option<bool>,
    low_battery_forced: bool,
    eta: EwmaRateEstimator,
}

impl PowerProfileEngine {
    /// Create a new engine defaulting to `Performance` on AC and `Balanced` on battery.
    pub const fn new() -> Self {
        Self {
            ac_profile: PowerProfile::Performance,
            battery_profile: PowerProfile::Balanced,
            active_profile: PowerProfile::Balanced,
            on_ac: None,
            low_battery_forced: false,
            eta: EwmaRateEstimator::new(),
        }
    }

    /// Preferred profile when running on AC power.
    pub const fn ac_profile(&self) -> PowerProfile {
        self.ac_profile
    }

    /// Preferred profile when running on battery power (above low-battery threshold).
    pub const fn battery_profile(&self) -> PowerProfile {
        self.battery_profile
    }

    /// Currently active effective profile.
    pub const fn active_profile(&self) -> PowerProfile {
        self.active_profile
    }

    /// Policy of the currently active profile.
    pub const fn active_policy(&self) -> ProfilePolicy {
        self.active_profile.policy()
    }

    /// True when low-battery protection (`<= 15%`) is forcing `Quiet`.
    pub const fn low_battery_forced(&self) -> bool {
        self.low_battery_forced
    }

    /// Read-only access to the underlying EWMA rate estimator.
    pub const fn estimator(&self) -> &EwmaRateEstimator {
        &self.eta
    }

    /// Set the preferred profile for AC power.
    pub fn set_ac_profile(&mut self, profile: PowerProfile) {
        self.ac_profile = profile;
        if self.on_ac == Some(true) {
            self.active_profile = profile;
        }
    }

    /// Set the preferred profile for battery power.
    pub fn set_battery_profile(&mut self, profile: PowerProfile) {
        self.battery_profile = profile;
        if self.on_ac == Some(false) && !self.low_battery_forced {
            self.active_profile = profile;
        }
    }

    /// User explicitly selects a profile for the current power source.
    pub fn set_user_profile(&mut self, profile: PowerProfile) {
        match self.on_ac {
            Some(true) => {
                self.ac_profile = profile;
                self.low_battery_forced = false;
                self.active_profile = profile;
            }
            _ => {
                self.battery_profile = profile;
                if !self.low_battery_forced {
                    self.active_profile = profile;
                }
            }
        }
    }

    /// Process a new sensor sample, updating AC/battery profile state,
    /// low-battery auto-drop, and EWMA battery ETA.
    pub fn update(&mut self, sample: PowerSample) -> PowerDecision {
        let prev_profile = self.active_profile;
        let charge_state = if sample.discharging {
            ChargeState::Discharging
        } else if sample.charging {
            ChargeState::Charging
        } else {
            ChargeState::Idle
        };

        // Detect AC plug/unplug transition and blank transient rate spikes.
        if let Some(ac_now) = sample.on_ac {
            if let Some(ac_prev) = self.on_ac {
                if ac_now != ac_prev {
                    self.eta.on_power_transition(charge_state);
                }
            }
            self.on_ac = Some(ac_now);
        }

        // Feed the EWMA rate estimator.
        let _ = self.eta.observe(charge_state, sample.rate_mw);

        // Determine effective profile:
        // 1. On AC -> use `ac_profile`, clear low-battery forced state.
        // 2. On battery (or AC unknown while discharging) with percent <= 15% -> auto-drop to `Quiet`.
        // 3. Otherwise -> use `battery_profile`.
        let on_battery = self.on_ac == Some(false) || (self.on_ac.is_none() && sample.discharging);
        if self.on_ac == Some(true) {
            self.low_battery_forced = false;
            self.active_profile = self.ac_profile;
        } else if on_battery && sample.battery_percent.is_some_and(|p| p <= LOW_BATTERY_THRESHOLD_PCT) {
            self.low_battery_forced = true;
            self.active_profile = PowerProfile::Quiet;
        } else {
            self.low_battery_forced = false;
            self.active_profile = self.battery_profile;
        }

        let minutes_remaining = self.eta.minutes_remaining(sample.remaining_mwh);
        let time_to_full_min = self.eta.time_to_full_min(sample.remaining_mwh, sample.full_mwh);

        PowerDecision {
            active_profile: self.active_profile,
            policy: self.active_profile.policy(),
            profile_changed: self.active_profile != prev_profile,
            low_battery_forced: self.low_battery_forced,
            smoothed_rate_mw: self.eta.smoothed_rate_mw(),
            minutes_remaining,
            time_to_full_min,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_policies_match_spec() {
        let perf = PowerProfile::Performance.policy();
        assert_eq!(perf.turbo, TurboMode::Full);
        assert_eq!(perf.pstate_cap_pct, 100);
        assert_eq!(perf.dim_timeout_secs, 600);
        assert!(!perf.aggressive_tickless);
        assert_eq!(perf.epp, 0x00);

        let bal = PowerProfile::Balanced.policy();
        assert_eq!(bal.turbo, TurboMode::Adaptive);
        assert_eq!(bal.dim_timeout_secs, 300);
        assert!(!bal.aggressive_tickless);
        assert_eq!(bal.epp, 0x80);

        let quiet = PowerProfile::Quiet.policy();
        assert_eq!(quiet.turbo, TurboMode::Capped);
        assert!(quiet.pstate_cap_pct < 100);
        assert_eq!(quiet.dim_timeout_secs, 120);
        assert!(quiet.aggressive_tickless);
        assert_eq!(quiet.epp, 0xC0);

        assert_eq!(PowerProfile::from_u8(0), Some(PowerProfile::Performance));
        assert_eq!(PowerProfile::from_u8(1), Some(PowerProfile::Balanced));
        assert_eq!(PowerProfile::from_u8(2), Some(PowerProfile::Quiet));
        assert_eq!(PowerProfile::from_u8(3), None);
    }

    #[test]
    fn automatic_ac_battery_switching() {
        let mut engine = PowerProfileEngine::new();
        // Plugged into AC -> Performance
        let d1 = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(80),
            charging: true,
            discharging: false,
            rate_mw: 30_000,
            remaining_mwh: 48_000,
            full_mwh: 60_000,
        });
        assert_eq!(d1.active_profile, PowerProfile::Performance);
        assert!(d1.profile_changed);
        assert!(!d1.low_battery_forced);

        // Unplug AC -> Balanced
        let d2 = engine.update(PowerSample {
            on_ac: Some(false),
            battery_percent: Some(80),
            charging: false,
            discharging: true,
            rate_mw: 15_000,
            remaining_mwh: 48_000,
            full_mwh: 60_000,
        });
        assert_eq!(d2.active_profile, PowerProfile::Balanced);
        assert!(d2.profile_changed);

        // Plug AC back in -> Performance
        let d3 = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(79),
            charging: true,
            discharging: false,
            rate_mw: 25_000,
            remaining_mwh: 47_400,
            full_mwh: 60_000,
        });
        assert_eq!(d3.active_profile, PowerProfile::Performance);
        assert!(d3.profile_changed);
    }

    #[test]
    fn low_battery_auto_drops_to_quiet_at_15_percent() {
        let mut engine = PowerProfileEngine::new();
        engine.set_battery_profile(PowerProfile::Performance);

        // 16% on battery -> stays at user's battery profile (Performance)
        let d16 = engine.update(PowerSample {
            on_ac: Some(false),
            battery_percent: Some(16),
            charging: false,
            discharging: true,
            rate_mw: 12_000,
            remaining_mwh: 9_600,
            full_mwh: 60_000,
        });
        assert_eq!(d16.active_profile, PowerProfile::Performance);
        assert!(!d16.low_battery_forced);

        // 15% on battery -> auto-drop to Quiet
        let d15 = engine.update(PowerSample {
            on_ac: Some(false),
            battery_percent: Some(15),
            charging: false,
            discharging: true,
            rate_mw: 12_000,
            remaining_mwh: 9_000,
            full_mwh: 60_000,
        });
        assert_eq!(d15.active_profile, PowerProfile::Quiet);
        assert!(d15.profile_changed);
        assert!(d15.low_battery_forced);
        assert_eq!(d15.policy.dim_timeout_secs, 120);
        assert!(d15.policy.aggressive_tickless);

        // Plugging in AC at 15% immediately restores AC profile and clears forced flag
        let d_ac = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(15),
            charging: true,
            discharging: false,
            rate_mw: 35_000,
            remaining_mwh: 9_000,
            full_mwh: 60_000,
        });
        assert_eq!(d_ac.active_profile, PowerProfile::Performance);
        assert!(d_ac.profile_changed);
        assert!(!d_ac.low_battery_forced);
    }

    #[test]
    fn ewma_alpha_one_eighth_smoothing_accuracy() {
        let mut est = EwmaRateEstimator::new();
        assert!(est.observe(ChargeState::Discharging, 10_000));
        assert_eq!(est.smoothed_rate_mw(), Some(10_000));

        // Second sample 18,000 mW -> 10,000 * 7/8 + 18,000 * 1/8 = 11,000 mW
        assert!(est.observe(ChargeState::Discharging, 18_000));
        assert_eq!(est.smoothed_rate_mw(), Some(11_000));

        // Third sample 11,000 mW -> stays 11,000 mW
        assert!(est.observe(ChargeState::Discharging, 11_000));
        assert_eq!(est.smoothed_rate_mw(), Some(11_000));

        // 44,000 mWh at 11,000 mW -> 240 minutes remaining (4h 00m)
        assert_eq!(est.minutes_remaining(44_000), Some(240));
        assert_eq!(est.time_to_full_min(44_000, 60_000), None);
    }

    #[test]
    fn ewma_rejects_single_spike_but_adapts_to_sustained_load() {
        let mut est = EwmaRateEstimator::new();
        for _ in 0..4 {
            assert!(est.observe(ChargeState::Discharging, 10_000));
        }
        assert_eq!(est.smoothed_rate_mw(), Some(10_000));

        // Single huge spike (45 W = 4.5x current 10 W) is rejected as outlier
        assert!(!est.observe(ChargeState::Discharging, 45_000));
        assert_eq!(est.smoothed_rate_mw(), Some(10_000));

        // Normal reading resets outlier streak
        assert!(est.observe(ChargeState::Discharging, 10_000));
        assert_eq!(est.smoothed_rate_mw(), Some(10_000));

        // Sustained jump to 40 W: first two rejected, third confirms sustained load
        assert!(!est.observe(ChargeState::Discharging, 40_000));
        assert!(!est.observe(ChargeState::Discharging, 40_000));
        assert!(est.observe(ChargeState::Discharging, 40_000));
        // 10_000 * 7/8 + 40_000 * 1/8 = 13_750 mW
        assert_eq!(est.smoothed_rate_mw(), Some(13_750));
    }

    #[test]
    fn ac_transition_blanks_transient_outliers_and_computes_time_to_full() {
        let mut engine = PowerProfileEngine::new();
        // Steady discharging at 12 W
        for _ in 0..3 {
            let d = engine.update(PowerSample {
                on_ac: Some(false),
                battery_percent: Some(50),
                charging: false,
                discharging: true,
                rate_mw: 12_000,
                remaining_mwh: 30_000,
                full_mwh: 60_000,
            });
            assert_eq!(d.minutes_remaining, Some(150));
            assert_eq!(d.time_to_full_min, None);
        }

        // Plug AC in: first 2 transient readings (e.g. 95 W surge, 1 W dip) must be ignored
        let t1 = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(50),
            charging: true,
            discharging: false,
            rate_mw: 95_000,
            remaining_mwh: 30_000,
            full_mwh: 60_000,
        });
        assert_eq!(t1.smoothed_rate_mw, None);
        assert_eq!(t1.time_to_full_min, None);

        let t2 = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(50),
            charging: true,
            discharging: false,
            rate_mw: 1_000,
            remaining_mwh: 30_000,
            full_mwh: 60_000,
        });
        assert_eq!(t2.smoothed_rate_mw, None);
        assert_eq!(t2.time_to_full_min, None);

        // Third reading after transition is clean 30 W charge -> 30 Wh deficit = 60 min to full
        let t3 = engine.update(PowerSample {
            on_ac: Some(true),
            battery_percent: Some(50),
            charging: true,
            discharging: false,
            rate_mw: 30_000,
            remaining_mwh: 30_000,
            full_mwh: 60_000,
        });
        assert_eq!(t3.smoothed_rate_mw, Some(30_000));
        assert_eq!(t3.time_to_full_min, Some(60));
        assert_eq!(t3.minutes_remaining, None);
    }

    #[test]
    fn invalid_and_edge_case_rates_handled_safely() {
        let mut est = EwmaRateEstimator::new();
        assert!(!est.observe(ChargeState::Discharging, 0));
        assert!(!est.observe(ChargeState::Discharging, RATE_UNKNOWN));
        assert!(!est.observe(ChargeState::Discharging, MAX_PLAUSIBLE_MW + 1));
        assert_eq!(est.smoothed_rate_mw(), None);

        // Very tiny discharge rate clamps ETA to MAX_ETA_MINUTES (48h)
        assert!(est.observe(ChargeState::Discharging, 10));
        assert_eq!(est.minutes_remaining(100_000), Some(MAX_ETA_MINUTES));

        // Full battery while charging returns 0 minutes to full
        let mut chg = EwmaRateEstimator::new();
        assert!(chg.observe(ChargeState::Charging, 20_000));
        assert_eq!(chg.time_to_full_min(60_000, 60_000), Some(0));
    }
}
