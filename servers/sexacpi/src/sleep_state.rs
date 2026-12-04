// SPDX-License-Identifier: GPL-3.0-only
//! ACPI S0ix / S3 Suspend-to-RAM & S4 Hibernate power state machine.
//!
//! Zero-heap, `#![no_std]`-compatible, and host-testable (`rustc --edition=2021 --test`).
//!
//! - [`PowerStateMachine`]: manages transitions between `Working` (S0),
//!   `Quiescing`, `Sleeping`, `Resuming`, `Aborting`, and `WatchdogRecovery`
//!   for [`SleepTarget::S0ix`], [`SleepTarget::S3`], and [`SleepTarget::S4`].
//! - Topological device quiesce order:
//!   `Apps -> NetUsb -> Storage -> Display -> Platform`
//!   with exact reverse resume order:
//!   `Platform -> Display -> Storage -> NetUsb -> Apps`.
//! - Failed-device abort rollback: if any device refuses or fails to quiesce,
//!   only the devices already quiesced are resumed in strict reverse order and
//!   the machine returns cleanly to `Working`.
//! - [`WakeSourceMask`]: bitmask gating `LidOpen`, `PowerButton`, `UsbHid`,
//!   `RtcAlarm`, and `WakeOnLan`.
//! - Resume watchdog timeout recovery: detects stalled resume sequences and
//!   recovers the machine to `Working` while recording diagnostics.
//! - [`SleepTelemetry`]: transition, abort, rollback, watchdog, wake, and
//!   cumulative sleep duration counters.

/// Maximum number of devices tracked in the topological quiesce registry.
pub const MAX_SLEEP_DEVICES: usize = 32;

/// Default resume watchdog timeout in milliseconds (10 seconds).
pub const DEFAULT_RESUME_WATCHDOG_MS: u64 = 10_000;

/// ACPI target low-power sleep state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SleepTarget {
    /// Modern Standby / Low-Power S0 Idle (S0ix).
    S0ix = 0,
    /// Suspend-to-RAM (ACPI S3).
    S3 = 3,
    /// Hibernate / Suspend-to-Disk (ACPI S4).
    S4 = 4,
}

impl SleepTarget {
    pub const fn name(self) -> &'static str {
        match self {
            Self::S0ix => "S0ix",
            Self::S3 => "S3",
            Self::S4 => "S4",
        }
    }

    /// Default allowed wake sources for each sleep target.
    pub const fn default_wake_mask(self) -> WakeSourceMask {
        match self {
            Self::S0ix => WakeSourceMask::ALL,
            Self::S3 => WakeSourceMask::from_bits_truncate(
                WakeSource::LidOpen.bit()
                    | WakeSource::PowerButton.bit()
                    | WakeSource::UsbHid.bit()
                    | WakeSource::RtcAlarm.bit(),
            ),
            Self::S4 => WakeSourceMask::from_bits_truncate(
                WakeSource::PowerButton.bit()
                    | WakeSource::RtcAlarm.bit()
                    | WakeSource::WakeOnLan.bit(),
            ),
        }
    }
}

/// Topological device class defining quiesce and reverse-resume ordering.
///
/// Quiesce order: `Apps (0) -> NetUsb (1) -> Storage (2) -> Display (3) -> Platform (4)`.
/// Resume order:  `Platform (4) -> Display (3) -> Storage (2) -> NetUsb (1) -> Apps (0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum DeviceClass {
    /// User applications and high-level services.
    Apps = 0,
    /// Network interfaces and USB host/peripheral buses.
    NetUsb = 1,
    /// Block storage controllers (NVMe, AHCI, virtio-blk).
    Storage = 2,
    /// GPU, display pipelines, and backlight controllers.
    Display = 3,
    /// Platform firmware, EC, interrupt controllers, and ACPI `_PTS`/`_WAK`.
    Platform = 4,
}

impl DeviceClass {
    /// All device classes in forward topological quiesce order.
    pub const QUIESCE_ORDER: [DeviceClass; 5] = [
        Self::Apps,
        Self::NetUsb,
        Self::Storage,
        Self::Display,
        Self::Platform,
    ];

    /// All device classes in reverse topological resume order.
    pub const RESUME_ORDER: [DeviceClass; 5] = [
        Self::Platform,
        Self::Display,
        Self::Storage,
        Self::NetUsb,
        Self::Apps,
    ];

    pub const fn rank(self) -> u8 {
        self as u8
    }
}

/// Hardware wake-up event sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WakeSource {
    LidOpen = 0,
    PowerButton = 1,
    UsbHid = 2,
    RtcAlarm = 3,
    WakeOnLan = 4,
}

impl WakeSource {
    pub const fn bit(self) -> u8 {
        1u8 << (self as u8)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::LidOpen => "lid_open",
            Self::PowerButton => "power_button",
            Self::UsbHid => "usb_hid",
            Self::RtcAlarm => "rtc_alarm",
            Self::WakeOnLan => "wake_on_lan",
        }
    }
}

/// Bitmask of enabled [`WakeSource`] events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakeSourceMask(u8);

impl WakeSourceMask {
    pub const NONE: Self = Self(0);
    pub const ALL: Self = Self(
        WakeSource::LidOpen.bit()
            | WakeSource::PowerButton.bit()
            | WakeSource::UsbHid.bit()
            | WakeSource::RtcAlarm.bit()
            | WakeSource::WakeOnLan.bit(),
    );

    pub const fn from_source(src: WakeSource) -> Self {
        Self(src.bit())
    }

    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & Self::ALL.0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, src: WakeSource) -> bool {
        (self.0 & src.bit()) != 0
    }

    pub const fn with(self, src: WakeSource) -> Self {
        Self(self.0 | src.bit())
    }

    pub const fn without(self, src: WakeSource) -> Self {
        Self(self.0 & !src.bit())
    }
}

/// Descriptor for a registered device participating in sleep transitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SleepDevice {
    pub id: u16,
    pub name: &'static str,
    pub class: DeviceClass,
}

impl SleepDevice {
    pub const fn new(id: u16, name: &'static str, class: DeviceClass) -> Self {
        Self { id, name, class }
    }
}

/// Current state of [`PowerStateMachine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerState {
    /// Normal active S0 execution.
    Working,
    /// Quiescing devices in topological order before entering `target`.
    Quiescing(SleepTarget),
    /// System is parked in `target` waiting for an allowed [`WakeSource`].
    Sleeping(SleepTarget),
    /// Resuming devices in reverse topological order from `target`.
    Resuming(SleepTarget),
    /// Rolling back a failed quiesce by resuming already-quiesced devices.
    Aborting(SleepTarget),
    /// Recovering from a stalled resume after watchdog timeout expiry.
    WatchdogRecovery(SleepTarget),
}

/// Errors returned by [`PowerStateMachine`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepError {
    /// Device registry is full (`MAX_SLEEP_DEVICES`).
    RegistryFull,
    /// A device with the same `id` is already registered.
    DuplicateDeviceId,
    /// Operation is invalid in the current [`PowerState`].
    InvalidState(PowerState),
    /// Quiesce aborted because device `failed_device_id` returned an error;
    /// `rolled_back` previously quiesced devices were resumed in reverse order.
    /// When `rollback_failed > 0`, that many devices refused to resume: they stay
    /// on the quiesced stack, the machine stays in [`PowerState::Aborting`], and
    /// [`PowerStateMachine::retry_rollback`] must bring them back.
    QuiesceAborted {
        target: SleepTarget,
        failed_device_id: u16,
        rolled_back: usize,
        rollback_failed: usize,
    },
    /// Wake source was masked out by the active [`WakeSourceMask`].
    WakeSourceMasked(WakeSource),
}

/// Result of a resume watchdog check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchdogStatus {
    /// Machine is not currently resuming.
    Inactive,
    /// Resume is in progress within the timeout window (`elapsed_ms`).
    WithinBudget { elapsed_ms: u64 },
    /// Watchdog expired and recovery completed, returning the machine to `Working`.
    Recovered {
        target: SleepTarget,
        elapsed_ms: u64,
        stalled_device_id: Option<u16>,
        forced_resumed: usize,
    },
}

/// Outcome of a completed resume pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResumeReport {
    pub target: SleepTarget,
    pub wake_source: Option<WakeSource>,
    pub resumed_devices: usize,
    pub failed_devices: usize,
    pub sleep_duration_ms: u64,
}

/// Transition and health telemetry counters for [`PowerStateMachine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepTelemetry {
    pub s0ix_entries: u64,
    pub s3_entries: u64,
    pub s4_entries: u64,
    pub successful_resumes: u64,
    pub quiesce_aborts: u64,
    pub rollback_resumes: u64,
    pub rollback_failures: u64,
    pub watchdog_timeouts: u64,
    pub watchdog_recoveries: u64,
    pub masked_wakes_ignored: u64,
    pub total_sleep_ms: u64,
    pub last_sleep_duration_ms: u64,
    pub last_wake_source: Option<WakeSource>,
    pub last_failed_device_id: Option<u16>,
}

/// ACPI S0ix / S3 / S4 power state machine with topological device quiesce,
/// reverse-order resume, abort rollback, wake-source gating, and resume watchdog.
pub struct PowerStateMachine {
    state: PowerState,
    devices: [Option<SleepDevice>; MAX_SLEEP_DEVICES],
    device_count: usize,
    /// Indices into `devices` in the exact order they were quiesced.
    quiesced_stack: [usize; MAX_SLEEP_DEVICES],
    quiesced_len: usize,
    /// Index into `quiesced_stack` (counting down) for incremental resume tracking.
    resume_cursor: usize,
    /// Custom per-target wake masks (`[S0ix, S3, S4]`).
    wake_masks: [WakeSourceMask; 3],
    /// Active wake mask for the current sleep cycle.
    active_wake_mask: WakeSourceMask,
    /// Monotonic timestamp (ms) when `Sleeping` was entered.
    sleep_entered_ms: Option<u64>,
    /// Monotonic timestamp (ms) when `Resuming` began.
    resume_started_ms: Option<u64>,
    /// Resume watchdog timeout budget in milliseconds.
    resume_watchdog_timeout_ms: u64,
    /// Wake source that triggered the current/last resume.
    pending_wake_source: Option<WakeSource>,
    /// Telemetry counters.
    telemetry: SleepTelemetry,
}

impl PowerStateMachine {
    /// Creates a new state machine in [`PowerState::Working`].
    pub const fn new() -> Self {
        Self {
            state: PowerState::Working,
            devices: [None; MAX_SLEEP_DEVICES],
            device_count: 0,
            quiesced_stack: [0; MAX_SLEEP_DEVICES],
            quiesced_len: 0,
            resume_cursor: 0,
            wake_masks: [
                SleepTarget::S0ix.default_wake_mask(),
                SleepTarget::S3.default_wake_mask(),
                SleepTarget::S4.default_wake_mask(),
            ],
            active_wake_mask: WakeSourceMask::NONE,
            sleep_entered_ms: None,
            resume_started_ms: None,
            resume_watchdog_timeout_ms: DEFAULT_RESUME_WATCHDOG_MS,
            pending_wake_source: None,
            telemetry: SleepTelemetry {
                s0ix_entries: 0,
                s3_entries: 0,
                s4_entries: 0,
                successful_resumes: 0,
                quiesce_aborts: 0,
                rollback_resumes: 0,
                rollback_failures: 0,
                watchdog_timeouts: 0,
                watchdog_recoveries: 0,
                masked_wakes_ignored: 0,
                total_sleep_ms: 0,
                last_sleep_duration_ms: 0,
                last_wake_source: None,
                last_failed_device_id: None,
            },
        }
    }

    pub const fn state(&self) -> PowerState {
        self.state
    }

    pub const fn telemetry(&self) -> SleepTelemetry {
        self.telemetry
    }

    pub const fn device_count(&self) -> usize {
        self.device_count
    }

    pub const fn resume_watchdog_timeout_ms(&self) -> u64 {
        self.resume_watchdog_timeout_ms
    }

    /// Configures the resume watchdog timeout in milliseconds (minimum 1 ms).
    pub fn set_resume_watchdog_timeout_ms(&mut self, timeout_ms: u64) {
        self.resume_watchdog_timeout_ms = timeout_ms.max(1);
    }

    /// Returns the configured [`WakeSourceMask`] for `target`.
    pub const fn wake_mask(&self, target: SleepTarget) -> WakeSourceMask {
        self.wake_masks[target_slot(target)]
    }

    /// Configures the allowed [`WakeSourceMask`] for `target`.
    pub fn set_wake_mask(&mut self, target: SleepTarget, mask: WakeSourceMask) {
        self.wake_masks[target_slot(target)] = mask;
    }

    /// Registers a device in the topological quiesce/resume table.
    pub fn register_device(&mut self, device: SleepDevice) -> Result<(), SleepError> {
        if self.device_count >= MAX_SLEEP_DEVICES {
            return Err(SleepError::RegistryFull);
        }
        for i in 0..self.device_count {
            if let Some(existing) = self.devices[i] {
                if existing.id == device.id {
                    return Err(SleepError::DuplicateDeviceId);
                }
            }
        }
        self.devices[self.device_count] = Some(device);
        self.device_count += 1;
        Ok(())
    }

    /// Transitions from `Working` into `Sleeping(target)` by quiescing all
    /// registered devices in strict topological order:
    /// `Apps -> NetUsb -> Storage -> Display -> Platform`.
    ///
    /// If `on_quiesce` returns `Err(())` for any device, the state machine
    /// enters `Aborting(target)`, calls `on_resume` on every already-quiesced
    /// device in strict reverse order, returns to `Working` (or stays in
    /// `Aborting` if a device refuses to resume), and returns
    /// [`SleepError::QuiesceAborted`].
    /// Resumes every device on the quiesced stack in reverse order. Devices that
    /// refuse stay on the stack (keeping their order) and the machine stays in
    /// `Aborting`; once the stack is empty it returns to `Working`.
    /// Returns `(resumed, still_failed)`.
    fn rollback_quiesced<R>(&mut self, target: SleepTarget, on_resume: &mut R) -> (usize, usize)
    where
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        let mut kept = [0usize; MAX_SLEEP_DEVICES];
        let mut kept_len = 0;
        let mut resumed = 0;
        while self.quiesced_len > 0 {
            self.quiesced_len -= 1;
            let rb_idx = self.quiesced_stack[self.quiesced_len];
            let Some(rb_dev) = self.devices[rb_idx] else { continue };
            if on_resume(rb_dev, target).is_ok() {
                resumed += 1;
                self.telemetry.rollback_resumes = self.telemetry.rollback_resumes.saturating_add(1);
            } else {
                self.telemetry.rollback_failures = self.telemetry.rollback_failures.saturating_add(1);
                self.telemetry.last_failed_device_id = Some(rb_dev.id);
                kept[kept_len] = rb_idx;
                kept_len += 1;
            }
        }
        // `kept` is in resume order; store it back in quiesce order.
        for i in 0..kept_len {
            self.quiesced_stack[i] = kept[kept_len - 1 - i];
        }
        self.quiesced_len = kept_len;
        self.state = if kept_len == 0 { PowerState::Working } else { PowerState::Aborting(target) };
        (resumed, kept_len)
    }

    /// Retries resuming the devices a failed rollback left suspended.
    /// Returns how many still refuse (0 means the machine is `Working` again).
    pub fn retry_rollback<R>(&mut self, mut on_resume: R) -> Result<usize, SleepError>
    where
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        let PowerState::Aborting(target) = self.state else {
            return Err(SleepError::InvalidState(self.state));
        };
        Ok(self.rollback_quiesced(target, &mut on_resume).1)
    }

    pub fn enter_sleep<Q, R>(
        &mut self,
        target: SleepTarget,
        now_ms: u64,
        mut on_quiesce: Q,
        mut on_resume: R,
    ) -> Result<usize, SleepError>
    where
        Q: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        if self.state != PowerState::Working {
            return Err(SleepError::InvalidState(self.state));
        }

        self.state = PowerState::Quiescing(target);
        self.quiesced_len = 0;
        self.resume_cursor = 0;

        for class in DeviceClass::QUIESCE_ORDER {
            for idx in 0..self.device_count {
                let Some(dev) = self.devices[idx] else {
                    continue;
                };
                if dev.class != class {
                    continue;
                }

                match on_quiesce(dev, target) {
                    Ok(()) => {
                        self.quiesced_stack[self.quiesced_len] = idx;
                        self.quiesced_len += 1;
                    }
                    Err(()) => {
                        // Roll back only the devices that were already quiesced,
                        // in strict reverse topological order.
                        self.state = PowerState::Aborting(target);
                        self.telemetry.quiesce_aborts =
                            self.telemetry.quiesce_aborts.saturating_add(1);
                        self.telemetry.last_failed_device_id = Some(dev.id);

                        let (rolled_back, rollback_failed) =
                            self.rollback_quiesced(target, &mut on_resume);
                        return Err(SleepError::QuiesceAborted {
                            target,
                            failed_device_id: dev.id,
                            rolled_back,
                            rollback_failed,
                        });
                    }
                }
            }
        }

        // All devices quiesced cleanly -> enter target sleep state.
        self.active_wake_mask = self.wake_mask(target);
        self.sleep_entered_ms = Some(now_ms);
        self.resume_started_ms = None;
        self.pending_wake_source = None;
        self.state = PowerState::Sleeping(target);

        match target {
            SleepTarget::S0ix => {
                self.telemetry.s0ix_entries = self.telemetry.s0ix_entries.saturating_add(1);
            }
            SleepTarget::S3 => {
                self.telemetry.s3_entries = self.telemetry.s3_entries.saturating_add(1);
            }
            SleepTarget::S4 => {
                self.telemetry.s4_entries = self.telemetry.s4_entries.saturating_add(1);
            }
        }

        Ok(self.quiesced_len)
    }

    /// Signals a hardware wake event while in [`PowerState::Sleeping`].
    ///
    /// If `source` is not enabled in the active [`WakeSourceMask`], increments
    /// `masked_wakes_ignored` and leaves the system sleeping. Otherwise
    /// transitions to [`PowerState::Resuming`] and arms the resume watchdog.
    pub fn trigger_wake(&mut self, source: WakeSource, now_ms: u64) -> Result<SleepTarget, SleepError> {
        let target = match self.state {
            PowerState::Sleeping(t) => t,
            other => return Err(SleepError::InvalidState(other)),
        };

        if !self.active_wake_mask.contains(source) {
            self.telemetry.masked_wakes_ignored =
                self.telemetry.masked_wakes_ignored.saturating_add(1);
            return Err(SleepError::WakeSourceMasked(source));
        }

        self.pending_wake_source = Some(source);
        self.telemetry.last_wake_source = Some(source);
        self.resume_started_ms = Some(now_ms);
        self.resume_cursor = self.quiesced_len;
        self.state = PowerState::Resuming(target);

        Ok(target)
    }

    /// Resumes the next single device in reverse topological order while in
    /// [`PowerState::Resuming`].
    ///
    /// Returns `Ok(Some(dev))` when a device was stepped, or `Ok(None)` when
    /// all devices have resumed (finalizing the transition to `Working`).
    pub fn step_resume<R>(
        &mut self,
        now_ms: u64,
        mut on_resume: R,
    ) -> Result<Option<SleepDevice>, SleepError>
    where
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        let target = match self.state {
            PowerState::Resuming(t) => t,
            other => return Err(SleepError::InvalidState(other)),
        };

        if self.resume_cursor == 0 {
            self.finish_resume(now_ms);
            return Ok(None);
        }

        self.resume_cursor -= 1;
        let idx = self.quiesced_stack[self.resume_cursor];
        let dev = self.devices[idx].expect("quiesced index refers to registered device");
        if on_resume(dev, target).is_err() {
            self.telemetry.last_failed_device_id = Some(dev.id);
        }

        if self.resume_cursor == 0 {
            self.finish_resume(now_ms);
        }

        Ok(Some(dev))
    }

    /// Completes a full reverse-order resume from [`PowerState::Resuming`] back
    /// to [`PowerState::Working`].
    pub fn complete_resume<R>(
        &mut self,
        now_ms: u64,
        mut on_resume: R,
    ) -> Result<ResumeReport, SleepError>
    where
        R: FnMut(SleepDevice, SleepTarget) -> Result<(), ()>,
    {
        let target = match self.state {
            PowerState::Resuming(t) => t,
            other => return Err(SleepError::InvalidState(other)),
        };

        let mut resumed_devices = 0usize;
        let mut failed_devices = 0usize;

        while self.resume_cursor > 0 {
            self.resume_cursor -= 1;
            let idx = self.quiesced_stack[self.resume_cursor];
            if let Some(dev) = self.devices[idx] {
                match on_resume(dev, target) {
                    Ok(()) => resumed_devices += 1,
                    Err(()) => {
                        failed_devices += 1;
                        self.telemetry.last_failed_device_id = Some(dev.id);
                    }
                }
            }
        }

        let sleep_duration_ms = self.finish_resume(now_ms);

        Ok(ResumeReport {
            target,
            wake_source: self.pending_wake_source,
            resumed_devices,
            failed_devices,
            sleep_duration_ms,
        })
    }

    /// Checks the resume watchdog at monotonic time `now_ms`.
    ///
    /// If the machine is in [`PowerState::Resuming`] and the elapsed time since
    /// `trigger_wake` meets or exceeds `resume_watchdog_timeout_ms`, the state
    /// machine transitions through [`PowerState::WatchdogRecovery`], invokes
    /// `on_recover` for every remaining unresumed device in reverse order,
    /// updates watchdog telemetry, and returns the system safely to `Working`.
    pub fn check_resume_watchdog<F>(
        &mut self,
        now_ms: u64,
        mut on_recover: F,
    ) -> WatchdogStatus
    where
        F: FnMut(SleepDevice, SleepTarget),
    {
        let target = match self.state {
            PowerState::Resuming(t) => t,
            _ => return WatchdogStatus::Inactive,
        };

        let started = self.resume_started_ms.unwrap_or(now_ms);
        let elapsed_ms = now_ms.saturating_sub(started);

        if elapsed_ms < self.resume_watchdog_timeout_ms {
            return WatchdogStatus::WithinBudget { elapsed_ms };
        }

        // Watchdog expired: enter recovery and drain remaining devices.
        self.state = PowerState::WatchdogRecovery(target);
        self.telemetry.watchdog_timeouts = self.telemetry.watchdog_timeouts.saturating_add(1);

        let stalled_device_id = if self.resume_cursor > 0 {
            let idx = self.quiesced_stack[self.resume_cursor - 1];
            self.devices[idx].map(|d| d.id)
        } else {
            None
        };
        if stalled_device_id.is_some() {
            self.telemetry.last_failed_device_id = stalled_device_id;
        }

        let mut forced_resumed = 0usize;
        while self.resume_cursor > 0 {
            self.resume_cursor -= 1;
            let idx = self.quiesced_stack[self.resume_cursor];
            if let Some(dev) = self.devices[idx] {
                on_recover(dev, target);
                forced_resumed += 1;
            }
        }

        let duration = self
            .sleep_entered_ms
            .map(|t0| now_ms.saturating_sub(t0))
            .unwrap_or(0);
        self.telemetry.last_sleep_duration_ms = duration;
        self.telemetry.total_sleep_ms = self.telemetry.total_sleep_ms.saturating_add(duration);
        self.telemetry.watchdog_recoveries = self.telemetry.watchdog_recoveries.saturating_add(1);

        self.quiesced_len = 0;
        self.sleep_entered_ms = None;
        self.resume_started_ms = None;
        self.state = PowerState::Working;

        WatchdogStatus::Recovered {
            target,
            elapsed_ms,
            stalled_device_id,
            forced_resumed,
        }
    }

    fn finish_resume(&mut self, now_ms: u64) -> u64 {
        let duration = self
            .sleep_entered_ms
            .map(|t0| now_ms.saturating_sub(t0))
            .unwrap_or(0);
        self.telemetry.last_sleep_duration_ms = duration;
        self.telemetry.total_sleep_ms = self.telemetry.total_sleep_ms.saturating_add(duration);
        self.telemetry.successful_resumes = self.telemetry.successful_resumes.saturating_add(1);

        self.quiesced_len = 0;
        self.resume_cursor = 0;
        self.sleep_entered_ms = None;
        self.resume_started_ms = None;
        self.state = PowerState::Working;
        duration
    }
}

#[inline]
const fn target_slot(target: SleepTarget) -> usize {
    match target {
        SleepTarget::S0ix => 0,
        SleepTarget::S3 => 1,
        SleepTarget::S4 => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_machine() -> PowerStateMachine {
        let mut sm = PowerStateMachine::new();
        // Register intentionally out of topological order to verify sorting by class.
        sm.register_device(SleepDevice::new(50, "acpi_platform", DeviceClass::Platform))
            .unwrap();
        sm.register_device(SleepDevice::new(30, "nvme0", DeviceClass::Storage))
            .unwrap();
        sm.register_device(SleepDevice::new(10, "compositor", DeviceClass::Apps))
            .unwrap();
        sm.register_device(SleepDevice::new(40, "sexgpu", DeviceClass::Display))
            .unwrap();
        sm.register_device(SleepDevice::new(20, "xhci_usb", DeviceClass::NetUsb))
            .unwrap();
        sm.register_device(SleepDevice::new(21, "wifi0", DeviceClass::NetUsb))
            .unwrap();
        sm
    }

    #[test]
    fn s3_quiesce_and_resume_follow_strict_topological_and_reverse_order() {
        let mut sm = sample_machine();
        let mut quiesce_order = [0u16; 6];
        let mut q_len = 0usize;

        let count = sm
            .enter_sleep(
                SleepTarget::S3,
                1_000,
                |dev, target| {
                    assert_eq!(target, SleepTarget::S3);
                    quiesce_order[q_len] = dev.id;
                    q_len += 1;
                    Ok(())
                },
                |_, _| Ok(()),
            )
            .unwrap();

        assert_eq!(count, 6);
        assert_eq!(sm.state(), PowerState::Sleeping(SleepTarget::S3));
        // Apps (10) -> NetUsb (20, 21) -> Storage (30) -> Display (40) -> Platform (50)
        assert_eq!(quiesce_order, [10, 20, 21, 30, 40, 50]);

        // Wake via LidOpen (allowed in S3 default mask).
        assert_eq!(sm.trigger_wake(WakeSource::LidOpen, 6_000), Ok(SleepTarget::S3));
        assert_eq!(sm.state(), PowerState::Resuming(SleepTarget::S3));

        let mut resume_order = [0u16; 6];
        let mut r_len = 0usize;
        let report = sm
            .complete_resume(6_250, |dev, target| {
                assert_eq!(target, SleepTarget::S3);
                resume_order[r_len] = dev.id;
                r_len += 1;
                Ok(())
            })
            .unwrap();

        assert_eq!(sm.state(), PowerState::Working);
        // Exact reverse: Platform (50) -> Display (40) -> Storage (30) -> NetUsb (21, 20) -> Apps (10)
        assert_eq!(resume_order, [50, 40, 30, 21, 20, 10]);
        assert_eq!(report.resumed_devices, 6);
        assert_eq!(report.failed_devices, 0);
        assert_eq!(report.wake_source, Some(WakeSource::LidOpen));
        assert_eq!(report.sleep_duration_ms, 5_250);

        let tel = sm.telemetry();
        assert_eq!(tel.s3_entries, 1);
        assert_eq!(tel.successful_resumes, 1);
        assert_eq!(tel.last_wake_source, Some(WakeSource::LidOpen));
        assert_eq!(tel.total_sleep_ms, 5_250);
    }

    #[test]
    fn s0ix_and_s4_cycles_track_separate_telemetry_and_wake_masks() {
        let mut sm = sample_machine();

        // S0ix allows WakeOnLan by default.
        sm.enter_sleep(SleepTarget::S0ix, 100, |_, _| Ok(()), |_, _| Ok(()))
            .unwrap();
        assert_eq!(sm.trigger_wake(WakeSource::WakeOnLan, 500), Ok(SleepTarget::S0ix));
        sm.complete_resume(550, |_, _| Ok(())).unwrap();

        // S4 defaults mask out UsbHid and LidOpen, allowing PowerButton/RtcAlarm/WakeOnLan.
        sm.enter_sleep(SleepTarget::S4, 1_000, |_, _| Ok(()), |_, _| Ok(()))
            .unwrap();
        assert_eq!(
            sm.trigger_wake(WakeSource::UsbHid, 2_000),
            Err(SleepError::WakeSourceMasked(WakeSource::UsbHid))
        );
        assert_eq!(
            sm.trigger_wake(WakeSource::LidOpen, 2_100),
            Err(SleepError::WakeSourceMasked(WakeSource::LidOpen))
        );
        // Still sleeping after masked wake attempts.
        assert_eq!(sm.state(), PowerState::Sleeping(SleepTarget::S4));

        // PowerButton wakes S4 cleanly.
        assert_eq!(
            sm.trigger_wake(WakeSource::PowerButton, 3_000),
            Ok(SleepTarget::S4)
        );
        sm.complete_resume(3_500, |_, _| Ok(())).unwrap();

        let tel = sm.telemetry();
        assert_eq!(tel.s0ix_entries, 1);
        assert_eq!(tel.s3_entries, 0);
        assert_eq!(tel.s4_entries, 1);
        assert_eq!(tel.successful_resumes, 2);
        assert_eq!(tel.masked_wakes_ignored, 2);
        assert_eq!(tel.last_wake_source, Some(WakeSource::PowerButton));
        assert_eq!(tel.total_sleep_ms, 450 + 2_500);
    }

    #[test]
    fn failed_device_quiesce_aborts_and_rolls_back_in_reverse_order() {
        let mut sm = sample_machine();
        let mut quiesced = [0u16; 6];
        let mut q_len = 0usize;
        let mut rolled_back = [0u16; 6];
        let mut rb_len = 0usize;

        // Fail Storage (nvme0, id=30) after Apps (10) and NetUsb (20, 21) have quiesced.
        let err = sm.enter_sleep(
            SleepTarget::S3,
            10_000,
            |dev, _| {
                if dev.id == 30 {
                    return Err(());
                }
                quiesced[q_len] = dev.id;
                q_len += 1;
                Ok(())
            },
            |dev, _| {
                rolled_back[rb_len] = dev.id;
                rb_len += 1;
                Ok(())
            },
        );

        assert_eq!(
            err,
            Err(SleepError::QuiesceAborted {
                target: SleepTarget::S3,
                failed_device_id: 30,
                rolled_back: 3,
                rollback_failed: 0,
            })
        );
        assert_eq!(sm.state(), PowerState::Working);
        assert_eq!(&quiesced[..q_len], &[10, 20, 21]);
        // Only the 3 already-quiesced devices are resumed, in strict reverse order.
        assert_eq!(&rolled_back[..rb_len], &[21, 20, 10]);

        let tel = sm.telemetry();
        assert_eq!(tel.s3_entries, 0);
        assert_eq!(tel.quiesce_aborts, 1);
        assert_eq!(tel.rollback_resumes, 3);
        assert_eq!(tel.last_failed_device_id, Some(30));
    }

    #[test]
    fn failed_rollback_keeps_device_suspended_until_retried() {
        let mut sm = sample_machine();
        // Device 30 refuses to quiesce; during rollback device 20 refuses to resume.
        let err = sm.enter_sleep(
            SleepTarget::S3,
            10_000,
            |dev, _| if dev.id == 30 { Err(()) } else { Ok(()) },
            |dev, _| if dev.id == 20 { Err(()) } else { Ok(()) },
        );
        assert_eq!(
            err,
            Err(SleepError::QuiesceAborted {
                target: SleepTarget::S3,
                failed_device_id: 30,
                rolled_back: 2,
                rollback_failed: 1,
            })
        );
        assert_eq!(sm.state(), PowerState::Aborting(SleepTarget::S3));
        let tel = sm.telemetry();
        assert_eq!((tel.rollback_resumes, tel.rollback_failures), (2, 1));
        assert_eq!(tel.last_failed_device_id, Some(20));
        // No new sleep while a device is still suspended.
        assert!(matches!(
            sm.enter_sleep(SleepTarget::S3, 11_000, |_, _| Ok(()), |_, _| Ok(())),
            Err(SleepError::InvalidState(PowerState::Aborting(SleepTarget::S3)))
        ));
        // A retry that still fails keeps it; one that succeeds returns to Working.
        let mut seen = [0u16; 4];
        let mut n = 0;
        assert_eq!(sm.retry_rollback(|dev, _| { seen[n] = dev.id; n += 1; Err(()) }), Ok(1));
        assert_eq!(&seen[..n], &[20]);
        assert_eq!(sm.retry_rollback(|_, _| Ok(())), Ok(0));
        assert_eq!(sm.state(), PowerState::Working);
        assert_eq!(sm.retry_rollback(|_, _| Ok(())), Err(SleepError::InvalidState(PowerState::Working)));
    }

    #[test]
    fn resume_watchdog_recovers_stalled_resume_after_timeout() {
        let mut sm = sample_machine();
        sm.set_resume_watchdog_timeout_ms(5_000);

        sm.enter_sleep(SleepTarget::S3, 1_000, |_, _| Ok(()), |_, _| Ok(()))
            .unwrap();
        sm.trigger_wake(WakeSource::RtcAlarm, 10_000).unwrap();

        // Resume Platform (50) and Display (40), then simulate a hang before Storage (30).
        let d1 = sm.step_resume(10_500, |_, _| Ok(())).unwrap();
        assert_eq!(d1.map(|d| d.id), Some(50));
        let d2 = sm.step_resume(11_000, |_, _| Ok(())).unwrap();
        assert_eq!(d2.map(|d| d.id), Some(40));

        // Still within 5_000 ms budget at t = 14_999.
        assert_eq!(
            sm.check_resume_watchdog(14_999, |_, _| {}),
            WatchdogStatus::WithinBudget { elapsed_ms: 4_999 }
        );
        assert_eq!(sm.state(), PowerState::Resuming(SleepTarget::S3));

        // At t = 15_000 (elapsed = 5_000 >= timeout), watchdog triggers recovery.
        let mut recovered_ids = [0u16; 6];
        let mut rec_len = 0usize;
        let status = sm.check_resume_watchdog(15_000, |dev, target| {
            assert_eq!(target, SleepTarget::S3);
            recovered_ids[rec_len] = dev.id;
            rec_len += 1;
        });

        assert_eq!(
            status,
            WatchdogStatus::Recovered {
                target: SleepTarget::S3,
                elapsed_ms: 5_000,
                stalled_device_id: Some(30),
                forced_resumed: 4,
            }
        );
        assert_eq!(sm.state(), PowerState::Working);
        // Remaining 4 devices recovered in reverse order: Storage (30), NetUsb (21, 20), Apps (10).
        assert_eq!(&recovered_ids[..rec_len], &[30, 21, 20, 10]);

        let tel = sm.telemetry();
        assert_eq!(tel.watchdog_timeouts, 1);
        assert_eq!(tel.watchdog_recoveries, 1);
        assert_eq!(tel.last_failed_device_id, Some(30));
    }

    #[test]
    fn custom_wake_mask_and_registry_validation() {
        let mut sm = PowerStateMachine::new();
        sm.register_device(SleepDevice::new(1, "ec", DeviceClass::Platform))
            .unwrap();
        assert_eq!(
            sm.register_device(SleepDevice::new(1, "dup", DeviceClass::Apps)),
            Err(SleepError::DuplicateDeviceId)
        );

        let custom = WakeSourceMask::from_source(WakeSource::UsbHid).with(WakeSource::LidOpen);
        assert!(custom.contains(WakeSource::UsbHid));
        assert!(custom.contains(WakeSource::LidOpen));
        assert!(!custom.contains(WakeSource::PowerButton));
        assert!(!custom.without(WakeSource::UsbHid).contains(WakeSource::UsbHid));

        sm.set_wake_mask(SleepTarget::S3, custom);
        sm.enter_sleep(SleepTarget::S3, 0, |_, _| Ok(()), |_, _| Ok(()))
            .unwrap();
        assert_eq!(
            sm.trigger_wake(WakeSource::PowerButton, 100),
            Err(SleepError::WakeSourceMasked(WakeSource::PowerButton))
        );
        assert_eq!(
            sm.trigger_wake(WakeSource::UsbHid, 200),
            Ok(SleepTarget::S3)
        );
    }
}
