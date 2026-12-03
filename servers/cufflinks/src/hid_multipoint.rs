// SPDX-License-Identifier: GPL-3.0-only
//! Seamless 2-host Bluetooth Multipoint audio & HID focus arbiter and GATT
//! Battery Service (BAS) telemetry with low-battery alert hysteresis (`#![no_std]`, zero-heap).
//!
//! Implements:
//! - [`MultipointArbiter`] managing 2 concurrent hosts ([`HostSlot::Primary`], [`HostSlot::Secondary`]):
//!   - **Audio priority**: `VoiceCallActive > VoiceCallIncoming > MediaPlaying > Idle`.
//!   - **Glitch-free call-over-media preemption**: pauses/suspends the active media host,
//!     records it as the return target, enforces a short mute/drain guard window
//!     ([`HANDOFF_GUARD_MS`]), and switches audio focus to the calling host.
//!   - **Automatic return handoff**: when the voice call ends, seamlessly resumes the
//!     previously preempted media host.
//!   - **HID focus arbitration**: switches keyboard/pointer focus between hosts while
//!     emitting a key-release guard (`release_all_keys`) so held keys never stick on the
//!     previous host.
//! - **GATT Battery Service (BAS, UUID `0x180F` / `0x2A19`)**:
//!   - Tracks per-component charge (`LeftEarbud`, `RightEarbud`, `ChargingCase`,
//!     `Keyboard`, `Mouse`) clamped to `0..=100%`.
//!   - Low-battery alert hysteresis: raises alert at `<= 15%` ([`LOW_BATTERY_ENTER_PCT`])
//!     when not charging, and clears only once charge recovers to `>= 20%`
//!     ([`LOW_BATTERY_EXIT_PCT`]) to prevent flapping on noisy voltage readings.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via:
//! `rustc --edition=2021 --test servers/cufflinks/src/hid_multipoint.rs`

#![cfg_attr(not(test), allow(dead_code))]

/// Maximum concurrent hosts supported by 2-host Bluetooth Multipoint.
pub const MAX_MULTIPOINT_HOSTS: usize = 2;

/// Short crossfade / ring-drain guard window (ms) to prevent audible clicks on handoff.
pub const HANDOFF_GUARD_MS: u64 = 20;

/// GATT Battery Service (BAS) UUID (`0x180F`) and Battery Level Characteristic (`0x2A19`).
pub const GATT_UUID_BATTERY_SERVICE: u16 = 0x180F;
pub const GATT_UUID_BATTERY_LEVEL: u16 = 0x2A19;

/// Low-battery alert enter threshold (`<= 15%`).
pub const LOW_BATTERY_ENTER_PCT: u8 = 15;

/// Low-battery alert exit (hysteresis recovery) threshold (`>= 20%`).
pub const LOW_BATTERY_EXIT_PCT: u8 = 20;

/// Critical battery threshold (`<= 5%`).
pub const CRITICAL_BATTERY_PCT: u8 = 5;

/// One of the two connected Multipoint host slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostSlot {
    Primary = 0,
    Secondary = 1,
}

impl HostSlot {
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Return the other multipoint host slot.
    #[inline]
    pub const fn other(self) -> Self {
        match self {
            HostSlot::Primary => HostSlot::Secondary,
            HostSlot::Secondary => HostSlot::Primary,
        }
    }
}

/// Current audio stream activity on a multipoint host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioActivity {
    Idle,
    MediaPausedByHandoff,
    MediaPlaying,
    VoiceCallIncoming,
    VoiceCallActive,
}

impl AudioActivity {
    /// Higher numeric value wins audio focus.
    pub const fn priority(self) -> u8 {
        match self {
            AudioActivity::Idle | AudioActivity::MediaPausedByHandoff => 0,
            AudioActivity::MediaPlaying => 1,
            AudioActivity::VoiceCallIncoming => 2,
            AudioActivity::VoiceCallActive => 3,
        }
    }

    pub const fn is_voice(self) -> bool {
        matches!(
            self,
            AudioActivity::VoiceCallIncoming | AudioActivity::VoiceCallActive
        )
    }
}

/// State of a single connected host in the 2-host Multipoint table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostLink {
    pub addr: [u8; 6],
    pub handle: u16,
    pub connected: bool,
    pub audio: AudioActivity,
    pub codec_suspended: bool,
    pub last_activity_ms: u64,
}

impl HostLink {
    const EMPTY: Self = Self {
        addr: [0; 6],
        handle: 0,
        connected: false,
        audio: AudioActivity::Idle,
        codec_suspended: false,
        last_activity_ms: 0,
    };
}

/// Action emitted by [`MultipointArbiter`] to execute a glitch-free audio handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HandoffPlan {
    /// Host whose media stream should be paused/suspended before switching (if any).
    pub pause_host: Option<HostSlot>,
    /// Host whose media stream should be resumed (return handoff after a call ends).
    pub resume_host: Option<HostSlot>,
    /// Host that now holds active audio focus.
    pub active_audio_host: Option<HostSlot>,
    /// Guard/crossfade window in ms before unmuting the new host (0 if no switch).
    pub guard_ms: u64,
}

impl HandoffPlan {
    const NONE: Self = Self {
        pause_host: None,
        resume_host: None,
        active_audio_host: None,
        guard_ms: 0,
    };
}

/// Action emitted when HID focus switches between hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidFocusSwitch {
    /// Previously focused host that must receive an all-keys-up report.
    pub release_keys_on: Option<HostSlot>,
    /// Newly focused HID host.
    pub active_hid_host: Option<HostSlot>,
}

/// Individual battery-bearing peripheral component reported via GATT BAS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryComponent {
    LeftEarbud = 0,
    RightEarbud = 1,
    ChargingCase = 2,
    Keyboard = 3,
    Mouse = 4,
}

/// Number of tracked GATT BAS battery components.
pub const BATTERY_COMPONENT_COUNT: usize = 5;

/// Alert edge transition returned on a GATT BAS battery level update.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryAlertTransition {
    None,
    Raised,
    Cleared,
}

/// Per-component GATT Battery Service state with alert hysteresis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryState {
    pub level_pct: Option<u8>,
    pub charging: bool,
    pub low_alert_active: bool,
    pub last_updated_ms: u64,
}

impl BatteryState {
    const EMPTY: Self = Self {
        level_pct: None,
        charging: false,
        low_alert_active: false,
        last_updated_ms: 0,
    };

    /// True if battery is at or below [`CRITICAL_BATTERY_PCT`] (5%) and not charging.
    pub const fn is_critical(&self) -> bool {
        matches!(self.level_pct, Some(p) if p <= CRITICAL_BATTERY_PCT && !self.charging)
    }
}

/// Seamless 2-host Bluetooth Multipoint audio & HID focus arbiter + GATT BAS tracker.
pub struct MultipointArbiter {
    hosts: [HostLink; MAX_MULTIPOINT_HOSTS],
    audio_focus: Option<HostSlot>,
    preempted_media_host: Option<HostSlot>,
    hid_focus: Option<HostSlot>,
    handoff_guard_until_ms: u64,
    batteries: [BatteryState; BATTERY_COMPONENT_COUNT],
}

impl MultipointArbiter {
    /// Create a new arbiter with no connected hosts and empty battery telemetry.
    pub const fn new() -> Self {
        Self {
            hosts: [HostLink::EMPTY; MAX_MULTIPOINT_HOSTS],
            audio_focus: None,
            preempted_media_host: None,
            hid_focus: None,
            handoff_guard_until_ms: 0,
            batteries: [BatteryState::EMPTY; BATTERY_COMPONENT_COUNT],
        }
    }

    /// Look up a host slot by address.
    pub fn slot_for_addr(&self, addr: &[u8; 6]) -> Option<HostSlot> {
        if self.hosts[0].connected && &self.hosts[0].addr == addr {
            Some(HostSlot::Primary)
        } else if self.hosts[1].connected && &self.hosts[1].addr == addr {
            Some(HostSlot::Secondary)
        } else {
            None
        }
    }

    /// Look up a host slot by HCI connection handle.
    pub fn slot_for_handle(&self, handle: u16) -> Option<HostSlot> {
        if self.hosts[0].connected && self.hosts[0].handle == handle {
            Some(HostSlot::Primary)
        } else if self.hosts[1].connected && self.hosts[1].handle == handle {
            Some(HostSlot::Secondary)
        } else {
            None
        }
    }

    /// Read host link state for `slot`.
    pub const fn host(&self, slot: HostSlot) -> &HostLink {
        &self.hosts[slot.index()]
    }

    /// Currently active audio focus host.
    pub const fn audio_focus(&self) -> Option<HostSlot> {
        self.audio_focus
    }

    /// Currently active HID focus host.
    pub const fn hid_focus(&self) -> Option<HostSlot> {
        self.hid_focus
    }

    /// True while within the glitch-prevention guard window after an audio switch.
    pub const fn in_handoff_guard(&self, now_ms: u64) -> bool {
        now_ms < self.handoff_guard_until_ms
    }

    /// Register a newly connected host into the first available slot (or update existing).
    pub fn on_host_connected(
        &mut self,
        addr: [u8; 6],
        handle: u16,
        now_ms: u64,
    ) -> Option<HostSlot> {
        let slot = if let Some(existing) = self.slot_for_addr(&addr) {
            existing
        } else if !self.hosts[0].connected {
            HostSlot::Primary
        } else if !self.hosts[1].connected {
            HostSlot::Secondary
        } else {
            return None;
        };

        self.hosts[slot.index()] = HostLink {
            addr,
            handle,
            connected: true,
            audio: AudioActivity::Idle,
            codec_suspended: false,
            last_activity_ms: now_ms,
        };

        if self.hid_focus.is_none() {
            self.hid_focus = Some(slot);
        }
        Some(slot)
    }

    /// Handle a host disconnection, failing over audio and HID focus cleanly if needed.
    pub fn on_host_disconnected(
        &mut self,
        slot: HostSlot,
        now_ms: u64,
    ) -> (HandoffPlan, HidFocusSwitch) {
        let idx = slot.index();
        let other = slot.other();
        self.hosts[idx] = HostLink::EMPTY;

        if self.preempted_media_host == Some(slot) {
            self.preempted_media_host = None;
        }

        let mut plan = HandoffPlan {
            active_audio_host: self.audio_focus,
            ..HandoffPlan::NONE
        };

        if self.audio_focus == Some(slot) {
            if self.hosts[other.index()].connected
                && (self.hosts[other.index()].audio.priority() > 0
                    || self.hosts[other.index()].audio == AudioActivity::MediaPausedByHandoff)
            {
                let resumed =
                    self.hosts[other.index()].audio == AudioActivity::MediaPausedByHandoff;
                if resumed {
                    self.hosts[other.index()].audio = AudioActivity::MediaPlaying;
                    self.hosts[other.index()].codec_suspended = false;
                }
                self.audio_focus = Some(other);
                self.handoff_guard_until_ms = now_ms.saturating_add(HANDOFF_GUARD_MS);
                plan = HandoffPlan {
                    pause_host: None,
                    resume_host: if resumed { Some(other) } else { None },
                    active_audio_host: Some(other),
                    guard_ms: HANDOFF_GUARD_MS,
                };
            } else {
                self.audio_focus = None;
                plan.active_audio_host = None;
            }
        }

        let mut hid_switch = HidFocusSwitch {
            release_keys_on: None,
            active_hid_host: self.hid_focus,
        };
        if self.hid_focus == Some(slot) {
            let next_hid = if self.hosts[other.index()].connected {
                Some(other)
            } else {
                None
            };
            self.hid_focus = next_hid;
            hid_switch = HidFocusSwitch {
                release_keys_on: Some(slot),
                active_hid_host: next_hid,
            };
        }

        (plan, hid_switch)
    }

    /// Update audio activity for `slot` and arbitrate Multipoint focus.
    ///
    /// - Voice call (`VoiceCallIncoming` / `VoiceCallActive`) preempts `MediaPlaying` on
    ///   the other host, pausing it cleanly and saving it for return handoff.
    /// - Ending a voice call automatically resumes the preempted media host.
    /// - Starting media on the secondary host while the primary is in a voice call is
    ///   held suspended without disrupting the active call.
    pub fn on_audio_activity(
        &mut self,
        slot: HostSlot,
        activity: AudioActivity,
        now_ms: u64,
    ) -> HandoffPlan {
        let idx = slot.index();
        if !self.hosts[idx].connected {
            return HandoffPlan {
                active_audio_host: self.audio_focus,
                ..HandoffPlan::NONE
            };
        }

        let other = slot.other();
        let prev_activity = self.hosts[idx].audio;
        self.hosts[idx].last_activity_ms = now_ms;

        // Case 1: New activity is a voice call (incoming or active).
        if activity.is_voice() {
            self.hosts[idx].audio = activity;
            self.hosts[idx].codec_suspended = false;

            match self.audio_focus {
                Some(cur) if cur == slot => {
                    return HandoffPlan {
                        active_audio_host: Some(slot),
                        ..HandoffPlan::NONE
                    };
                }
                Some(cur) => {
                    let cur_act = self.hosts[cur.index()].audio;
                    if cur_act.priority() > activity.priority() {
                        // Other host already has a higher-priority active call; keep focus there.
                        return HandoffPlan {
                            active_audio_host: Some(cur),
                            ..HandoffPlan::NONE
                        };
                    }
                    // Preempt the other host's media (or lower-priority state).
                    let paused = if cur_act == AudioActivity::MediaPlaying {
                        self.hosts[cur.index()].audio = AudioActivity::MediaPausedByHandoff;
                        self.hosts[cur.index()].codec_suspended = true;
                        self.preempted_media_host = Some(cur);
                        Some(cur)
                    } else {
                        None
                    };
                    self.audio_focus = Some(slot);
                    self.handoff_guard_until_ms = now_ms.saturating_add(HANDOFF_GUARD_MS);
                    return HandoffPlan {
                        pause_host: paused,
                        resume_host: None,
                        active_audio_host: Some(slot),
                        guard_ms: HANDOFF_GUARD_MS,
                    };
                }
                None => {
                    self.audio_focus = Some(slot);
                    return HandoffPlan {
                        pause_host: None,
                        resume_host: None,
                        active_audio_host: Some(slot),
                        guard_ms: 0,
                    };
                }
            }
        }

        // Case 2: Media playback requested.
        if activity == AudioActivity::MediaPlaying {
            // Do not preempt an active or incoming voice call on the other host.
            if self.audio_focus == Some(other) && self.hosts[other.index()].audio.is_voice() {
                self.hosts[idx].audio = AudioActivity::MediaPausedByHandoff;
                self.hosts[idx].codec_suspended = true;
                self.preempted_media_host = Some(slot);
                return HandoffPlan {
                    pause_host: Some(slot),
                    resume_host: None,
                    active_audio_host: Some(other),
                    guard_ms: 0,
                };
            }

            self.hosts[idx].audio = AudioActivity::MediaPlaying;
            self.hosts[idx].codec_suspended = false;

            if self.audio_focus == Some(other)
                && self.hosts[other.index()].audio == AudioActivity::MediaPlaying
            {
                // Clean media-to-media handoff: pause previous host, switch to new host.
                self.hosts[other.index()].audio = AudioActivity::MediaPausedByHandoff;
                self.hosts[other.index()].codec_suspended = true;
                self.audio_focus = Some(slot);
                self.handoff_guard_until_ms = now_ms.saturating_add(HANDOFF_GUARD_MS);
                return HandoffPlan {
                    pause_host: Some(other),
                    resume_host: None,
                    active_audio_host: Some(slot),
                    guard_ms: HANDOFF_GUARD_MS,
                };
            }

            self.audio_focus = Some(slot);
            return HandoffPlan {
                pause_host: None,
                resume_host: None,
                active_audio_host: Some(slot),
                guard_ms: 0,
            };
        }

        // Case 3: Host went Idle (e.g., call ended or media stopped).
        self.hosts[idx].audio = AudioActivity::Idle;
        self.hosts[idx].codec_suspended = false;
        if self.preempted_media_host == Some(slot) {
            self.preempted_media_host = None;
        }

        if self.audio_focus == Some(slot) {
            // If a voice call just ended and the other host was preempted from media, resume it!
            if prev_activity.is_voice() {
                if let Some(prev_media) = self.preempted_media_host.take() {
                    if self.hosts[prev_media.index()].connected
                        && self.hosts[prev_media.index()].audio
                            == AudioActivity::MediaPausedByHandoff
                    {
                        self.hosts[prev_media.index()].audio = AudioActivity::MediaPlaying;
                        self.hosts[prev_media.index()].codec_suspended = false;
                        self.audio_focus = Some(prev_media);
                        self.handoff_guard_until_ms = now_ms.saturating_add(HANDOFF_GUARD_MS);
                        return HandoffPlan {
                            pause_host: None,
                            resume_host: Some(prev_media),
                            active_audio_host: Some(prev_media),
                            guard_ms: HANDOFF_GUARD_MS,
                        };
                    }
                }
            }

            // Otherwise fall back to the other host if it is actively streaming.
            if self.hosts[other.index()].connected && self.hosts[other.index()].audio.priority() > 0
            {
                self.audio_focus = Some(other);
                self.handoff_guard_until_ms = now_ms.saturating_add(HANDOFF_GUARD_MS);
                return HandoffPlan {
                    pause_host: None,
                    resume_host: None,
                    active_audio_host: Some(other),
                    guard_ms: HANDOFF_GUARD_MS,
                };
            }

            self.audio_focus = None;
        }

        HandoffPlan {
            active_audio_host: self.audio_focus,
            ..HandoffPlan::NONE
        }
    }

    /// Switch HID keyboard/pointer focus to `target`, emitting a key-release guard
    /// for the previously focused host so modifiers/keys cannot get stuck.
    pub fn switch_hid_focus(&mut self, target: HostSlot, now_ms: u64) -> Option<HidFocusSwitch> {
        if !self.hosts[target.index()].connected {
            return None;
        }
        self.hosts[target.index()].last_activity_ms = now_ms;
        if self.hid_focus == Some(target) {
            return Some(HidFocusSwitch {
                release_keys_on: None,
                active_hid_host: Some(target),
            });
        }
        let prev = self.hid_focus;
        self.hid_focus = Some(target);
        Some(HidFocusSwitch {
            release_keys_on: prev,
            active_hid_host: Some(target),
        })
    }

    // ---------------------------------------------------------------------
    // GATT Battery Service (BAS) telemetry with alert hysteresis
    // ---------------------------------------------------------------------

    /// Update a GATT BAS (`0x2A19`) battery level for `component`.
    ///
    /// Applies hysteresis to low-battery alerts:
    /// - Enters low-battery alert when `level_pct <= 15` and `!charging`.
    /// - Stays in alert across `16..=19` (hysteresis deadband) to prevent flapping.
    /// - Clears alert when `level_pct >= 20` (or when `charging && level_pct >= 20`).
    pub fn update_battery(
        &mut self,
        component: BatteryComponent,
        raw_level_pct: u8,
        charging: bool,
        now_ms: u64,
    ) -> BatteryAlertTransition {
        let level = if raw_level_pct > 100 { 100 } else { raw_level_pct };
        let entry = &mut self.batteries[component as usize];
        let was_active = entry.low_alert_active;

        entry.level_pct = Some(level);
        entry.charging = charging;
        entry.last_updated_ms = now_ms;

        if !was_active {
            if !charging && level <= LOW_BATTERY_ENTER_PCT {
                entry.low_alert_active = true;
                return BatteryAlertTransition::Raised;
            }
        } else if level >= LOW_BATTERY_EXIT_PCT {
            entry.low_alert_active = false;
            return BatteryAlertTransition::Cleared;
        }

        BatteryAlertTransition::None
    }

    /// Inspect current GATT BAS state for a specific peripheral component.
    pub const fn battery(&self, component: BatteryComponent) -> &BatteryState {
        &self.batteries[component as usize]
    }

    /// True if any tracked earbud, case, keyboard, or mouse currently has an active low-battery alert.
    pub fn any_low_battery_alert(&self) -> bool {
        self.batteries.iter().any(|b| b.low_alert_active)
    }

    /// Lowest reported battery percentage across all tracked components.
    pub fn min_battery_pct(&self) -> Option<u8> {
        let mut min: Option<u8> = None;
        for b in self.batteries.iter() {
            if let Some(p) = b.level_pct {
                min = Some(match min {
                    Some(cur) if cur < p => cur,
                    _ => p,
                });
            }
        }
        min
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_LAPTOP: [u8; 6] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
    const HOST_PHONE: [u8; 6] = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60];

    #[test]
    fn multipoint_call_preempts_media_and_resumes_on_return() {
        let mut arb = MultipointArbiter::new();
        let laptop = arb.on_host_connected(HOST_LAPTOP, 0x0040, 100).unwrap();
        let phone = arb.on_host_connected(HOST_PHONE, 0x0041, 110).unwrap();
        assert_eq!(laptop, HostSlot::Primary);
        assert_eq!(phone, HostSlot::Secondary);

        // Laptop starts playing media.
        let p1 = arb.on_audio_activity(laptop, AudioActivity::MediaPlaying, 200);
        assert_eq!(p1.active_audio_host, Some(HostSlot::Primary));
        assert_eq!(p1.pause_host, None);
        assert_eq!(arb.audio_focus(), Some(HostSlot::Primary));

        // Phone receives an incoming voice call -> preempts laptop media cleanly with guard window.
        let p2 = arb.on_audio_activity(phone, AudioActivity::VoiceCallIncoming, 500);
        assert_eq!(p2.pause_host, Some(HostSlot::Primary));
        assert_eq!(p2.active_audio_host, Some(HostSlot::Secondary));
        assert_eq!(p2.guard_ms, HANDOFF_GUARD_MS);
        assert!(arb.in_handoff_guard(510));
        assert!(!arb.in_handoff_guard(520));
        assert_eq!(arb.host(laptop).audio, AudioActivity::MediaPausedByHandoff);
        assert!(arb.host(laptop).codec_suspended);

        // User answers the call on the phone -> stays on phone without re-triggering pause.
        let p3 = arb.on_audio_activity(phone, AudioActivity::VoiceCallActive, 600);
        assert_eq!(p3.active_audio_host, Some(HostSlot::Secondary));
        assert_eq!(p3.pause_host, None);

        // Call ends -> seamlessly resumes laptop media with return handoff.
        let p4 = arb.on_audio_activity(phone, AudioActivity::Idle, 5_000);
        assert_eq!(p4.resume_host, Some(HostSlot::Primary));
        assert_eq!(p4.active_audio_host, Some(HostSlot::Primary));
        assert_eq!(p4.guard_ms, HANDOFF_GUARD_MS);
        assert_eq!(arb.audio_focus(), Some(HostSlot::Primary));
        assert_eq!(arb.host(laptop).audio, AudioActivity::MediaPlaying);
        assert!(!arb.host(laptop).codec_suspended);
    }

    #[test]
    fn media_cannot_preempt_active_voice_call() {
        let mut arb = MultipointArbiter::new();
        let laptop = arb.on_host_connected(HOST_LAPTOP, 0x0040, 100).unwrap();
        let phone = arb.on_host_connected(HOST_PHONE, 0x0041, 110).unwrap();

        arb.on_audio_activity(phone, AudioActivity::VoiceCallActive, 200);
        assert_eq!(arb.audio_focus(), Some(phone));

        // Laptop tries to start media during active phone call -> laptop is paused, phone keeps focus.
        let plan = arb.on_audio_activity(laptop, AudioActivity::MediaPlaying, 300);
        assert_eq!(plan.active_audio_host, Some(phone));
        assert_eq!(plan.pause_host, Some(laptop));
        assert_eq!(arb.host(laptop).audio, AudioActivity::MediaPausedByHandoff);

        // When phone call ends, laptop media automatically resumes.
        let ret = arb.on_audio_activity(phone, AudioActivity::Idle, 1_000);
        assert_eq!(ret.resume_host, Some(laptop));
        assert_eq!(ret.active_audio_host, Some(laptop));
    }

    #[test]
    fn hid_focus_switch_and_disconnect_failover() {
        let mut arb = MultipointArbiter::new();
        let laptop = arb.on_host_connected(HOST_LAPTOP, 0x0040, 100).unwrap();
        let phone = arb.on_host_connected(HOST_PHONE, 0x0041, 110).unwrap();
        assert_eq!(arb.hid_focus(), Some(laptop));

        // Switching HID focus to phone emits release_keys_on(laptop) to avoid stuck keys.
        let sw = arb.switch_hid_focus(phone, 200).unwrap();
        assert_eq!(sw.release_keys_on, Some(laptop));
        assert_eq!(sw.active_hid_host, Some(phone));
        assert_eq!(arb.hid_focus(), Some(phone));

        // Start laptop media, preempt with phone call, then abruptly disconnect phone.
        arb.on_audio_activity(laptop, AudioActivity::MediaPlaying, 300);
        arb.on_audio_activity(phone, AudioActivity::VoiceCallActive, 400);
        let (audio_plan, hid_failover) = arb.on_host_disconnected(phone, 500);
        assert_eq!(audio_plan.resume_host, Some(laptop));
        assert_eq!(audio_plan.active_audio_host, Some(laptop));
        assert_eq!(hid_failover.release_keys_on, Some(phone));
        assert_eq!(hid_failover.active_hid_host, Some(laptop));
    }

    #[test]
    fn gatt_battery_service_hysteresis_and_multi_component_tracking() {
        let mut arb = MultipointArbiter::new();

        // Normal charge levels do not trigger alerts.
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 80, false, 100),
            BatteryAlertTransition::None
        );
        assert_eq!(
            arb.update_battery(BatteryComponent::RightEarbud, 75, false, 100),
            BatteryAlertTransition::None
        );
        assert_eq!(
            arb.update_battery(BatteryComponent::ChargingCase, 100, true, 100),
            BatteryAlertTransition::None
        );
        assert_eq!(
            arb.update_battery(BatteryComponent::Keyboard, 50, false, 100),
            BatteryAlertTransition::None
        );
        assert!(!arb.any_low_battery_alert());
        assert_eq!(arb.min_battery_pct(), Some(50));

        // Drop left earbud to 15% -> alert raises once.
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 15, false, 200),
            BatteryAlertTransition::Raised
        );
        assert!(arb.battery(BatteryComponent::LeftEarbud).low_alert_active);
        assert!(arb.any_low_battery_alert());

        // Further drop to 14% or noisy bounce to 16%..=19% stays active without re-raising or clearing.
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 14, false, 250),
            BatteryAlertTransition::None
        );
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 17, false, 300),
            BatteryAlertTransition::None
        );
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 19, true, 350),
            BatteryAlertTransition::None
        );
        assert!(arb.battery(BatteryComponent::LeftEarbud).low_alert_active);

        // Reaching 20% crosses the hysteresis exit threshold and clears cleanly.
        assert_eq!(
            arb.update_battery(BatteryComponent::LeftEarbud, 20, true, 400),
            BatteryAlertTransition::Cleared
        );
        assert!(!arb.battery(BatteryComponent::LeftEarbud).low_alert_active);
        assert!(!arb.any_low_battery_alert());

        // Values > 100% clamp cleanly; critical threshold checked at <= 5% when not charging.
        arb.update_battery(BatteryComponent::Keyboard, 120, false, 450);
        assert_eq!(arb.battery(BatteryComponent::Keyboard).level_pct, Some(100));
        arb.update_battery(BatteryComponent::Keyboard, 5, false, 500);
        assert!(arb.battery(BatteryComponent::Keyboard).is_critical());
        arb.update_battery(BatteryComponent::Keyboard, 5, true, 510);
        assert!(!arb.battery(BatteryComponent::Keyboard).is_critical());
    }
}
