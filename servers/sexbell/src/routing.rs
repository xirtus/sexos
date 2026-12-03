// SPDX-License-Identifier: GPL-3.0-only
//! Automatic audio output failover and per-device volume/mute router for SexBell.
//!
//! Zero-heap, `#![no_std]`-compatible, and host-testable (`rustc --test`).
//!
//! Priority order (highest to lowest):
//! `BluetoothHeadphones > UsbDac > HeadphoneJack > HdmiAudio > InternalSpeakers`.
//!
//! Features:
//! - Deterministic automatic failover on plug/unplug events.
//! - Manual user-override pinning that automatically clears if the pinned device unplugs.
//! - Per-device remembered volume (`0..=100`) and mute state restored on route switch.
//! - Glitch-free route-switch fade flag and linear fade-in ramp (`ROUTE_FADE_FRAMES`).

/// Number of output device classes tracked by [`AudioRouter`].
pub const OUTPUT_COUNT: usize = 5;

/// Default volume percentage for newly seen output devices.
pub const DEFAULT_VOLUME: u8 = 100;

/// Linear fade-in ramp length applied after a route switch (64 frames ≈ 1.33 ms at 48 kHz)
/// to eliminate audible clicks/pops across hardware transitions.
pub const ROUTE_FADE_FRAMES: u16 = 64;

/// Audio output classes in strict failover priority order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioOutput {
    BluetoothHeadphones = 0,
    UsbDac = 1,
    HeadphoneJack = 2,
    HdmiAudio = 3,
    InternalSpeakers = 4,
}

impl AudioOutput {
    /// Deterministic failover priority order, highest priority first.
    pub const PRIORITY_ORDER: [Self; OUTPUT_COUNT] = [
        Self::BluetoothHeadphones,
        Self::UsbDac,
        Self::HeadphoneJack,
        Self::HdmiAudio,
        Self::InternalSpeakers,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Lower rank means higher priority (`0` = highest).
    #[inline]
    pub const fn priority_rank(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::BluetoothHeadphones),
            1 => Some(Self::UsbDac),
            2 => Some(Self::HeadphoneJack),
            3 => Some(Self::HdmiAudio),
            4 => Some(Self::InternalSpeakers),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::BluetoothHeadphones => "bluetooth_headphones",
            Self::UsbDac => "usb_dac",
            Self::HeadphoneJack => "headphone_jack",
            Self::HdmiAudio => "hdmi_audio",
            Self::InternalSpeakers => "internal_speakers",
        }
    }
}

/// Per-device remembered volume and mute state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceVolumeState {
    pub volume: u8,
    pub muted: bool,
}

impl DeviceVolumeState {
    pub const fn new() -> Self {
        Self {
            volume: DEFAULT_VOLUME,
            muted: false,
        }
    }
}

/// Errors returned by manual pin requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// Cannot pin an output device that is not currently connected.
    NotConnected,
}

/// Result of a topology or pinning change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteChange {
    /// True if the active output changed.
    pub changed: bool,
    /// Previously active output, if any.
    pub previous: Option<AudioOutput>,
    /// Newly active output, if any.
    pub current: Option<AudioOutput>,
    /// True if a manual user pin was automatically cleared (e.g., pinned device unplugged).
    pub pin_cleared: bool,
    /// True if the glitch-free route-switch fade flag was armed by this change.
    pub fade_triggered: bool,
    /// Remembered volume of the newly active device (or default if none active).
    pub volume: u8,
    /// Remembered mute state of the newly active device (or false if none active).
    pub muted: bool,
}

/// Zero-heap deterministic audio output router with failover, manual pin,
/// per-device volume/mute memory, and glitch-free switch fade state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioRouter {
    connected: [bool; OUTPUT_COUNT],
    volumes: [DeviceVolumeState; OUTPUT_COUNT],
    pinned: Option<AudioOutput>,
    active: Option<AudioOutput>,
    fade_pending: bool,
    fade_frames_remaining: u16,
}

impl AudioRouter {
    pub const fn new() -> Self {
        Self {
            connected: [false; OUTPUT_COUNT],
            volumes: [DeviceVolumeState::new(); OUTPUT_COUNT],
            pinned: None,
            active: None,
            fade_pending: false,
            fade_frames_remaining: 0,
        }
    }

    /// Whether `dev` is currently marked connected.
    #[inline]
    pub const fn is_connected(&self, dev: AudioOutput) -> bool {
        self.connected[dev.index()]
    }

    /// Currently active output device, if any is connected.
    #[inline]
    pub const fn active(&self) -> Option<AudioOutput> {
        self.active
    }

    /// Currently pinned manual override, if any.
    #[inline]
    pub const fn pinned(&self) -> Option<AudioOutput> {
        self.pinned
    }

    /// Remembered volume (`0..=100`) for a specific output device.
    #[inline]
    pub const fn volume_of(&self, dev: AudioOutput) -> u8 {
        self.volumes[dev.index()].volume
    }

    /// Remembered mute state for a specific output device.
    #[inline]
    pub const fn muted_of(&self, dev: AudioOutput) -> bool {
        self.volumes[dev.index()].muted
    }

    /// Remembered volume of the currently active device (`DEFAULT_VOLUME` if none).
    #[inline]
    pub const fn active_volume(&self) -> u8 {
        match self.active {
            Some(dev) => self.volumes[dev.index()].volume,
            None => DEFAULT_VOLUME,
        }
    }

    /// Remembered mute state of the currently active device (`false` if none).
    #[inline]
    pub const fn active_muted(&self) -> bool {
        match self.active {
            Some(dev) => self.volumes[dev.index()].muted,
            None => false,
        }
    }

    /// Set remembered volume (`0..=100`) for a specific output device.
    pub fn set_volume(&mut self, dev: AudioOutput, volume: u8) {
        self.volumes[dev.index()].volume = volume.min(100);
    }

    /// Set remembered mute state for a specific output device.
    pub fn set_muted(&mut self, dev: AudioOutput, muted: bool) {
        self.volumes[dev.index()].muted = muted;
    }

    /// Set volume on the currently active device (no-op if no device is active).
    pub fn set_active_volume(&mut self, volume: u8) {
        if let Some(dev) = self.active {
            self.volumes[dev.index()].volume = volume.min(100);
        }
    }

    /// Set mute state on the currently active device (no-op if no device is active).
    pub fn set_active_muted(&mut self, muted: bool) {
        if let Some(dev) = self.active {
            self.volumes[dev.index()].muted = muted;
        }
    }

    /// True if a route switch armed the glitch-free fade flag.
    #[inline]
    pub const fn fade_pending(&self) -> bool {
        self.fade_pending
    }

    /// Number of fade-in ramp frames still remaining after a route switch.
    #[inline]
    pub const fn fade_frames_remaining(&self) -> u16 {
        self.fade_frames_remaining
    }

    /// Read and clear the glitch-free route-switch fade flag.
    pub fn take_fade_flag(&mut self) -> bool {
        let pending = self.fade_pending;
        self.fade_pending = false;
        pending
    }

    /// Apply any pending glitch-free linear fade-in ramp directly to a stereo
    /// `i32` mix buffer, preventing clicks/pops immediately after a route switch.
    pub fn apply_fade_in(&mut self, mix: &mut [[i32; 2]]) {
        if self.fade_frames_remaining == 0 {
            self.fade_pending = false;
            return;
        }
        let total = ROUTE_FADE_FRAMES as i64;
        let done_before = (ROUTE_FADE_FRAMES - self.fade_frames_remaining) as usize;
        let n = mix.len().min(self.fade_frames_remaining as usize);
        for (i, frame) in mix.iter_mut().take(n).enumerate() {
            let step = (done_before + i + 1) as i64;
            frame[0] = ((frame[0] as i64 * step) / total) as i32;
            frame[1] = ((frame[1] as i64 * step) / total) as i32;
        }
        self.fade_frames_remaining -= n as u16;
        if self.fade_frames_remaining == 0 {
            self.fade_pending = false;
        }
    }

    /// Update connection state for `dev` and recompute active output via
    /// deterministic priority failover (or active manual pin).
    ///
    /// If `dev` was manually pinned and is now disconnected, the pin is
    /// automatically cleared so failover seamlessly selects the next highest
    /// priority connected output.
    pub fn set_connected(&mut self, dev: AudioOutput, connected: bool) -> RouteChange {
        self.connected[dev.index()] = connected;
        let mut pin_cleared = false;
        if !connected && self.pinned == Some(dev) {
            self.pinned = None;
            pin_cleared = true;
        }
        self.recompute(pin_cleared)
    }

    /// Manually pin playback to `dev`. Fails if `dev` is not currently connected.
    pub fn pin_output(&mut self, dev: AudioOutput) -> Result<RouteChange, RouteError> {
        if !self.connected[dev.index()] {
            return Err(RouteError::NotConnected);
        }
        self.pinned = Some(dev);
        Ok(self.recompute(false))
    }

    /// Clear any manual user override and return to automatic priority failover.
    pub fn clear_pin(&mut self) -> RouteChange {
        let had_pin = self.pinned.take().is_some();
        self.recompute(had_pin)
    }

    fn highest_priority_connected(&self) -> Option<AudioOutput> {
        for dev in AudioOutput::PRIORITY_ORDER {
            if self.connected[dev.index()] {
                return Some(dev);
            }
        }
        None
    }

    fn recompute(&mut self, pin_cleared: bool) -> RouteChange {
        let previous = self.active;
        let next = match self.pinned {
            Some(p) if self.connected[p.index()] => Some(p),
            _ => self.highest_priority_connected(),
        };
        let changed = next != previous;
        self.active = next;

        let mut fade_triggered = false;
        if changed && next.is_some() {
            self.fade_pending = true;
            self.fade_frames_remaining = ROUTE_FADE_FRAMES;
            fade_triggered = true;
        }

        RouteChange {
            changed,
            previous,
            current: next,
            pin_cleared,
            fade_triggered,
            volume: self.active_volume(),
            muted: self.active_muted(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_priority_failover_chain() {
        let mut r = AudioRouter::new();
        assert_eq!(r.active(), None);

        // Connect speakers first -> active = InternalSpeakers
        let c = r.set_connected(AudioOutput::InternalSpeakers, true);
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::InternalSpeakers));
        assert!(c.fade_triggered);

        // Connect HDMI -> beats InternalSpeakers
        let c = r.set_connected(AudioOutput::HdmiAudio, true);
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::HdmiAudio));

        // Connect HeadphoneJack -> beats HDMI
        let c = r.set_connected(AudioOutput::HeadphoneJack, true);
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::HeadphoneJack));

        // Connect UsbDac -> beats HeadphoneJack
        let c = r.set_connected(AudioOutput::UsbDac, true);
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::UsbDac));

        // Connect BluetoothHeadphones -> highest priority
        let c = r.set_connected(AudioOutput::BluetoothHeadphones, true);
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::BluetoothHeadphones));

        // Unplug in reverse order and verify deterministic step-down failover
        assert_eq!(
            r.set_connected(AudioOutput::BluetoothHeadphones, false).current,
            Some(AudioOutput::UsbDac)
        );
        assert_eq!(
            r.set_connected(AudioOutput::UsbDac, false).current,
            Some(AudioOutput::HeadphoneJack)
        );
        assert_eq!(
            r.set_connected(AudioOutput::HeadphoneJack, false).current,
            Some(AudioOutput::HdmiAudio)
        );
        assert_eq!(
            r.set_connected(AudioOutput::HdmiAudio, false).current,
            Some(AudioOutput::InternalSpeakers)
        );
        assert_eq!(r.set_connected(AudioOutput::InternalSpeakers, false).current, None);
    }

    #[test]
    fn manual_pin_overrides_priority_and_autoclears_on_unplug() {
        let mut r = AudioRouter::new();
        r.set_connected(AudioOutput::InternalSpeakers, true);
        r.set_connected(AudioOutput::UsbDac, true);
        assert_eq!(r.active(), Some(AudioOutput::UsbDac));

        // Pinning a disconnected device is rejected
        assert_eq!(
            r.pin_output(AudioOutput::BluetoothHeadphones),
            Err(RouteError::NotConnected)
        );

        // Pin InternalSpeakers even though UsbDac is higher priority
        let c = r.pin_output(AudioOutput::InternalSpeakers).unwrap();
        assert!(c.changed);
        assert_eq!(c.current, Some(AudioOutput::InternalSpeakers));
        assert_eq!(r.pinned(), Some(AudioOutput::InternalSpeakers));

        // Connecting Bluetooth while InternalSpeakers is pinned keeps pin intact
        let c = r.set_connected(AudioOutput::BluetoothHeadphones, true);
        assert!(!c.changed);
        assert_eq!(r.active(), Some(AudioOutput::InternalSpeakers));

        // Now pin UsbDac, then unplug UsbDac -> pin auto-clears and fails over to Bluetooth
        r.pin_output(AudioOutput::UsbDac).unwrap();
        assert_eq!(r.active(), Some(AudioOutput::UsbDac));
        let unplug = r.set_connected(AudioOutput::UsbDac, false);
        assert!(unplug.changed);
        assert!(unplug.pin_cleared);
        assert_eq!(r.pinned(), None);
        assert_eq!(unplug.current, Some(AudioOutput::BluetoothHeadphones));

        // Manual clear_pin returns to automatic priority
        r.pin_output(AudioOutput::InternalSpeakers).unwrap();
        let cleared = r.clear_pin();
        assert!(cleared.changed);
        assert!(cleared.pin_cleared);
        assert_eq!(cleared.current, Some(AudioOutput::BluetoothHeadphones));
    }

    #[test]
    fn per_device_remembered_volume_and_mute_state() {
        let mut r = AudioRouter::new();
        r.set_connected(AudioOutput::InternalSpeakers, true);
        r.set_active_volume(35);
        r.set_active_muted(true);
        assert_eq!(r.active_volume(), 35);
        assert!(r.active_muted());

        // Plug in headphones: defaults to 100%, unmuted; set to 60%, unmuted
        let c = r.set_connected(AudioOutput::HeadphoneJack, true);
        assert_eq!(c.volume, 100);
        assert!(!c.muted);
        r.set_active_volume(60);

        // Plug in Bluetooth: set to 45%, unmuted
        r.set_connected(AudioOutput::BluetoothHeadphones, true);
        r.set_active_volume(45);

        // Unplug Bluetooth -> restores HeadphoneJack at 60%, unmuted
        let c = r.set_connected(AudioOutput::BluetoothHeadphones, false);
        assert_eq!(c.current, Some(AudioOutput::HeadphoneJack));
        assert_eq!(c.volume, 60);
        assert!(!c.muted);

        // Unplug HeadphoneJack -> restores InternalSpeakers at 35%, muted
        let c = r.set_connected(AudioOutput::HeadphoneJack, false);
        assert_eq!(c.current, Some(AudioOutput::InternalSpeakers));
        assert_eq!(c.volume, 35);
        assert!(c.muted);

        // Reconnect Bluetooth -> remembers 45%, unmuted
        let c = r.set_connected(AudioOutput::BluetoothHeadphones, true);
        assert_eq!(c.current, Some(AudioOutput::BluetoothHeadphones));
        assert_eq!(c.volume, 45);
        assert!(!c.muted);
    }

    #[test]
    fn glitch_free_route_switch_fade_flag_and_ramp() {
        let mut r = AudioRouter::new();
        assert!(!r.fade_pending());
        assert!(!r.take_fade_flag());

        r.set_connected(AudioOutput::InternalSpeakers, true);
        assert!(r.fade_pending());
        assert_eq!(r.fade_frames_remaining(), ROUTE_FADE_FRAMES);

        // Re-asserting same state does not re-trigger fade
        let _ = r.take_fade_flag();
        let noop = r.set_connected(AudioOutput::InternalSpeakers, true);
        assert!(!noop.changed);
        assert!(!noop.fade_triggered);
        assert!(!r.fade_pending());

        // Switching to UsbDac arms fade and ramps mix linearly from near-zero to full scale
        let sw = r.set_connected(AudioOutput::UsbDac, true);
        assert!(sw.fade_triggered);
        assert!(r.fade_pending());

        let mut mix = [[16_000i32, -16_000i32]; 96];
        r.apply_fade_in(&mut mix);
        assert!(!r.fade_pending());
        assert_eq!(r.fade_frames_remaining(), 0);
        // First sample is attenuated to 1/64th; last fade sample (index 63) is full scale;
        // samples past ROUTE_FADE_FRAMES are untouched.
        assert_eq!(mix[0], [250, -250]);
        assert!(mix[31][0] > mix[0][0] && mix[31][0] < 16_000);
        assert_eq!(mix[63], [16_000, -16_000]);
        assert_eq!(mix[64], [16_000, -16_000]);
    }
}
