// SPDX-License-Identifier: GPL-3.0-only
//! Unified SexACPI Power & Thermal Governor.
//!
//! Zero-heap, `#![no_std]`-compatible, and host-testable
//! (`rustc --edition=2021 --test servers/sexacpi/src/power_governor.rs`).
//!
//! Coordinates four subsystems into a single deterministic control loop:
//! 1. [`FanController`] (`Silent` / `Balanced` / `Performance` curves with
//!    hysteresis, slew-rate limiting, and 100% PWM critical override).
//! 2. [`PowerStateMachine`] (`S0ix` / `S3` / `S4` topological device quiesce
//!    and strict reverse-order resume with wake masks and resume watchdog).
//! 3. [`EwmaRateEstimator`] (Q8 fixed-point `alpha = 1/8` battery drain/charge
//!    smoother with AC transition blanking and spike rejection).
//! 4. Thermal-budget [`PowerProfile`]s (`BatterySaver` / `Balanced` /
//!    `Performance`) governing fan preset, CPU turbo/P-state cap %, thermal
//!    power budget, display dim timeout, and idle-sleep timeout.
//!
//! Emits [`GovernorSnapshot`] for Silk-Shell `QuickSettingsCenter` & Monitor.

#[cfg(not(test))]
use crate::{fan_curve, power_profile, sleep_state};

#[cfg(test)]
#[path = "fan_curve.rs"]
#[allow(dead_code)]
mod fan_curve;
#[cfg(test)]
#[path = "power_profile.rs"]
#[allow(dead_code)]
mod power_profile;
#[cfg(test)]
#[path = "sleep_state.rs"]
#[allow(dead_code)]
mod sleep_state;

pub use fan_curve::{FanController, FanControllerConfig, FanPreset, FanUpdate, MC_PER_C};
pub use power_profile::{
    ChargeState, EwmaRateEstimator, LOW_BATTERY_THRESHOLD_PCT, TurboMode,
};
pub use sleep_state::{
    PowerState, PowerStateMachine, ResumeReport, SleepDevice, SleepError, SleepTarget,
    SleepTelemetry, WakeSource, WatchdogStatus,
};

/// Default critical thermal override threshold (`95.0°C` in millidegrees).
pub const DEFAULT_CRITICAL_TEMP_MC: i32 = 95 * MC_PER_C;

/// Default CPU P-state cap percentage during a critical thermal emergency.
pub const DEFAULT_THERMAL_THROTTLE_CAP_PCT: u8 = 50;

/// Default critical battery percentage at or below which discharging triggers
/// an automatic clean `S4` hibernate quiesce sequence.
pub const DEFAULT_CRITICAL_BATTERY_PCT: u8 = 3;

/// Default low-battery percentage at or below which discharging auto-drops
/// the effective profile to [`PowerProfile::BatterySaver`].
pub const DEFAULT_LOW_BATTERY_SAVER_PCT: u8 = LOW_BATTERY_THRESHOLD_PCT;

/// Unified thermal-budget power profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PowerProfile {
    /// Maximum battery life & whisper-quiet acoustics (`FanPreset::Silent`).
    BatterySaver = 0,
    /// Everyday acoustic/performance balance (`FanPreset::Balanced`).
    Balanced = 1,
    /// Sustained high performance & aggressive cooling (`FanPreset::Performance`).
    Performance = 2,
}

/// Hardware & UX policy budget bound to a [`PowerProfile`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermalPowerBudget {
    /// Fan curve preset paired with this profile.
    pub fan_preset: FanPreset,
    /// CPU turbo boost mode.
    pub turbo: TurboMode,
    /// Whether CPU turbo boost is enabled.
    pub turbo_enabled: bool,
    /// Maximum CPU turbo / P-state cap percentage (`1..=100`).
    pub cpu_pstate_cap_pct: u8,
    /// Sustained package thermal power budget in milliwatts.
    pub thermal_budget_mw: u32,
    /// Display dim timeout in seconds.
    pub dim_timeout_secs: u16,
    /// Idle-sleep timeout in seconds before entering `S0ix`.
    pub idle_sleep_timeout_secs: u16,
    /// Intel HWP / AMD CPPC energy-performance preference (`0x00`..=`0xFF`).
    pub epp: u8,
    /// Whether aggressive tickless idle scheduling is requested.
    pub aggressive_tickless: bool,
}

impl PowerProfile {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::BatterySaver),
            1 => Some(Self::Balanced),
            2 => Some(Self::Performance),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::BatterySaver => "battery_saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    /// Maps this governor profile to its paired [`FanPreset`].
    pub const fn fan_preset(self) -> FanPreset {
        match self {
            Self::BatterySaver => FanPreset::Silent,
            Self::Balanced => FanPreset::Balanced,
            Self::Performance => FanPreset::Performance,
        }
    }

    /// Returns the thermal-budget & CPU/idle policy for this profile.
    pub const fn budget(self) -> ThermalPowerBudget {
        match self {
            Self::BatterySaver => ThermalPowerBudget {
                fan_preset: FanPreset::Silent,
                turbo: TurboMode::Capped,
                turbo_enabled: false,
                cpu_pstate_cap_pct: 65,
                thermal_budget_mw: 15_000,
                dim_timeout_secs: 120,
                idle_sleep_timeout_secs: 300,
                epp: 0xC0,
                aggressive_tickless: true,
            },
            Self::Balanced => ThermalPowerBudget {
                fan_preset: FanPreset::Balanced,
                turbo: TurboMode::Adaptive,
                turbo_enabled: true,
                cpu_pstate_cap_pct: 90,
                thermal_budget_mw: 28_000,
                dim_timeout_secs: 300,
                idle_sleep_timeout_secs: 600,
                epp: 0x80,
                aggressive_tickless: false,
            },
            Self::Performance => ThermalPowerBudget {
                fan_preset: FanPreset::Performance,
                turbo: TurboMode::Full,
                turbo_enabled: true,
                cpu_pstate_cap_pct: 100,
                thermal_budget_mw: 45_000,
                dim_timeout_secs: 600,
                idle_sleep_timeout_secs: 1_800,
                epp: 0x00,
                aggressive_tickless: false,
            },
        }
    }

    /// Converts from the legacy `power_profile::PowerProfile` enum.
    pub const fn from_laptop_profile(p: power_profile::PowerProfile) -> Self {
        match p {
            power_profile::PowerProfile::Quiet => Self::BatterySaver,
            power_profile::PowerProfile::Balanced => Self::Balanced,
            power_profile::PowerProfile::Performance => Self::Performance,
        }
    }

    /// Converts to the legacy `power_profile::PowerProfile` enum.
    pub const fn to_laptop_profile(self) -> power_profile::PowerProfile {
        match self {
            Self::BatterySaver => power_profile::PowerProfile::Quiet,
            Self::Balanced => power_profile::PowerProfile::Balanced,
            Self::Performance => power_profile::PowerProfile::Performance,
        }
    }
}

/// Configuration for [`AcpiPowerGovernor`] thresholds and sleep policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GovernorConfig {
    /// Critical thermal override threshold in millidegrees Celsius (default `95_000` = 95°C).
    pub critical_temp_mc: i32,
    /// Optional explicit hysteresis override (millidegrees). When `None`, uses
    /// the active [`FanPreset`]'s built-in cooling hysteresis band.
    pub critical_hysteresis_mc: Option<i32>,
    /// CPU P-state cap percentage enforced while critical thermal override is active.
    pub thermal_throttle_cap_pct: u8,
    /// Discharging battery percentage at or below which `BatterySaver` is forced.
    pub low_battery_saver_pct: u8,
    /// Discharging battery percentage at or below which automatic `S4` hibernate triggers.
    pub critical_battery_hibernate_pct: u8,
    /// Target sleep state entered when the laptop lid closes (`S0ix` or `S3`).
    pub lid_close_target: SleepTarget,
    /// Target sleep state entered on idle-sleep timeout (`S0ix` or `S3`).
    pub idle_sleep_target: SleepTarget,
    /// Whether automatic idle-sleep is enabled when `idle_secs >= idle_sleep_timeout_secs`.
    pub auto_idle_sleep: bool,
}

impl GovernorConfig {
    pub const fn default_config() -> Self {
        Self {
            critical_temp_mc: DEFAULT_CRITICAL_TEMP_MC,
            critical_hysteresis_mc: None,
            thermal_throttle_cap_pct: DEFAULT_THERMAL_THROTTLE_CAP_PCT,
            low_battery_saver_pct: DEFAULT_LOW_BATTERY_SAVER_PCT,
            critical_battery_hibernate_pct: DEFAULT_CRITICAL_BATTERY_PCT,
            lid_close_target: SleepTarget::S3,
            idle_sleep_target: SleepTarget::S0ix,
            auto_idle_sleep: true,
        }
    }
}

impl Default for GovernorConfig {
    fn default() -> Self {
        Self::default_config()
    }
}

/// Telemetry sample fed into [`AcpiPowerGovernor::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GovernorInput {
    /// Monotonic timestamp in milliseconds.
    pub now_ms: u64,
    /// Elapsed milliseconds since the previous tick (for fan slew-rate limiting).
    pub dt_ms: u32,
    /// Hottest thermal zone temperature in millidegrees Celsius (e.g., `62_000` = 62.0°C).
    pub temp_mc: i32,
    /// Whether AC adapter is connected (`None` if unknown).
    pub on_ac: Option<bool>,
    /// Whether laptop lid is open (`Some(true)` = open, `Some(false)` = closed, `None` = absent).
    pub lid_open: Option<bool>,
    /// Battery charge percentage (`0..=100`, `None` if no battery).
    pub battery_percent: Option<u8>,
    /// Whether battery is actively charging.
    pub charging: bool,
    /// Whether battery is actively discharging.
    pub discharging: bool,
    /// Instantaneous battery rate in mW (or mA).
    pub rate_mw: u64,
    /// Remaining battery energy in mWh (or mAh).
    pub remaining_mwh: u64,
    /// Last-full battery capacity in mWh (or mAh).
    pub full_mwh: u64,
    /// Continuous user-idle duration in seconds.
    pub idle_secs: u16,
}

impl Default for GovernorInput {
    fn default() -> Self {
        Self {
            now_ms: 0,
            dt_ms: 1_000,
            temp_mc: 45 * MC_PER_C,
            on_ac: Some(true),
            lid_open: Some(true),
            battery_percent: Some(100),
            charging: false,
            discharging: false,
            rate_mw: 0,
            remaining_mwh: 60_000,
            full_mwh: 60_000,
            idle_secs: 0,
        }
    }
}

/// Reason a sleep transition was initiated by the governor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepReason {
    /// Discharging battery reached `<= critical_battery_hibernate_pct` (`<= 3%`).
    CriticalBattery,
    /// Laptop lid transitioned from open to closed.
    LidClosed,
    /// User idle duration reached the active profile's `idle_sleep_timeout_secs`.
    IdleTimeout,
    /// Explicit caller/user sleep request.
    UserRequested,
}

/// High-level action taken during a governor tick or event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GovernorAction {
    /// Normal steady-state update in `Working` (or remained in current sleep state).
    None,
    /// Entered a sleep state cleanly after topological device quiesce.
    EnteredSleep {
        target: SleepTarget,
        reason: SleepReason,
        quiesced_devices: usize,
    },
    /// Sleep quiesce aborted due to a device failure; already-quiesced devices rolled back.
    SleepAborted {
        target: SleepTarget,
        reason: SleepReason,
        failed_device_id: u16,
        rolled_back: usize,
        /// Devices that refused to resume; the sleep machine stays in `Aborting`
        /// until `retry_rollback` brings them back.
        rollback_failed: usize,
    },
    /// Resumed cleanly to `Working` from a sleep state.
    Resumed(ResumeReport),
}

/// Immutable telemetry snapshot emitted for Silk-Shell `QuickSettingsCenter` & Monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GovernorSnapshot {
    /// User-requested power profile.
    pub requested_profile: PowerProfile,
    /// Effective power profile (may be `BatterySaver` if low-battery auto-drop is active).
    pub active_profile: PowerProfile,
    /// Active fan curve preset.
    pub fan_preset: FanPreset,
    /// Applied fan PWM duty cycle (`0..=100`%).
    pub fan_duty_pct: u8,
    /// Target fan PWM duty cycle (`0..=100`%) before slew-rate clamping.
    pub fan_target_duty_pct: u8,
    /// Latest raw sensor temperature in millidegrees Celsius.
    pub temp_mc: i32,
    /// Effective hysteresis-filtered temperature in millidegrees Celsius.
    pub effective_temp_mc: i32,
    /// `true` while critical thermal override (`>= 95°C` until cooled below hysteresis) is active.
    pub thermal_critical_override: bool,
    /// Effective CPU turbo boost enabled flag (`false` during `BatterySaver` or thermal override).
    pub cpu_turbo_enabled: bool,
    /// Effective CPU turbo / P-state cap percentage (`1..=100`).
    pub cpu_pstate_cap_pct: u8,
    /// Effective sustained package thermal power budget in mW.
    pub thermal_budget_mw: u32,
    /// Effective display dim timeout in seconds.
    pub dim_timeout_secs: u16,
    /// Effective idle-sleep timeout in seconds.
    pub idle_sleep_timeout_secs: u16,
    /// Effective energy-performance preference (`0x00`..=`0xFF`).
    pub epp: u8,
    /// AC adapter status.
    pub on_ac: Option<bool>,
    /// Lid switch status (`Some(true)` = open, `Some(false)` = closed).
    pub lid_open: Option<bool>,
    /// Battery charge percentage (`0..=100`).
    pub battery_percent: Option<u8>,
    /// Battery charge/discharge direction.
    pub charge_state: ChargeState,
    /// EWMA-smoothed power rate in mW (if converged).
    pub smoothed_rate_mw: Option<u32>,
    /// EWMA-smoothed minutes remaining (when discharging).
    pub minutes_remaining: Option<u16>,
    /// EWMA-smoothed minutes until full (when charging).
    pub time_to_full_min: Option<u16>,
    /// `true` when low-battery saver (`<= 15%` discharging) is forcing `BatterySaver`.
    pub low_battery_saver_active: bool,
    /// `true` when critical battery (`<= 3%` discharging) is active.
    pub critical_battery_active: bool,
    /// Current ACPI sleep state machine state.
    pub power_state: PowerState,
    /// Cumulative sleep/resume/abort/watchdog telemetry counters.
    pub sleep_telemetry: SleepTelemetry,
    /// Timestamp (ms) of this snapshot.
    pub timestamp_ms: u64,
}

/// Output returned by [`AcpiPowerGovernor::update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GovernorTick {
    /// Action taken during this tick (e.g., sleep entry, abort, resume, or none).
    pub action: GovernorAction,
    /// Latest fan controller output.
    pub fan_update: FanUpdate,
    /// Fresh snapshot ready for Silk-Shell `QuickSettingsCenter` & Monitor.
    pub snapshot: GovernorSnapshot,
}

/// Unified SexACPI power, thermal, battery-ETA, and sleep-state governor.
pub struct AcpiPowerGovernor {
    config: GovernorConfig,
    requested_profile: PowerProfile,
    active_profile: PowerProfile,
    fan: FanController,
    sleep: PowerStateMachine,
    eta: EwmaRateEstimator,
    on_ac: Option<bool>,
    lid_open: Option<bool>,
    battery_percent: Option<u8>,
    low_battery_saver_active: bool,
    critical_battery_active: bool,
    last_temp_mc: i32,
    last_fan_update: FanUpdate,
    last_minutes_remaining: Option<u16>,
    last_time_to_full_min: Option<u16>,
    last_timestamp_ms: u64,
}

impl AcpiPowerGovernor {
    /// Creates a new governor initialized to [`PowerProfile::Balanced`] with
    /// default thermal and battery safety thresholds.
    pub fn new() -> Self {
        Self::with_config(PowerProfile::Balanced, GovernorConfig::default_config())
    }

    /// Creates a new governor with an explicit initial [`PowerProfile`] and [`GovernorConfig`].
    pub fn with_config(initial_profile: PowerProfile, config: GovernorConfig) -> Self {
        let preset = initial_profile.fan_preset();
        let fan_cfg = build_fan_config(preset, config);
        let fan = FanController::new(preset.curve(), fan_cfg);

        Self {
            config,
            requested_profile: initial_profile,
            active_profile: initial_profile,
            fan,
            sleep: PowerStateMachine::new(),
            eta: EwmaRateEstimator::new(),
            on_ac: None,
            lid_open: None,
            battery_percent: None,
            low_battery_saver_active: false,
            critical_battery_active: false,
            last_temp_mc: 45 * MC_PER_C,
            last_fan_update: FanUpdate {
                duty_pct: 0,
                target_duty_pct: 0,
                effective_temp_mc: 45 * MC_PER_C,
                critical_override: false,
                slew_clamped: false,
            },
            last_minutes_remaining: None,
            last_time_to_full_min: None,
            last_timestamp_ms: 0,
        }
    }

    pub const fn config(&self) -> GovernorConfig {
        self.config
    }

    /// Updates governor configuration and synchronizes fan thermal thresholds.
    pub fn set_config(&mut self, config: GovernorConfig) {
        self.config = config;
        let fan_cfg = build_fan_config(self.active_profile.fan_preset(), self.config);
        self.fan.set_config(fan_cfg);
    }

    pub const fn requested_profile(&self) -> PowerProfile {
        self.requested_profile
    }

    pub const fn active_profile(&self) -> PowerProfile {
        self.active_profile
    }

    pub const fn power_state(&self) -> PowerState {
        self.sleep.state()
    }

    pub const fn fan(&self) -> &FanController {
        &self.fan
    }

    pub const fn sleep_machine(&self) -> &PowerStateMachine {
        &self.sleep
    }

    pub fn sleep_machine_mut(&mut self) -> &mut PowerStateMachine {
        &mut self.sleep
    }

    pub const fn estimator(&self) -> &EwmaRateEstimator {
        &self.eta
    }

    /// Registers a device in the topological sleep quiesce/resume registry.
    pub fn register_sleep_device(&mut self, device: SleepDevice) -> Result<(), SleepError> {
        self.sleep.register_device(device)
    }

    /// Switches the user-requested [`PowerProfile`], immediately coordinating
    /// the fan curve preset, CPU turbo/P-state cap %, and idle-sleep timeout.
    ///
    /// If low-battery saver (`<= 15%` discharging) is currently active, the
    /// user's requested profile is remembered for when AC returns while
    /// keeping `BatterySaver` active.
    pub fn set_profile(&mut self, profile: PowerProfile) {
        self.requested_profile = profile;
        if !self.low_battery_saver_active {
            self.apply_effective_profile(profile);
        }
    }

    /// Explicitly requests entry into `target` (`S0ix`, `S3`, or `S4`),
    /// quiescing registered devices in topological order.
    pub fn request_sleep<Q, R>(
        &mut self,
        target: SleepTarget,
        now_ms: u64,
        on_quiesce: Q,
        on_resume: R,
    ) -> GovernorAction
    where
        Q: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        self.last_timestamp_ms = now_ms;
        self.initiate_sleep(target, SleepReason::UserRequested, now_ms, on_quiesce, on_resume)
    }

    /// Handles a hardware wake event and completes reverse-order device resume.
    pub fn wake_and_resume<R>(
        &mut self,
        source: WakeSource,
        now_ms: u64,
        on_resume: R,
    ) -> Result<ResumeReport, SleepError>
    where
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        self.last_timestamp_ms = now_ms;
        self.sleep.trigger_wake(source, now_ms)?;
        let report = self.sleep.complete_resume(now_ms, on_resume)?;
        if source == WakeSource::LidOpen {
            self.lid_open = Some(true);
        }
        Ok(report)
    }

    /// Checks the sleep resume watchdog at `now_ms`.
    pub fn check_resume_watchdog<F>(&mut self, now_ms: u64, on_recover: F) -> WatchdogStatus
    where
        F: FnMut(SleepDevice, SleepTarget),
    {
        self.last_timestamp_ms = now_ms;
        self.sleep.check_resume_watchdog(now_ms, on_recover)
    }

    /// Processes a new sensor/telemetry tick, coordinating:
    /// - EWMA battery drain/charge ETA estimation & AC transition blanking,
    /// - Low-battery auto-drop to `BatterySaver` (`<= 15%` discharging),
    /// - Fan curve evaluation & critical thermal override (`>= 95°C` -> 100% PWM
    ///   + CPU turbo/P-state throttle until cooled below hysteresis band),
    /// - Critical low-battery (`<= 3%` discharging) automatic clean `S4` hibernate,
    /// - Lid-close `S0ix`/`S3` suspend and lid-open wake+resume,
    /// - Profile-governed idle-sleep timeout.
    pub fn update<Q, R>(
        &mut self,
        input: GovernorInput,
        on_quiesce: Q,
        mut on_resume: R,
    ) -> GovernorTick
    where
        Q: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        self.last_timestamp_ms = input.now_ms;
        self.last_temp_mc = input.temp_mc;
        self.battery_percent = input.battery_percent;

        // 1. Update EWMA battery estimator with AC plug/unplug transition blanking.
        let charge_state = if input.discharging {
            ChargeState::Discharging
        } else if input.charging {
            ChargeState::Charging
        } else {
            ChargeState::Idle
        };

        if let Some(ac_now) = input.on_ac {
            if let Some(ac_prev) = self.on_ac {
                if ac_now != ac_prev {
                    self.eta.on_power_transition(charge_state);
                }
            }
            self.on_ac = Some(ac_now);
        }

        let _ = self.eta.observe(charge_state, input.rate_mw);
        self.last_minutes_remaining = self.eta.minutes_remaining(input.remaining_mwh);
        self.last_time_to_full_min = self
            .eta
            .time_to_full_min(input.remaining_mwh, input.full_mwh);

        // 2. Evaluate low-battery saver (<= 15% discharging) and critical battery (<= 3% discharging).
        let on_battery_discharging =
            input.discharging && self.on_ac != Some(true);

        if self.on_ac == Some(true) || !input.discharging {
            self.low_battery_saver_active = false;
            self.critical_battery_active = false;
            if self.active_profile != self.requested_profile {
                self.apply_effective_profile(self.requested_profile);
            }
        } else if on_battery_discharging {
            let pct = input.battery_percent;
            self.critical_battery_active =
                pct.is_some_and(|p| p <= self.config.critical_battery_hibernate_pct);

            if pct.is_some_and(|p| p <= self.config.low_battery_saver_pct) {
                self.low_battery_saver_active = true;
                if self.active_profile != PowerProfile::BatterySaver {
                    self.apply_effective_profile(PowerProfile::BatterySaver);
                }
            } else {
                self.low_battery_saver_active = false;
                if self.active_profile != self.requested_profile {
                    self.apply_effective_profile(self.requested_profile);
                }
            }
        }

        // 3. Advance fan controller (piecewise curve + hysteresis + slew + >=95°C critical override).
        let fan_update = self.fan.update(input.temp_mc, input.dt_ms);
        self.last_fan_update = fan_update;

        // 4. Track lid transitions and coordinate sleep/resume state machine.
        let prev_lid_open = self.lid_open;
        if input.lid_open.is_some() {
            self.lid_open = input.lid_open;
        }

        let lid_just_closed = prev_lid_open != Some(false) && input.lid_open == Some(false);
        let lid_just_opened = prev_lid_open == Some(false) && input.lid_open == Some(true);

        let mut action = GovernorAction::None;

        match self.sleep.state() {
            PowerState::Working => {
                // Priority 1: Critical battery (<= 3% discharging) -> automatic clean S4 hibernate.
                if self.critical_battery_active {
                    action = self.initiate_sleep(
                        SleepTarget::S4,
                        SleepReason::CriticalBattery,
                        input.now_ms,
                        on_quiesce,
                        on_resume,
                    );
                }
                // Priority 2: Lid closed -> S0ix / S3 suspend.
                else if lid_just_closed {
                    action = self.initiate_sleep(
                        self.config.lid_close_target,
                        SleepReason::LidClosed,
                        input.now_ms,
                        on_quiesce,
                        on_resume,
                    );
                }
                // Priority 3: Profile idle-sleep timeout -> S0ix / S3 suspend.
                else if self.config.auto_idle_sleep
                    && input.idle_secs >= self.active_profile.budget().idle_sleep_timeout_secs
                {
                    action = self.initiate_sleep(
                        self.config.idle_sleep_target,
                        SleepReason::IdleTimeout,
                        input.now_ms,
                        on_quiesce,
                        on_resume,
                    );
                }
            }
            PowerState::Sleeping(_) => {
                if lid_just_opened {
                    if self.sleep.trigger_wake(WakeSource::LidOpen, input.now_ms).is_ok() {
                        if let Ok(report) = self.sleep.complete_resume(input.now_ms, &mut on_resume)
                        {
                            action = GovernorAction::Resumed(report);
                        }
                    }
                }
            }
            _ => {}
        }

        let snapshot = self.snapshot();
        GovernorTick {
            action,
            fan_update,
            snapshot,
        }
    }

    /// Emits a [`GovernorSnapshot`] for Silk-Shell `QuickSettingsCenter` & Monitor.
    pub fn snapshot(&self) -> GovernorSnapshot {
        let budget = self.active_profile.budget();
        let thermal_critical = self.fan.is_critical_override();

        let (cpu_turbo_enabled, cpu_pstate_cap_pct, thermal_budget_mw) = if thermal_critical {
            let throttled_cap = budget
                .cpu_pstate_cap_pct
                .min(self.config.thermal_throttle_cap_pct);
            let throttled_mw = budget.thermal_budget_mw / 2;
            (false, throttled_cap, throttled_mw)
        } else {
            (
                budget.turbo_enabled,
                budget.cpu_pstate_cap_pct,
                budget.thermal_budget_mw,
            )
        };

        GovernorSnapshot {
            requested_profile: self.requested_profile,
            active_profile: self.active_profile,
            fan_preset: budget.fan_preset,
            fan_duty_pct: self.last_fan_update.duty_pct,
            fan_target_duty_pct: self.last_fan_update.target_duty_pct,
            temp_mc: self.last_temp_mc,
            effective_temp_mc: self.last_fan_update.effective_temp_mc,
            thermal_critical_override: thermal_critical,
            cpu_turbo_enabled,
            cpu_pstate_cap_pct,
            thermal_budget_mw,
            dim_timeout_secs: budget.dim_timeout_secs,
            idle_sleep_timeout_secs: budget.idle_sleep_timeout_secs,
            epp: budget.epp,
            on_ac: self.on_ac,
            lid_open: self.lid_open,
            battery_percent: self.battery_percent,
            charge_state: self.eta.mode(),
            smoothed_rate_mw: self.eta.smoothed_rate_mw(),
            minutes_remaining: self.last_minutes_remaining,
            time_to_full_min: self.last_time_to_full_min,
            low_battery_saver_active: self.low_battery_saver_active,
            critical_battery_active: self.critical_battery_active,
            power_state: self.sleep.state(),
            sleep_telemetry: self.sleep.telemetry(),
            timestamp_ms: self.last_timestamp_ms,
        }
    }

    fn apply_effective_profile(&mut self, profile: PowerProfile) {
        self.active_profile = profile;
        let preset = profile.fan_preset();
        self.fan.set_preset(preset);
        self.fan.set_config(build_fan_config(preset, self.config));
    }

    fn initiate_sleep<Q, R>(
        &mut self,
        target: SleepTarget,
        reason: SleepReason,
        now_ms: u64,
        on_quiesce: Q,
        on_resume: R,
    ) -> GovernorAction
    where
        Q: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        match self.sleep.enter_sleep(target, now_ms, on_quiesce, on_resume) {
            Ok(quiesced_devices) => GovernorAction::EnteredSleep {
                target,
                reason,
                quiesced_devices,
            },
            Err(SleepError::QuiesceAborted {
                target,
                failed_device_id,
                rolled_back,
                rollback_failed,
            }) => GovernorAction::SleepAborted {
                target,
                reason,
                failed_device_id,
                rolled_back,
                rollback_failed,
            },
            Err(_) => GovernorAction::None,
        }
    }
}

impl Default for AcpiPowerGovernor {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
const fn build_fan_config(preset: FanPreset, gov_cfg: GovernorConfig) -> FanControllerConfig {
    let mut cfg = preset.config();
    cfg.critical_temp_mc = gov_cfg.critical_temp_mc;
    if let Some(hyst) = gov_cfg.critical_hysteresis_mc {
        cfg.hysteresis_mc = hyst;
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;
    use sleep_state::DeviceClass;

    fn sample_governor() -> AcpiPowerGovernor {
        let mut gov = AcpiPowerGovernor::new();
        // Register out of topological order to verify Apps -> NetUsb -> Storage -> Display -> Platform.
        gov.register_sleep_device(SleepDevice::new(50, "acpi_platform", DeviceClass::Platform))
            .unwrap();
        gov.register_sleep_device(SleepDevice::new(30, "nvme0", DeviceClass::Storage))
            .unwrap();
        gov.register_sleep_device(SleepDevice::new(10, "silk_shell", DeviceClass::Apps))
            .unwrap();
        gov.register_sleep_device(SleepDevice::new(40, "sexgpu", DeviceClass::Display))
            .unwrap();
        gov.register_sleep_device(SleepDevice::new(20, "xhci_usb", DeviceClass::NetUsb))
            .unwrap();
        gov
    }

    #[test]
    fn profile_switching_coordinates_fan_preset_cpu_cap_and_idle_timeout() {
        let mut gov = sample_governor();

        // Start in Balanced.
        let s_bal = gov.snapshot();
        assert_eq!(s_bal.active_profile, PowerProfile::Balanced);
        assert_eq!(s_bal.fan_preset, FanPreset::Balanced);
        assert!(s_bal.cpu_turbo_enabled);
        assert_eq!(s_bal.cpu_pstate_cap_pct, 90);
        assert_eq!(s_bal.idle_sleep_timeout_secs, 600);

        // Switch to BatterySaver -> Silent fan, turbo off, 65% cap, 300s idle timeout.
        gov.set_profile(PowerProfile::BatterySaver);
        let t_saver = gov.update(
            GovernorInput {
                now_ms: 1_000,
                dt_ms: 1_000,
                temp_mc: 50 * MC_PER_C,
                on_ac: Some(false),
                battery_percent: Some(75),
                discharging: true,
                rate_mw: 10_000,
                remaining_mwh: 45_000,
                full_mwh: 60_000,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(t_saver.snapshot.active_profile, PowerProfile::BatterySaver);
        assert_eq!(t_saver.snapshot.fan_preset, FanPreset::Silent);
        assert_eq!(t_saver.snapshot.fan_duty_pct, 0); // Silent preset is 0 RPM at 50°C
        assert!(!t_saver.snapshot.cpu_turbo_enabled);
        assert_eq!(t_saver.snapshot.cpu_pstate_cap_pct, 65);
        assert_eq!(t_saver.snapshot.idle_sleep_timeout_secs, 300);
        assert_eq!(t_saver.snapshot.minutes_remaining, Some(270)); // 45Wh / 10W = 4.5h

        // Switch to Performance -> Performance fan, full turbo, 100% cap, 1800s idle timeout.
        gov.set_profile(PowerProfile::Performance);
        let t_perf = gov.update(
            GovernorInput {
                now_ms: 2_000,
                dt_ms: 1_000,
                temp_mc: 50 * MC_PER_C,
                on_ac: Some(true),
                battery_percent: Some(75),
                charging: true,
                discharging: false,
                rate_mw: 30_000,
                remaining_mwh: 45_000,
                full_mwh: 60_000,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(t_perf.snapshot.active_profile, PowerProfile::Performance);
        assert_eq!(t_perf.snapshot.fan_preset, FanPreset::Performance);
        assert_eq!(t_perf.snapshot.fan_target_duty_pct, 50); // Performance curve target at 50°C
        assert!(t_perf.snapshot.fan_duty_pct > 0); // Slew ramping up from 0%
        assert!(t_perf.snapshot.cpu_turbo_enabled);
        assert_eq!(t_perf.snapshot.cpu_pstate_cap_pct, 100);
        assert_eq!(t_perf.snapshot.idle_sleep_timeout_secs, 1_800);
    }

    #[test]
    fn thermal_emergency_forces_100_pct_fan_and_throttles_turbo_until_hysteresis_clears() {
        let mut gov = sample_governor();
        gov.set_profile(PowerProfile::Performance);

        // Normal warm load at 60°C: Performance fan target 70%, turbo enabled, 100% cap.
        let warm = gov.update(
            GovernorInput {
                now_ms: 1_000,
                dt_ms: 1_000,
                temp_mc: 60 * MC_PER_C,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert!(!warm.snapshot.thermal_critical_override);
        assert!(warm.snapshot.cpu_turbo_enabled);
        assert_eq!(warm.snapshot.cpu_pstate_cap_pct, 100);
        assert_eq!(warm.snapshot.fan_duty_pct, 70);

        // Sudden thermal spike to 95°C over 100ms: must immediately snap fan to 100% PWM
        // (bypassing slew limiter) AND throttle CPU turbo off + cap to 50%.
        let crit = gov.update(
            GovernorInput {
                now_ms: 1_100,
                dt_ms: 100,
                temp_mc: 95 * MC_PER_C,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert!(crit.snapshot.thermal_critical_override);
        assert_eq!(crit.snapshot.fan_duty_pct, 100);
        assert!(!crit.fan_update.slew_clamped);
        assert!(!crit.snapshot.cpu_turbo_enabled);
        assert_eq!(crit.snapshot.cpu_pstate_cap_pct, DEFAULT_THERMAL_THROTTLE_CAP_PCT);
        assert_eq!(
            crit.snapshot.thermal_budget_mw,
            PowerProfile::Performance.budget().thermal_budget_mw / 2
        );

        // Cool slightly to 94°C (within Performance 2°C hysteresis band: 95 - 2 = 93°C):
        // must remain in critical override with 100% PWM and throttled CPU.
        let still_hot = gov.update(
            GovernorInput {
                now_ms: 2_100,
                dt_ms: 1_000,
                temp_mc: 94 * MC_PER_C,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert!(still_hot.snapshot.thermal_critical_override);
        assert_eq!(still_hot.snapshot.fan_duty_pct, 100);
        assert!(!still_hot.snapshot.cpu_turbo_enabled);
        assert_eq!(still_hot.snapshot.cpu_pstate_cap_pct, DEFAULT_THERMAL_THROTTLE_CAP_PCT);

        // Cool to 93°C (<= 95°C - 2°C hysteresis): override clears, turbo & 100% cap restore.
        let cooled = gov.update(
            GovernorInput {
                now_ms: 3_100,
                dt_ms: 1_000,
                temp_mc: 93 * MC_PER_C,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert!(!cooled.snapshot.thermal_critical_override);
        assert!(cooled.snapshot.cpu_turbo_enabled);
        assert_eq!(cooled.snapshot.cpu_pstate_cap_pct, 100);
    }

    #[test]
    fn critical_battery_discharging_triggers_clean_s4_hibernate_quiesce() {
        let mut gov = sample_governor();
        gov.set_profile(PowerProfile::Performance);

        // At 10% discharging: low-battery saver drops effective profile to BatterySaver,
        // but does NOT hibernate yet.
        let low = gov.update(
            GovernorInput {
                now_ms: 1_000,
                dt_ms: 1_000,
                temp_mc: 45 * MC_PER_C,
                on_ac: Some(false),
                battery_percent: Some(10),
                charging: false,
                discharging: true,
                rate_mw: 12_000,
                remaining_mwh: 6_000,
                full_mwh: 60_000,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(low.action, GovernorAction::None);
        assert_eq!(low.snapshot.active_profile, PowerProfile::BatterySaver);
        assert!(low.snapshot.low_battery_saver_active);
        assert!(!low.snapshot.critical_battery_active);
        assert_eq!(low.snapshot.power_state, PowerState::Working);

        // At 3% while CHARGING on AC: must NOT trigger S4 hibernate.
        let charging_low = gov.update(
            GovernorInput {
                now_ms: 2_000,
                dt_ms: 1_000,
                temp_mc: 45 * MC_PER_C,
                on_ac: Some(true),
                battery_percent: Some(3),
                charging: true,
                discharging: false,
                rate_mw: 30_000,
                remaining_mwh: 1_800,
                full_mwh: 60_000,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(charging_low.action, GovernorAction::None);
        assert_eq!(charging_low.snapshot.power_state, PowerState::Working);
        assert_eq!(charging_low.snapshot.active_profile, PowerProfile::Performance);

        // Unplug at 3% discharging: must automatically initiate clean S4 hibernate
        // with strict topological quiesce order Apps -> NetUsb -> Storage -> Display -> Platform.
        let mut quiesce_order = [0u16; 5];
        let mut q_len = 0usize;
        let crit_bat = gov.update(
            GovernorInput {
                now_ms: 3_000,
                dt_ms: 1_000,
                temp_mc: 45 * MC_PER_C,
                on_ac: Some(false),
                battery_percent: Some(3),
                charging: false,
                discharging: true,
                rate_mw: 12_000,
                remaining_mwh: 1_800,
                full_mwh: 60_000,
                ..GovernorInput::default()
            },
            |dev, target| {
                assert_eq!(target, SleepTarget::S4);
                quiesce_order[q_len] = dev.id;
                q_len += 1;
                Ok(())
            },
            |_, _| Ok(()),
        );

        assert_eq!(
            crit_bat.action,
            GovernorAction::EnteredSleep {
                target: SleepTarget::S4,
                reason: SleepReason::CriticalBattery,
                quiesced_devices: 5,
            }
        );
        assert_eq!(quiesce_order, [10, 20, 30, 40, 50]);
        assert!(crit_bat.snapshot.critical_battery_active);
        assert_eq!(crit_bat.snapshot.power_state, PowerState::Sleeping(SleepTarget::S4));
        assert_eq!(crit_bat.snapshot.sleep_telemetry.s4_entries, 1);

        // LidOpen is masked in S4; PowerButton resumes in exact reverse topological order.
        assert_eq!(
            gov.wake_and_resume(WakeSource::LidOpen, 10_000, |_, _| Ok(())),
            Err(SleepError::WakeSourceMasked(WakeSource::LidOpen))
        );
        let mut resume_order = [0u16; 5];
        let mut r_len = 0usize;
        let report = gov
            .wake_and_resume(WakeSource::PowerButton, 10_500, |dev, target| {
                assert_eq!(target, SleepTarget::S4);
                resume_order[r_len] = dev.id;
                r_len += 1;
                Ok(())
            })
            .unwrap();
        assert_eq!(resume_order, [50, 40, 30, 20, 10]);
        assert_eq!(report.resumed_devices, 5);
        assert_eq!(gov.power_state(), PowerState::Working);
    }

    #[test]
    fn lid_close_triggers_s3_and_s0ix_suspend_and_lid_open_resumes() {
        let mut gov = sample_governor();

        // Establish initial lid-open state.
        let t0 = gov.update(
            GovernorInput {
                now_ms: 1_000,
                lid_open: Some(true),
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(t0.action, GovernorAction::None);
        assert_eq!(t0.snapshot.lid_open, Some(true));

        // 1. Default lid-close target is S3.
        let mut q_ids = [0u16; 5];
        let mut q_n = 0usize;
        let t_close = gov.update(
            GovernorInput {
                now_ms: 2_000,
                lid_open: Some(false),
                ..GovernorInput::default()
            },
            |dev, target| {
                assert_eq!(target, SleepTarget::S3);
                q_ids[q_n] = dev.id;
                q_n += 1;
                Ok(())
            },
            |_, _| Ok(()),
        );
        assert_eq!(
            t_close.action,
            GovernorAction::EnteredSleep {
                target: SleepTarget::S3,
                reason: SleepReason::LidClosed,
                quiesced_devices: 5,
            }
        );
        assert_eq!(q_ids, [10, 20, 30, 40, 50]);
        assert_eq!(t_close.snapshot.power_state, PowerState::Sleeping(SleepTarget::S3));

        // Opening the lid wakes and resumes S3 in exact reverse order.
        let mut r_ids = [0u16; 5];
        let mut r_n = 0usize;
        let t_open = gov.update(
            GovernorInput {
                now_ms: 12_000,
                lid_open: Some(true),
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |dev, target| {
                assert_eq!(target, SleepTarget::S3);
                r_ids[r_n] = dev.id;
                r_n += 1;
                Ok(())
            },
        );
        assert_eq!(r_ids, [50, 40, 30, 20, 10]);
        assert_eq!(t_open.snapshot.power_state, PowerState::Working);
        match t_open.action {
            GovernorAction::Resumed(report) => {
                assert_eq!(report.target, SleepTarget::S3);
                assert_eq!(report.wake_source, Some(WakeSource::LidOpen));
                assert_eq!(report.resumed_devices, 5);
                assert_eq!(report.sleep_duration_ms, 10_000);
            }
            other => panic!("expected Resumed(S3), got {:?}", other),
        }

        // 2. Reconfigure lid-close target to S0ix (Modern Standby) and repeat cycle.
        let mut cfg = gov.config();
        cfg.lid_close_target = SleepTarget::S0ix;
        gov.set_config(cfg);

        let t_s0ix = gov.update(
            GovernorInput {
                now_ms: 20_000,
                lid_open: Some(false),
                ..GovernorInput::default()
            },
            |_, target| {
                assert_eq!(target, SleepTarget::S0ix);
                Ok(())
            },
            |_, _| Ok(()),
        );
        assert_eq!(
            t_s0ix.action,
            GovernorAction::EnteredSleep {
                target: SleepTarget::S0ix,
                reason: SleepReason::LidClosed,
                quiesced_devices: 5,
            }
        );
        assert_eq!(t_s0ix.snapshot.power_state, PowerState::Sleeping(SleepTarget::S0ix));

        let t_s0ix_wake = gov.update(
            GovernorInput {
                now_ms: 25_000,
                lid_open: Some(true),
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, target| {
                assert_eq!(target, SleepTarget::S0ix);
                Ok(())
            },
        );
        assert_eq!(t_s0ix_wake.snapshot.power_state, PowerState::Working);
        assert_eq!(t_s0ix_wake.snapshot.sleep_telemetry.s3_entries, 1);
        assert_eq!(t_s0ix_wake.snapshot.sleep_telemetry.s0ix_entries, 1);
        assert_eq!(t_s0ix_wake.snapshot.sleep_telemetry.successful_resumes, 2);
    }

    #[test]
    fn idle_timeout_respects_profile_and_aborted_quiesce_rolls_back_cleanly() {
        let mut gov = sample_governor();
        gov.set_profile(PowerProfile::BatterySaver); // 300s idle timeout

        // At 299s idle: still Working.
        let t_before = gov.update(
            GovernorInput {
                now_ms: 1_000,
                idle_secs: 299,
                ..GovernorInput::default()
            },
            |_, _| Ok(()),
            |_, _| Ok(()),
        );
        assert_eq!(t_before.action, GovernorAction::None);
        assert_eq!(t_before.snapshot.power_state, PowerState::Working);

        // At 300s idle: triggers S0ix; simulate nvme0 (id 30) failing quiesce ->
        // already-quiesced NetUsb (20) and Apps (10) roll back in reverse order.
        let mut rolled_back_ids = [0u16; 2];
        let mut rb_n = 0usize;
        let t_abort = gov.update(
            GovernorInput {
                now_ms: 2_000,
                idle_secs: 300,
                ..GovernorInput::default()
            },
            |dev, _| if dev.id == 30 { Err(()) } else { Ok(()) },
            |dev, _| {
                rolled_back_ids[rb_n] = dev.id;
                rb_n += 1;
                Ok(())
            },
        );
        assert_eq!(
            t_abort.action,
            GovernorAction::SleepAborted {
                target: SleepTarget::S0ix,
                reason: SleepReason::IdleTimeout,
                failed_device_id: 30,
                rolled_back: 2,
                rollback_failed: 0,
            }
        );
        assert_eq!(rolled_back_ids, [20, 10]);
        assert_eq!(t_abort.snapshot.power_state, PowerState::Working);
        assert_eq!(t_abort.snapshot.sleep_telemetry.quiesce_aborts, 1);
        assert_eq!(t_abort.snapshot.sleep_telemetry.rollback_resumes, 2);
    }

    #[test]
    fn snapshot_reflects_ewma_eta_and_profile_conversions() {
        let mut gov = sample_governor();

        // Feed steady 15 W discharge over 3 ticks -> 30 Wh remaining = 120 min ETA.
        for i in 0..3 {
            let tick = gov.update(
                GovernorInput {
                    now_ms: (i + 1) * 1_000,
                    dt_ms: 1_000,
                    temp_mc: 55 * MC_PER_C,
                    on_ac: Some(false),
                    lid_open: Some(true),
                    battery_percent: Some(50),
                    charging: false,
                    discharging: true,
                    rate_mw: 15_000,
                    remaining_mwh: 30_000,
                    full_mwh: 60_000,
                    idle_secs: 0,
                },
                |_, _| Ok(()),
                |_, _| Ok(()),
            );
            assert_eq!(tick.snapshot.charge_state, ChargeState::Discharging);
            assert_eq!(tick.snapshot.smoothed_rate_mw, Some(15_000));
            assert_eq!(tick.snapshot.minutes_remaining, Some(120));
            assert_eq!(tick.snapshot.time_to_full_min, None);
            assert_eq!(tick.snapshot.battery_percent, Some(50));
            assert_eq!(tick.snapshot.on_ac, Some(false));
        }

        // Verify PowerProfile round-trips.
        for (idx, prof) in [
            PowerProfile::BatterySaver,
            PowerProfile::Balanced,
            PowerProfile::Performance,
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(PowerProfile::from_u8(idx as u8), Some(*prof));
            assert_eq!(prof.as_u8(), idx as u8);
            assert_eq!(
                PowerProfile::from_laptop_profile(prof.to_laptop_profile()),
                *prof
            );
        }
        assert_eq!(PowerProfile::from_u8(3), None);
    }
}
