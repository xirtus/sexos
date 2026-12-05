// SPDX-License-Identifier: GPL-3.0-only
//! Smart battery charge-limit controller, thermal charging guard, and longevity advisor.
//!
//! Pure `no_std` integer arithmetic with hysteresis on both state-of-charge thresholds
//! and high-temperature charging pause.

/// Default high-temperature charging pause threshold: `45.0°C` in deci-Celsius.
pub const DEFAULT_THERMAL_PAUSE_DECI_C: i16 = 450;

/// Default temperature to resume charging after a thermal pause: `42.0°C` in deci-Celsius.
pub const DEFAULT_THERMAL_RESUME_DECI_C: i16 = 420;

/// Smart battery charging policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChargePolicy {
    /// Charge to 100% (start 95%, stop 100%).
    Full100,
    /// Daily-driver longevity limit (start 75%, stop 80%).
    #[default]
    Balanced80,
    /// Permanently docked workstation limit (start 55%, stop 60%).
    DeskDocked60,
    /// One-shot override to charge to 100% once, then automatically revert to the saved base policy.
    TravelBoostOnce,
}

impl ChargePolicy {
    /// Returns `(start_percent, stop_percent)` hysteresis thresholds for this policy.
    pub const fn thresholds(self) -> (u8, u8) {
        match self {
            ChargePolicy::Full100 | ChargePolicy::TravelBoostOnce => (95, 100),
            ChargePolicy::Balanced80 => (75, 80),
            ChargePolicy::DeskDocked60 => (55, 60),
        }
    }
}

/// Battery wear classification derived from state-of-health (%) and charge cycle count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WearTier {
    /// Cell capacity >= 85% and cycle count < 500.
    Healthy,
    /// Cell capacity 70..=84% or cycle count 500..=999.
    Aging,
    /// Cell capacity < 70% or cycle count >= 1000.
    ReplaceSoon,
}

/// Recommended charging control action for the EC / charger IC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChargeAction {
    /// AC adapter is disconnected; charging does not apply.
    NotOnAc,
    /// Safe to charge the battery toward the policy stop threshold.
    AllowCharge,
    /// Battery is at or within the hysteresis hold band; inhibit charging to reduce wear.
    HoldAtLimit,
    /// Battery temperature reached or exceeded the safe limit (`>= 45°C`); pause charging.
    PauseThermal { temp_deci_c: i16 },
}

/// Instantaneous battery telemetry fed into [`BatteryHealthManager::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryTelemetry {
    /// Current state of charge (`0..=100`).
    pub soc_percent: u8,
    /// Factory design capacity in mWh (or mAh, matching `full_charge_capacity_mwh`).
    pub design_capacity_mwh: u32,
    /// Current measured full-charge capacity in mWh (or mAh).
    pub full_charge_capacity_mwh: u32,
    /// Cumulative full charge/discharge cycles.
    pub cycle_count: u32,
    /// Battery pack temperature in tenths of a degree Celsius (e.g. `450` = `45.0°C`).
    pub temp_deci_c: i16,
    /// Whether external AC power is connected.
    pub on_ac: bool,
}

/// Complete longevity and charging control report from [`BatteryHealthManager::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryHealthReport {
    pub action: ChargeAction,
    pub active_policy: ChargePolicy,
    pub start_threshold: u8,
    pub stop_threshold: u8,
    /// Full-charge capacity as a rounded percentage of design capacity (`0..=100`).
    pub soh_percent: Option<u8>,
    pub wear_tier: WearTier,
    pub cycle_count: u32,
    pub thermal_paused: bool,
}

/// Computes battery state-of-health (SoH) percentage (`0..=100`) from
/// `full_charge_capacity_mwh` and `design_capacity_mwh`.
///
/// Returns `None` when `design_capacity_mwh == 0`.
pub fn state_of_health_percent(full_charge_mwh: u32, design_mwh: u32) -> Option<u8> {
    if design_mwh == 0 {
        return None;
    }
    let soh = ((full_charge_mwh as u64 * 100) + (design_mwh as u64 / 2)) / design_mwh as u64;
    Some(soh.min(100) as u8)
}

/// Classifies battery wear tier from optional state-of-health (%) and cycle count.
pub fn classify_wear_tier(soh_percent: Option<u8>, cycle_count: u32) -> WearTier {
    if cycle_count >= 1_000 || matches!(soh_percent, Some(soh) if soh < 70) {
        WearTier::ReplaceSoon
    } else if cycle_count >= 500 || matches!(soh_percent, Some(soh) if soh < 85) {
        WearTier::Aging
    } else {
        WearTier::Healthy
    }
}

/// Smart battery charge-limit & longevity manager.
#[derive(Clone, Copy, Debug)]
pub struct BatteryHealthManager {
    policy: ChargePolicy,
    base_policy: ChargePolicy,
    thermal_pause_deci_c: i16,
    thermal_resume_deci_c: i16,
    charging_active: bool,
    thermal_paused: bool,
}

impl BatteryHealthManager {
    /// Creates a new manager with the given [`ChargePolicy`] and default thermal guard (`45.0°C` / `42.0°C`).
    pub const fn new(policy: ChargePolicy) -> Self {
        let base = match policy {
            ChargePolicy::TravelBoostOnce => ChargePolicy::Balanced80,
            other => other,
        };
        Self {
            policy,
            base_policy: base,
            thermal_pause_deci_c: DEFAULT_THERMAL_PAUSE_DECI_C,
            thermal_resume_deci_c: DEFAULT_THERMAL_RESUME_DECI_C,
            charging_active: matches!(policy, ChargePolicy::TravelBoostOnce),
            thermal_paused: false,
        }
    }

    /// Creates a manager with custom thermal pause/resume thresholds in deci-Celsius.
    pub fn with_thermal_limits(
        policy: ChargePolicy,
        thermal_pause_deci_c: i16,
        thermal_resume_deci_c: i16,
    ) -> Self {
        let mut mgr = Self::new(policy);
        mgr.thermal_pause_deci_c = thermal_pause_deci_c;
        mgr.thermal_resume_deci_c = thermal_resume_deci_c.min(thermal_pause_deci_c);
        mgr
    }

    /// Returns the currently active [`ChargePolicy`].
    pub const fn policy(&self) -> ChargePolicy {
        self.policy
    }

    /// Returns the base policy that [`ChargePolicy::TravelBoostOnce`] will revert to.
    pub const fn base_policy(&self) -> ChargePolicy {
        self.base_policy
    }

    /// Sets a new charging policy.
    ///
    /// Selecting [`ChargePolicy::TravelBoostOnce`] preserves the previous non-boost
    /// policy as `base_policy` and immediately enables charging up to 100%.
    pub fn set_policy(&mut self, policy: ChargePolicy) {
        if policy == ChargePolicy::TravelBoostOnce {
            if self.policy != ChargePolicy::TravelBoostOnce {
                self.base_policy = self.policy;
            }
            self.policy = ChargePolicy::TravelBoostOnce;
            self.charging_active = true;
        } else {
            self.policy = policy;
            self.base_policy = policy;
            self.charging_active = false;
        }
    }

    /// Evaluates current telemetry and returns the charging decision and longevity health report.
    pub fn evaluate(&mut self, telemetry: &BatteryTelemetry) -> BatteryHealthReport {
        let soc = telemetry.soc_percent.min(100);
        let soh_percent = state_of_health_percent(
            telemetry.full_charge_capacity_mwh,
            telemetry.design_capacity_mwh,
        );
        let wear_tier = classify_wear_tier(soh_percent, telemetry.cycle_count);

        // Update thermal guard hysteresis state regardless of policy.
        if telemetry.temp_deci_c >= self.thermal_pause_deci_c {
            self.thermal_paused = true;
        } else if self.thermal_paused && telemetry.temp_deci_c <= self.thermal_resume_deci_c {
            self.thermal_paused = false;
        }

        let (start, stop) = self.policy.thresholds();

        let action = if !telemetry.on_ac {
            self.charging_active = false;
            ChargeAction::NotOnAc
        } else if self.thermal_paused {
            ChargeAction::PauseThermal {
                temp_deci_c: telemetry.temp_deci_c,
            }
        } else if soc >= stop {
            self.charging_active = false;
            if self.policy == ChargePolicy::TravelBoostOnce {
                self.policy = self.base_policy;
            }
            ChargeAction::HoldAtLimit
        } else if self.charging_active {
            ChargeAction::AllowCharge
        } else if soc <= start {
            self.charging_active = true;
            ChargeAction::AllowCharge
        } else {
            ChargeAction::HoldAtLimit
        };

        let (active_start, active_stop) = self.policy.thresholds();

        BatteryHealthReport {
            action,
            active_policy: self.policy,
            start_threshold: active_start,
            stop_threshold: active_stop,
            soh_percent,
            wear_tier,
            cycle_count: telemetry.cycle_count,
            thermal_paused: self.thermal_paused,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_telemetry(soc: u8, temp_deci_c: i16, on_ac: bool) -> BatteryTelemetry {
        BatteryTelemetry {
            soc_percent: soc,
            design_capacity_mwh: 80_000,
            full_charge_capacity_mwh: 74_400, // 93% SoH
            cycle_count: 180,
            temp_deci_c,
            on_ac,
        }
    }

    #[test]
    fn balanced80_enforces_cutoff_and_hysteresis() {
        let mut mgr = BatteryHealthManager::new(ChargePolicy::Balanced80);

        // Below start threshold (70% <= 75%) -> starts charging.
        let r = mgr.evaluate(&sample_telemetry(70, 320, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);
        assert_eq!((r.start_threshold, r.stop_threshold), (75, 80));

        // Continues charging through hysteresis band while active (78% < 80%).
        let r = mgr.evaluate(&sample_telemetry(78, 330, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);

        // Hits 80% stop threshold -> cuts off charging.
        let r = mgr.evaluate(&sample_telemetry(80, 330, true));
        assert_eq!(r.action, ChargeAction::HoldAtLimit);

        // Slight self-discharge to 77% (> 75% start) stays in HoldAtLimit (anti-thrash hysteresis).
        let r = mgr.evaluate(&sample_telemetry(77, 320, true));
        assert_eq!(r.action, ChargeAction::HoldAtLimit);

        // Drops to 75% (<= start) -> resumes charging.
        let r = mgr.evaluate(&sample_telemetry(75, 320, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);
    }

    #[test]
    fn desk_docked60_and_travel_boost_once_revert_after_full() {
        let mut mgr = BatteryHealthManager::new(ChargePolicy::DeskDocked60);

        // At 62% under DeskDocked60 (55..60), holds at limit.
        let r = mgr.evaluate(&sample_telemetry(62, 300, true));
        assert_eq!(r.action, ChargeAction::HoldAtLimit);

        // User activates TravelBoostOnce -> charges all the way to 100%.
        mgr.set_policy(ChargePolicy::TravelBoostOnce);
        assert_eq!(mgr.base_policy(), ChargePolicy::DeskDocked60);
        let r = mgr.evaluate(&sample_telemetry(85, 340, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);
        assert_eq!(r.active_policy, ChargePolicy::TravelBoostOnce);

        // Reaches 100% -> stops charging and automatically reverts to DeskDocked60.
        let r = mgr.evaluate(&sample_telemetry(100, 340, true));
        assert_eq!(r.action, ChargeAction::HoldAtLimit);
        assert_eq!(r.active_policy, ChargePolicy::DeskDocked60);
        assert_eq!((r.start_threshold, r.stop_threshold), (55, 60));
    }

    #[test]
    fn thermal_charge_pause_triggers_at_45c_and_resumes_with_hysteresis() {
        let mut mgr = BatteryHealthManager::new(ChargePolicy::Full100);

        // Normal temp (44.9°C) allows charging at 50%.
        let r = mgr.evaluate(&sample_telemetry(50, 449, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);
        assert!(!r.thermal_paused);

        // Hits 45.0°C -> immediately pauses charging.
        let r = mgr.evaluate(&sample_telemetry(50, 450, true));
        assert_eq!(r.action, ChargeAction::PauseThermal { temp_deci_c: 450 });
        assert!(r.thermal_paused);

        // Cools slightly to 43.5°C (> 42.0°C resume threshold) -> remains paused.
        let r = mgr.evaluate(&sample_telemetry(50, 435, true));
        assert_eq!(r.action, ChargeAction::PauseThermal { temp_deci_c: 435 });
        assert!(r.thermal_paused);

        // Cools to 42.0°C -> resumes charging.
        let r = mgr.evaluate(&sample_telemetry(50, 420, true));
        assert_eq!(r.action, ChargeAction::AllowCharge);
        assert!(!r.thermal_paused);
    }

    #[test]
    fn soh_and_cycle_count_wear_tiers_and_not_on_ac() {
        let mut mgr = BatteryHealthManager::new(ChargePolicy::Balanced80);

        // Healthy pack: 93% SoH, 180 cycles, unplugged.
        let r = mgr.evaluate(&sample_telemetry(60, 300, false));
        assert_eq!(r.action, ChargeAction::NotOnAc);
        assert_eq!(r.soh_percent, Some(93));
        assert_eq!(r.wear_tier, WearTier::Healthy);

        // Aging by SoH (80% SoH, 200 cycles).
        let aging = BatteryTelemetry {
            soc_percent: 50,
            design_capacity_mwh: 80_000,
            full_charge_capacity_mwh: 64_000,
            cycle_count: 200,
            temp_deci_c: 300,
            on_ac: true,
        };
        let r = mgr.evaluate(&aging);
        assert_eq!(r.soh_percent, Some(80));
        assert_eq!(r.wear_tier, WearTier::Aging);

        // Aging by cycle count (92% SoH, 550 cycles).
        assert_eq!(classify_wear_tier(Some(92), 550), WearTier::Aging);

        // ReplaceSoon by SoH (<70%) or cycles (>=1000).
        assert_eq!(classify_wear_tier(Some(68), 300), WearTier::ReplaceSoon);
        assert_eq!(classify_wear_tier(Some(88), 1_050), WearTier::ReplaceSoon);

        // Unknown design capacity (0) returns None safely.
        assert_eq!(state_of_health_percent(50_000, 0), None);
    }
}
