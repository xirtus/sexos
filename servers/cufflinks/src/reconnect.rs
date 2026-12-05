// SPDX-License-Identifier: GPL-3.0-only
//! Bluetooth auto-reconnect scheduling & battery telemetry for bonded devices (`#![no_std]`, zero-heap).
//!
//! Tracks up to [`MAX_PAIRED_DEVICES`] (16) bonded peripherals with:
//! - Deterministic priority ordering: Audio headphones and HID devices reconnect first
//!   (`AudioHeadphones > Keyboard > Mouse > Gamepad > Other`).
//! - Exponential backoff (`1s -> 2s -> 4s -> 8s -> 15s -> 30s`) with a bounded retry
//!   cap ([`MAX_RETRIES`]) before transitioning to [`ReconnectState::Quiet`].
//! - Instant wake-on-lid-open reset (`on_wake`), clearing backoff counters and scheduling
//!   every disconnected paired device immediately.
//! - Per-device battery telemetry (`left_pct`, `right_pct`, `case_pct`) with low-battery
//!   alerts at `<= 15%` ([`LOW_BATTERY_PCT`]).
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via
//! `rustc --edition=2021 --test servers/cufflinks/src/reconnect.rs`.

#![cfg_attr(not(test), allow(dead_code))]

/// Maximum number of paired devices tracked simultaneously.
pub const MAX_PAIRED_DEVICES: usize = 16;

/// Exponential backoff schedule in milliseconds (ticks at 1 kHz).
pub const BACKOFF_MS: [u64; 6] = [1_000, 2_000, 4_000, 8_000, 15_000, 30_000];

/// Maximum number of backoff retries after an initial attempt before going quiet.
pub const MAX_RETRIES: u8 = 6;

/// Battery percentage threshold at or below which a low-battery alert is raised.
pub const LOW_BATTERY_PCT: u8 = 15;

/// Broad device class used for reconnect priority ordering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceClass {
    AudioHeadphones,
    Keyboard,
    Mouse,
    Gamepad,
    Other,
}

impl DeviceClass {
    /// Lower numeric value means higher reconnect priority (audio & HID first).
    pub const fn priority(self) -> u8 {
        match self {
            DeviceClass::AudioHeadphones => 0,
            DeviceClass::Keyboard => 1,
            DeviceClass::Mouse => 2,
            DeviceClass::Gamepad => 3,
            DeviceClass::Other => 4,
        }
    }

    /// True for audio and HID classes that deserve priority reconnect.
    pub const fn is_priority_class(self) -> bool {
        !matches!(self, DeviceClass::Other)
    }

    /// Human-readable label for boot/runtime logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            DeviceClass::AudioHeadphones => "audio",
            DeviceClass::Keyboard => "keyboard",
            DeviceClass::Mouse => "mouse",
            DeviceClass::Gamepad => "gamepad",
            DeviceClass::Other => "other",
        }
    }
}

/// Lifecycle state of a paired device's auto-reconnect state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconnectState {
    /// Device is currently connected.
    Connected,
    /// Disconnected and scheduled to attempt reconnection at `next_retry_at`.
    Waiting,
    /// Reconnection attempt is currently in flight.
    Connecting,
    /// Exhausted [`MAX_RETRIES`] without success; silent until wake or manual trigger.
    Quiet,
}

/// Per-device battery telemetry (supports split earbuds + charging case or single-cell).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryTelemetry {
    /// Left earbud (or primary/single battery) charge percentage `0..=100`.
    pub left_pct: Option<u8>,
    /// Right earbud charge percentage `0..=100`.
    pub right_pct: Option<u8>,
    /// Charging case percentage `0..=100`.
    pub case_pct: Option<u8>,
}

/// Which battery components of a device are currently at or below [`LOW_BATTERY_PCT`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LowBatteryAlert {
    pub left: bool,
    pub right: bool,
    pub case: bool,
}

impl LowBatteryAlert {
    pub const fn any(self) -> bool {
        self.left || self.right || self.case
    }
}

impl BatteryTelemetry {
    pub const EMPTY: Self = Self {
        left_pct: None,
        right_pct: None,
        case_pct: None,
    };

    /// Clamp a raw percentage to `0..=100`.
    #[inline]
    const fn clamp_pct(v: Option<u8>) -> Option<u8> {
        match v {
            Some(p) if p > 100 => Some(100),
            other => other,
        }
    }

    pub const fn new(left_pct: Option<u8>, right_pct: Option<u8>, case_pct: Option<u8>) -> Self {
        Self {
            left_pct: Self::clamp_pct(left_pct),
            right_pct: Self::clamp_pct(right_pct),
            case_pct: Self::clamp_pct(case_pct),
        }
    }

    /// Returns per-component low-battery flags (`<= LOW_BATTERY_PCT`).
    pub const fn low_alert(&self) -> LowBatteryAlert {
        LowBatteryAlert {
            left: matches!(self.left_pct, Some(p) if p <= LOW_BATTERY_PCT),
            right: matches!(self.right_pct, Some(p) if p <= LOW_BATTERY_PCT),
            case: matches!(self.case_pct, Some(p) if p <= LOW_BATTERY_PCT),
        }
    }

    /// True if any reported battery cell is at or below [`LOW_BATTERY_PCT`] (15%).
    pub const fn is_low(&self) -> bool {
        self.low_alert().any()
    }

    /// Minimum reported percentage across all present cells.
    pub fn min_pct(&self) -> Option<u8> {
        let mut min: Option<u8> = None;
        for pct in [self.left_pct, self.right_pct, self.case_pct].into_iter().flatten() {
            min = Some(match min {
                Some(cur) if cur < pct => cur,
                _ => pct,
            });
        }
        min
    }
}

/// Snapshot of a paired device due for a reconnect attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconnectCandidate {
    pub addr: [u8; 6],
    pub class: DeviceClass,
    pub failed_attempts: u8,
}

/// One slot in the fixed-size paired device table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairedEntry {
    pub addr: [u8; 6],
    pub class: DeviceClass,
    pub state: ReconnectState,
    pub failed_attempts: u8,
    pub next_retry_at: u64,
    pub last_seen_at: u64,
    pub battery: BatteryTelemetry,
}

/// Zero-heap Bluetooth auto-reconnect & battery telemetry manager (up to 16 paired devices).
pub struct ReconnectManager {
    entries: [Option<PairedEntry>; MAX_PAIRED_DEVICES],
    count: usize,
}

impl Default for ReconnectManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ReconnectManager {
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_PAIRED_DEVICES],
            count: 0,
        }
    }

    /// Number of paired devices currently tracked.
    pub const fn len(&self) -> usize {
        self.count
    }

    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Compute the backoff delay in ms for a given 1-based failed attempt count.
    /// Returns `None` once `failed_attempts > MAX_RETRIES`, signalling transition to `Quiet`.
    pub const fn backoff_delay_ms(failed_attempts: u8) -> Option<u64> {
        if failed_attempts == 0 {
            Some(0)
        } else if failed_attempts <= MAX_RETRIES {
            Some(BACKOFF_MS[(failed_attempts - 1) as usize])
        } else {
            None
        }
    }

    fn find_index(&self, addr: &[u8; 6]) -> Option<usize> {
        self.entries
            .iter()
            .position(|slot| matches!(slot, Some(e) if e.addr == *addr))
    }

    /// Look up a paired device entry by Bluetooth address.
    pub fn get(&self, addr: &[u8; 6]) -> Option<&PairedEntry> {
        self.find_index(addr).and_then(|idx| self.entries[idx].as_ref())
    }

    /// Register a paired device (or update its class if already registered).
    /// Returns `false` only if the 16-slot table is full and the address is new.
    pub fn register_paired(
        &mut self,
        addr: [u8; 6],
        class: DeviceClass,
        connected: bool,
        now_ms: u64,
    ) -> bool {
        if let Some(idx) = self.find_index(&addr) {
            if let Some(entry) = self.entries[idx].as_mut() {
                if class != DeviceClass::Other || entry.class == DeviceClass::Other {
                    entry.class = class;
                }
                if connected {
                    entry.state = ReconnectState::Connected;
                    entry.failed_attempts = 0;
                    entry.last_seen_at = now_ms;
                }
            }
            return true;
        }
        let Some(free) = self.entries.iter().position(|s| s.is_none()) else {
            return false;
        };
        self.entries[free] = Some(PairedEntry {
            addr,
            class,
            state: if connected {
                ReconnectState::Connected
            } else {
                ReconnectState::Waiting
            },
            failed_attempts: 0,
            next_retry_at: now_ms,
            last_seen_at: now_ms,
            battery: BatteryTelemetry::EMPTY,
        });
        self.count += 1;
        true
    }

    /// Update the known `DeviceClass` of an already-paired device (e.g., once inquiry/SDP reports it).
    pub fn set_class(&mut self, addr: &[u8; 6], class: DeviceClass) -> bool {
        if let Some(idx) = self.find_index(addr) {
            if let Some(entry) = self.entries[idx].as_mut() {
                if class != DeviceClass::Other {
                    entry.class = class;
                }
                return true;
            }
        }
        false
    }

    /// Remove a forgotten device from the manager.
    pub fn remove(&mut self, addr: &[u8; 6]) -> bool {
        if let Some(idx) = self.find_index(addr) {
            self.entries[idx] = None;
            self.count -= 1;
            return true;
        }
        false
    }

    /// Mark a paired device as connected, resetting its retry backoff.
    pub fn on_connected(&mut self, addr: [u8; 6], now_ms: u64) -> bool {
        let Some(idx) = self.find_index(&addr) else {
            return false;
        };
        if let Some(entry) = self.entries[idx].as_mut() {
            entry.state = ReconnectState::Connected;
            entry.failed_attempts = 0;
            entry.next_retry_at = now_ms;
            entry.last_seen_at = now_ms;
        }
        true
    }

    /// Handle a paired device disconnecting: schedule reconnect starting at the first backoff step.
    pub fn on_disconnect(&mut self, addr: [u8; 6], now_ms: u64) -> bool {
        let Some(idx) = self.find_index(&addr) else {
            return false;
        };
        if let Some(entry) = self.entries[idx].as_mut() {
            entry.state = ReconnectState::Waiting;
            entry.failed_attempts = 0;
            entry.next_retry_at = now_ms.saturating_add(BACKOFF_MS[0]);
            entry.last_seen_at = now_ms;
        }
        true
    }

    /// Record a failed reconnect attempt and advance exponential backoff (`1s->2s->4s->8s->15s->30s`),
    /// transitioning to [`ReconnectState::Quiet`] once [`MAX_RETRIES`] are exhausted.
    pub fn on_connect_failed(&mut self, addr: [u8; 6], now_ms: u64) -> Option<ReconnectState> {
        let idx = self.find_index(&addr)?;
        let entry = self.entries[idx].as_mut()?;
        entry.failed_attempts = entry.failed_attempts.saturating_add(1);
        match Self::backoff_delay_ms(entry.failed_attempts) {
            Some(delay) => {
                entry.state = ReconnectState::Waiting;
                entry.next_retry_at = now_ms.saturating_add(delay);
            }
            None => {
                entry.state = ReconnectState::Quiet;
                entry.next_retry_at = u64::MAX;
            }
        }
        Some(entry.state)
    }

    /// Instant wake-on-lid-open reset: clears backoff counters and schedules every
    /// disconnected or quiet paired device to reconnect immediately at `now_ms`.
    /// Returns the number of devices re-armed.
    pub fn on_wake(&mut self, now_ms: u64) -> usize {
        let mut armed = 0;
        for slot in self.entries.iter_mut() {
            if let Some(entry) = slot.as_mut() {
                if entry.state != ReconnectState::Connected {
                    entry.state = ReconnectState::Waiting;
                    entry.failed_attempts = 0;
                    entry.next_retry_at = now_ms;
                    armed += 1;
                }
            }
        }
        armed
    }

    /// Pick the highest-priority paired device whose backoff timer has expired at `now_ms`.
    /// Transitions the selected device to [`ReconnectState::Connecting`].
    ///
    /// Ordering:
    /// 1. `DeviceClass::priority` (`AudioHeadphones < Keyboard < Mouse < Gamepad < Other`)
    /// 2. Earliest `next_retry_at`
    /// 3. Lowest slot index (deterministic tie-break)
    pub fn next_due(&mut self, now_ms: u64) -> Option<ReconnectCandidate> {
        let mut best: Option<(usize, u8, u64)> = None;
        for (idx, slot) in self.entries.iter().enumerate() {
            let Some(entry) = slot else { continue };
            if entry.state != ReconnectState::Waiting || now_ms < entry.next_retry_at {
                continue;
            }
            let prio = entry.class.priority();
            let better = match best {
                None => true,
                Some((_, best_prio, best_at)) => {
                    prio < best_prio || (prio == best_prio && entry.next_retry_at < best_at)
                }
            };
            if better {
                best = Some((idx, prio, entry.next_retry_at));
            }
        }
        let (idx, _, _) = best?;
        let entry = self.entries[idx].as_mut()?;
        entry.state = ReconnectState::Connecting;
        Some(ReconnectCandidate {
            addr: entry.addr,
            class: entry.class,
            failed_attempts: entry.failed_attempts,
        })
    }

    /// Update per-device battery telemetry (`left_pct`, `right_pct`, `case_pct`).
    /// Returns `Some(is_low)` when the device exists (true if any reported cell is `<= 15%`).
    pub fn update_battery(
        &mut self,
        addr: [u8; 6],
        left_pct: Option<u8>,
        right_pct: Option<u8>,
        case_pct: Option<u8>,
    ) -> Option<bool> {
        let idx = self.find_index(&addr)?;
        let entry = self.entries[idx].as_mut()?;
        entry.battery = BatteryTelemetry::new(left_pct, right_pct, case_pct);
        Some(entry.battery.is_low())
    }

    /// Read battery telemetry for a paired device.
    pub fn battery(&self, addr: &[u8; 6]) -> Option<BatteryTelemetry> {
        self.get(addr).map(|e| e.battery)
    }

    /// True if any tracked paired device currently has a low-battery alert (`<= 15%`).
    pub fn has_low_battery(&self) -> bool {
        self.entries
            .iter()
            .flatten()
            .any(|e| e.battery.is_low())
    }

    /// Fill `out` with addresses of all paired devices currently triggering a low-battery alert.
    /// Returns the number of addresses written.
    pub fn low_battery_devices(&self, out: &mut [[u8; 6]]) -> usize {
        let mut n = 0;
        for entry in self.entries.iter().flatten() {
            if n >= out.len() {
                break;
            }
            if entry.battery.is_low() {
                out[n] = entry.addr;
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(b: u8) -> [u8; 6] {
        [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, b]
    }

    #[test]
    fn priority_orders_audio_and_hid_before_other() {
        let mut mgr = ReconnectManager::new();
        assert!(mgr.register_paired(addr(1), DeviceClass::Other, false, 100));
        assert!(mgr.register_paired(addr(2), DeviceClass::Gamepad, false, 100));
        assert!(mgr.register_paired(addr(3), DeviceClass::Mouse, false, 100));
        assert!(mgr.register_paired(addr(4), DeviceClass::Keyboard, false, 100));
        assert!(mgr.register_paired(addr(5), DeviceClass::AudioHeadphones, false, 100));

        let order = [
            mgr.next_due(100).unwrap().class,
            mgr.next_due(100).unwrap().class,
            mgr.next_due(100).unwrap().class,
            mgr.next_due(100).unwrap().class,
            mgr.next_due(100).unwrap().class,
        ];
        assert_eq!(
            order,
            [
                DeviceClass::AudioHeadphones,
                DeviceClass::Keyboard,
                DeviceClass::Mouse,
                DeviceClass::Gamepad,
                DeviceClass::Other,
            ]
        );
        assert!(mgr.next_due(100).is_none());
    }

    #[test]
    fn exponential_backoff_schedule_then_quiet() {
        let mut mgr = ReconnectManager::new();
        let a = addr(0x10);
        assert!(mgr.register_paired(a, DeviceClass::AudioHeadphones, false, 0));

        // Initial instant attempt at t=0.
        let mut now = 0u64;
        assert_eq!(mgr.next_due(now).unwrap().addr, a);

        // Expected backoff delays after each failure: 1s, 2s, 4s, 8s, 15s, 30s.
        let expected_delays = [1_000u64, 2_000, 4_000, 8_000, 15_000, 30_000];
        for delay in expected_delays {
            let st = mgr.on_connect_failed(a, now).unwrap();
            assert_eq!(st, ReconnectState::Waiting);
            // Not due 1ms early.
            assert!(mgr.next_due(now + delay - 1).is_none());
            // Due exactly at now + delay.
            now += delay;
            assert_eq!(mgr.next_due(now).unwrap().addr, a);
        }

        // Next failure exhausts MAX_RETRIES and transitions to Quiet.
        let st = mgr.on_connect_failed(a, now).unwrap();
        assert_eq!(st, ReconnectState::Quiet);
        assert!(mgr.next_due(now + 1_000_000).is_none());
    }

    #[test]
    fn wake_on_lid_open_resets_quiet_and_backoff_immediately() {
        let mut mgr = ReconnectManager::new();
        let pods = addr(0x21);
        let kbd = addr(0x22);
        let mouse = addr(0x23);

        mgr.register_paired(pods, DeviceClass::AudioHeadphones, false, 0);
        mgr.register_paired(kbd, DeviceClass::Keyboard, true, 0);
        mgr.register_paired(mouse, DeviceClass::Mouse, false, 0);

        // Drive pods all the way into Quiet.
        for _ in 0..=MAX_RETRIES {
            let _ = mgr.on_connect_failed(pods, 5_000);
        }
        assert_eq!(mgr.get(&pods).unwrap().state, ReconnectState::Quiet);
        // Put mouse mid-backoff.
        let _ = mgr.on_connect_failed(mouse, 5_000);
        assert_eq!(mgr.get(&mouse).unwrap().state, ReconnectState::Waiting);

        // Lid opens at t = 10_000: pods (Quiet) and mouse (Waiting) are armed immediately;
        // kbd (Connected) stays Connected.
        let armed = mgr.on_wake(10_000);
        assert_eq!(armed, 2);
        assert_eq!(mgr.get(&kbd).unwrap().state, ReconnectState::Connected);
        assert_eq!(mgr.get(&pods).unwrap().failed_attempts, 0);
        assert_eq!(mgr.get(&mouse).unwrap().failed_attempts, 0);

        // AudioHeadphones comes before Mouse immediately at t = 10_000.
        assert_eq!(mgr.next_due(10_000).unwrap().addr, pods);
        assert_eq!(mgr.next_due(10_000).unwrap().addr, mouse);
        assert!(mgr.next_due(10_000).is_none());
    }

    #[test]
    fn battery_telemetry_and_low_battery_alerts() {
        let mut mgr = ReconnectManager::new();
        let pods = addr(0x31);
        let kbd = addr(0x32);
        mgr.register_paired(pods, DeviceClass::AudioHeadphones, true, 0);
        mgr.register_paired(kbd, DeviceClass::Keyboard, true, 0);

        // Healthy levels (> 15%).
        assert_eq!(mgr.update_battery(pods, Some(85), Some(80), Some(60)), Some(false));
        assert_eq!(mgr.update_battery(kbd, Some(42), None, None), Some(false));
        assert!(!mgr.has_low_battery());
        assert_eq!(mgr.battery(&pods).unwrap().min_pct(), Some(60));

        // Left bud hits exactly 15% -> low-battery alert triggers.
        assert_eq!(mgr.update_battery(pods, Some(15), Some(50), Some(70)), Some(true));
        let alert = mgr.battery(&pods).unwrap().low_alert();
        assert!(alert.left && !alert.right && !alert.case && alert.any());
        assert!(mgr.has_low_battery());

        // Case drops to 10%, clamping > 100% inputs cleanly.
        assert_eq!(mgr.update_battery(pods, Some(120), Some(99), Some(10)), Some(true));
        let bat = mgr.battery(&pods).unwrap();
        assert_eq!(bat.left_pct, Some(100));
        assert_eq!(bat.min_pct(), Some(10));
        assert!(bat.low_alert().case);

        let mut low = [[0u8; 6]; 4];
        let n = mgr.low_battery_devices(&mut low);
        assert_eq!(n, 1);
        assert_eq!(low[0], pods);
    }

    #[test]
    fn capacity_caps_at_16_and_supports_forget() {
        let mut mgr = ReconnectManager::new();
        for i in 0..MAX_PAIRED_DEVICES {
            assert!(mgr.register_paired(addr(i as u8), DeviceClass::Other, false, 0));
        }
        assert_eq!(mgr.len(), MAX_PAIRED_DEVICES);
        // 17th unique device is rejected without panic or allocation.
        assert!(!mgr.register_paired(addr(99), DeviceClass::AudioHeadphones, false, 0));
        // Forgetting one frees a slot.
        assert!(mgr.remove(&addr(3)));
        assert_eq!(mgr.len(), MAX_PAIRED_DEVICES - 1);
        assert!(mgr.register_paired(addr(99), DeviceClass::AudioHeadphones, false, 0));
        assert_eq!(mgr.len(), MAX_PAIRED_DEVICES);
    }

    #[test]
    fn disconnect_schedules_first_backoff_and_connected_resets() {
        let mut mgr = ReconnectManager::new();
        let a = addr(0x44);
        mgr.register_paired(a, DeviceClass::Keyboard, true, 100);
        assert!(mgr.next_due(100).is_none());

        assert!(mgr.on_disconnect(a, 500));
        assert!(mgr.next_due(1_499).is_none());
        assert_eq!(mgr.next_due(1_500).unwrap().addr, a);

        assert!(mgr.on_connected(a, 1_600));
        assert_eq!(mgr.get(&a).unwrap().state, ReconnectState::Connected);
        assert_eq!(mgr.get(&a).unwrap().failed_attempts, 0);
    }
}
