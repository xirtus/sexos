// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` + `alloc`, host-testable Quick Settings Control Center for Silk Shell.
//!
//! macOS / Omarchy-grade control center state model:
//! - Toggleable tiles: `WiFi`, `BluetoothLeAudio`, `NightShift`, `DoNotDisturb`,
//!   `AirplaneMode` (with radio snapshot/restore), and `CollarShield`
//! - Continuous clamped sliders (`0..=100`): `Volume`, `Brightness`, `MicGain`
//! - Active audio output device selector & cycling
//! - Power profile cycle: `BatterySaver` -> `Balanced` -> `Performance`
//! - Compact status-pill summary for the Silk Shell top bar
//!
//! Host-testable directly with:
//! `rustc --edition=2021 --test servers/silk-shell/src/quick_settings.rs -o /tmp/quick_settings_test && /tmp/quick_settings_test`

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Minimum slider percentage.
pub const SLIDER_MIN: u8 = 0;
/// Maximum slider percentage.
pub const SLIDER_MAX: u8 = 100;

/// Toggleable Quick Settings tile identifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickTile {
    WiFi,
    BluetoothLeAudio,
    NightShift,
    DoNotDisturb,
    AirplaneMode,
    CollarShield,
}

impl QuickTile {
    pub const ALL: &'static [Self] = &[
        Self::WiFi,
        Self::BluetoothLeAudio,
        Self::NightShift,
        Self::DoNotDisturb,
        Self::AirplaneMode,
        Self::CollarShield,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::WiFi => "Wi-Fi",
            Self::BluetoothLeAudio => "Bluetooth LE Audio",
            Self::NightShift => "Night Shift",
            Self::DoNotDisturb => "Do Not Disturb",
            Self::AirplaneMode => "Airplane Mode",
            Self::CollarShield => "Collar Shield",
        }
    }
}

/// Continuous slider controls owned by `QuickSettingsCenter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickSlider {
    Volume,
    Brightness,
    MicGain,
}

impl QuickSlider {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Volume => "Volume",
            Self::Brightness => "Brightness",
            Self::MicGain => "Mic Gain",
        }
    }
}

/// System power profile modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerProfile {
    BatterySaver,
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const fn next(self) -> Self {
        match self {
            Self::BatterySaver => Self::Balanced,
            Self::Balanced => Self::Performance,
            Self::Performance => Self::BatterySaver,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::BatterySaver => "Battery Saver",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }

    pub const fn short_badge(self) -> &'static str {
        match self {
            Self::BatterySaver => "Saver",
            Self::Balanced => "Bal",
            Self::Performance => "Perf",
        }
    }
}

/// Physical or wireless audio output sink class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioOutputKind {
    InternalSpeakers,
    Headphones,
    BluetoothLeAudio,
    HdmiDisplayPort,
    UsbDac,
}

/// Selectable audio output endpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: u32,
    pub name: String,
    pub kind: AudioOutputKind,
}

impl AudioOutputDevice {
    pub fn new(id: u32, name: &str, kind: AudioOutputKind) -> Self {
        Self {
            id,
            name: String::from(name),
            kind,
        }
    }
}

/// Compact top-bar status-pill snapshot derived from `QuickSettingsCenter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusPillSummary {
    pub wifi: bool,
    pub bluetooth_le_audio: bool,
    pub airplane_mode: bool,
    pub do_not_disturb: bool,
    pub night_shift: bool,
    pub collar_shield: bool,
    pub volume: u8,
    pub volume_muted: bool,
    pub brightness: u8,
    pub mic_gain: u8,
    pub mic_muted: bool,
    pub power_profile: PowerProfile,
    pub active_audio_output: Option<String>,
}

impl StatusPillSummary {
    /// Format a compact single-line status pill suitable for the Silk Shell top bar.
    pub fn format_compact(&self) -> String {
        let mut parts: Vec<String> = Vec::new();

        if self.airplane_mode {
            parts.push(String::from("Air"));
        } else {
            if self.wifi {
                parts.push(String::from("WiFi"));
            }
            if self.bluetooth_le_audio {
                parts.push(String::from("BTLE"));
            }
            if !self.wifi && !self.bluetooth_le_audio {
                parts.push(String::from("Offline"));
            }
        }

        if self.volume_muted || self.volume == 0 {
            parts.push(String::from("Mute"));
        } else {
            parts.push(format!("Vol {}%", self.volume));
        }

        if self.do_not_disturb {
            parts.push(String::from("DND"));
        }
        if self.night_shift {
            parts.push(String::from("Night"));
        }

        parts.push(String::from(self.power_profile.short_badge()));

        if self.collar_shield {
            parts.push(String::from("Shield"));
        }

        parts.join(" | ")
    }
}

/// Unified state machine for the Silk Shell Quick Settings Control Center.
pub struct QuickSettingsCenter {
    open: bool,
    wifi: bool,
    bluetooth_le_audio: bool,
    night_shift: bool,
    do_not_disturb: bool,
    airplane_mode: bool,
    collar_shield: bool,
    /// Saved radio states restored when `AirplaneMode` is turned off.
    saved_wifi_before_airplane: bool,
    saved_bt_before_airplane: bool,
    volume: u8,
    volume_muted: bool,
    brightness: u8,
    mic_gain: u8,
    mic_muted: bool,
    power_profile: PowerProfile,
    audio_outputs: Vec<AudioOutputDevice>,
    active_audio_output_id: Option<u32>,
}

impl Default for QuickSettingsCenter {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickSettingsCenter {
    /// Create a new `QuickSettingsCenter` with sensible Silk Shell defaults.
    pub fn new() -> Self {
        let default_sink = AudioOutputDevice::new(
            1,
            "Built-in Speakers",
            AudioOutputKind::InternalSpeakers,
        );
        Self {
            open: false,
            wifi: true,
            bluetooth_le_audio: true,
            night_shift: false,
            do_not_disturb: false,
            airplane_mode: false,
            collar_shield: true,
            saved_wifi_before_airplane: true,
            saved_bt_before_airplane: true,
            volume: 70,
            volume_muted: false,
            brightness: 80,
            mic_gain: 65,
            mic_muted: false,
            power_profile: PowerProfile::Balanced,
            audio_outputs: alloc::vec![default_sink],
            active_audio_output_id: Some(1),
        }
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    pub fn toggle_open(&mut self) -> bool {
        self.open = !self.open;
        self.open
    }

    /// Read whether `tile` is currently enabled.
    pub fn tile_enabled(&self, tile: QuickTile) -> bool {
        match tile {
            QuickTile::WiFi => self.wifi,
            QuickTile::BluetoothLeAudio => self.bluetooth_le_audio,
            QuickTile::NightShift => self.night_shift,
            QuickTile::DoNotDisturb => self.do_not_disturb,
            QuickTile::AirplaneMode => self.airplane_mode,
            QuickTile::CollarShield => self.collar_shield,
        }
    }

    /// Explicitly set `tile` to `enabled`, enforcing Airplane Mode radio invariants.
    pub fn set_tile(&mut self, tile: QuickTile, enabled: bool) {
        match tile {
            QuickTile::AirplaneMode => {
                if enabled && !self.airplane_mode {
                    self.saved_wifi_before_airplane = self.wifi;
                    self.saved_bt_before_airplane = self.bluetooth_le_audio;
                    self.wifi = false;
                    self.bluetooth_le_audio = false;
                    self.airplane_mode = true;
                } else if !enabled && self.airplane_mode {
                    self.airplane_mode = false;
                    self.wifi = self.saved_wifi_before_airplane;
                    self.bluetooth_le_audio = self.saved_bt_before_airplane;
                }
            }
            QuickTile::WiFi => {
                self.wifi = enabled;
                if enabled && self.airplane_mode {
                    self.airplane_mode = false;
                }
            }
            QuickTile::BluetoothLeAudio => {
                self.bluetooth_le_audio = enabled;
                if enabled && self.airplane_mode {
                    self.airplane_mode = false;
                }
            }
            QuickTile::NightShift => self.night_shift = enabled,
            QuickTile::DoNotDisturb => self.do_not_disturb = enabled,
            QuickTile::CollarShield => self.collar_shield = enabled,
        }
    }

    /// Toggle `tile` and return its new state.
    pub fn toggle_tile(&mut self, tile: QuickTile) -> bool {
        let next = !self.tile_enabled(tile);
        self.set_tile(tile, next);
        self.tile_enabled(tile)
    }

    /// Read the current clamped value (`0..=100`) of `slider`.
    pub fn slider_value(&self, slider: QuickSlider) -> u8 {
        match slider {
            QuickSlider::Volume => self.volume,
            QuickSlider::Brightness => self.brightness,
            QuickSlider::MicGain => self.mic_gain,
        }
    }

    /// Set `slider` to `value`, clamped strictly to `0..=100`.
    /// Setting `Volume` or `MicGain` to a non-zero value clears its mute flag.
    pub fn set_slider(&mut self, slider: QuickSlider, value: u8) -> u8 {
        let clamped = value.clamp(SLIDER_MIN, SLIDER_MAX);
        match slider {
            QuickSlider::Volume => {
                self.volume = clamped;
                if clamped > 0 {
                    self.volume_muted = false;
                }
            }
            QuickSlider::Brightness => {
                self.brightness = clamped;
            }
            QuickSlider::MicGain => {
                self.mic_gain = clamped;
                if clamped > 0 {
                    self.mic_muted = false;
                }
            }
        }
        clamped
    }

    /// Adjust `slider` by signed `delta`, clamping strictly to `0..=100`.
    pub fn adjust_slider(&mut self, slider: QuickSlider, delta: i16) -> u8 {
        let current = self.slider_value(slider) as i16;
        let next = (current + delta).clamp(SLIDER_MIN as i16, SLIDER_MAX as i16) as u8;
        self.set_slider(slider, next)
    }

    #[inline]
    pub fn is_volume_muted(&self) -> bool {
        self.volume_muted
    }

    pub fn toggle_volume_mute(&mut self) -> bool {
        self.volume_muted = !self.volume_muted;
        self.volume_muted
    }

    #[inline]
    pub fn is_mic_muted(&self) -> bool {
        self.mic_muted
    }

    pub fn toggle_mic_mute(&mut self) -> bool {
        self.mic_muted = !self.mic_muted;
        self.mic_muted
    }

    #[inline]
    pub fn power_profile(&self) -> PowerProfile {
        self.power_profile
    }

    pub fn set_power_profile(&mut self, profile: PowerProfile) {
        self.power_profile = profile;
    }

    /// Cycle power profile: `BatterySaver` -> `Balanced` -> `Performance` -> `BatterySaver`.
    pub fn cycle_power_profile(&mut self) -> PowerProfile {
        self.power_profile = self.power_profile.next();
        self.power_profile
    }

    #[inline]
    pub fn audio_outputs(&self) -> &[AudioOutputDevice] {
        &self.audio_outputs
    }

    pub fn active_audio_output(&self) -> Option<&AudioOutputDevice> {
        let id = self.active_audio_output_id?;
        self.audio_outputs.iter().find(|d| d.id == id)
    }

    /// Register or replace an audio output device. Selects it automatically if none is active.
    pub fn upsert_audio_output(&mut self, device: AudioOutputDevice) {
        if let Some(existing) = self.audio_outputs.iter_mut().find(|d| d.id == device.id) {
            *existing = device;
        } else {
            let id = device.id;
            self.audio_outputs.push(device);
            if self.active_audio_output_id.is_none() {
                self.active_audio_output_id = Some(id);
            }
        }
    }

    /// Remove an audio output device; falls back to the first remaining output if it was active.
    pub fn remove_audio_output(&mut self, id: u32) -> bool {
        let before = self.audio_outputs.len();
        self.audio_outputs.retain(|d| d.id != id);
        let removed = self.audio_outputs.len() != before;
        if removed && self.active_audio_output_id == Some(id) {
            self.active_audio_output_id = self.audio_outputs.first().map(|d| d.id);
        }
        removed
    }

    /// Select an audio output by `id`. Returns `false` if `id` is not registered.
    pub fn select_audio_output(&mut self, id: u32) -> bool {
        if self.audio_outputs.iter().any(|d| d.id == id) {
            self.active_audio_output_id = Some(id);
            true
        } else {
            false
        }
    }

    /// Cycle to the next registered audio output device.
    pub fn cycle_audio_output(&mut self) -> Option<&AudioOutputDevice> {
        if self.audio_outputs.is_empty() {
            self.active_audio_output_id = None;
            return None;
        }
        let next_idx = match self.active_audio_output_id {
            Some(active_id) => self
                .audio_outputs
                .iter()
                .position(|d| d.id == active_id)
                .map_or(0, |idx| (idx + 1) % self.audio_outputs.len()),
            None => 0,
        };
        self.active_audio_output_id = Some(self.audio_outputs[next_idx].id);
        self.audio_outputs.get(next_idx)
    }

    /// Produce a structured status-pill summary for the Silk Shell top bar.
    pub fn status_pill(&self) -> StatusPillSummary {
        StatusPillSummary {
            wifi: self.wifi,
            bluetooth_le_audio: self.bluetooth_le_audio,
            airplane_mode: self.airplane_mode,
            do_not_disturb: self.do_not_disturb,
            night_shift: self.night_shift,
            collar_shield: self.collar_shield,
            volume: self.volume,
            volume_muted: self.volume_muted,
            brightness: self.brightness,
            mic_gain: self.mic_gain,
            mic_muted: self.mic_muted,
            power_profile: self.power_profile,
            active_audio_output: self.active_audio_output().map(|d| d.name.clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airplane_mode_snapshots_disables_and_restores_radios() {
        let mut qs = QuickSettingsCenter::new();
        // Start with Wi-Fi ON and Bluetooth LE Audio OFF.
        qs.set_tile(QuickTile::WiFi, true);
        qs.set_tile(QuickTile::BluetoothLeAudio, false);
        assert!(!qs.tile_enabled(QuickTile::AirplaneMode));

        // Engaging Airplane Mode disables both radios.
        assert!(qs.toggle_tile(QuickTile::AirplaneMode));
        assert!(!qs.tile_enabled(QuickTile::WiFi));
        assert!(!qs.tile_enabled(QuickTile::BluetoothLeAudio));

        // Disengaging Airplane Mode restores exact pre-airplane radio states.
        assert!(!qs.toggle_tile(QuickTile::AirplaneMode));
        assert!(qs.tile_enabled(QuickTile::WiFi));
        assert!(!qs.tile_enabled(QuickTile::BluetoothLeAudio));

        // Enabling Wi-Fi manually while in Airplane Mode automatically exits Airplane Mode.
        qs.set_tile(QuickTile::AirplaneMode, true);
        assert!(qs.tile_enabled(QuickTile::AirplaneMode));
        qs.set_tile(QuickTile::WiFi, true);
        assert!(!qs.tile_enabled(QuickTile::AirplaneMode));
        assert!(qs.tile_enabled(QuickTile::WiFi));
    }

    #[test]
    fn sliders_clamp_strictly_between_0_and_100() {
        let mut qs = QuickSettingsCenter::new();
        assert_eq!(qs.set_slider(QuickSlider::Volume, 250), 100);
        assert_eq!(qs.slider_value(QuickSlider::Volume), 100);

        assert_eq!(qs.adjust_slider(QuickSlider::Volume, 30), 100);
        assert_eq!(qs.adjust_slider(QuickSlider::Volume, -150), 0);
        assert_eq!(qs.slider_value(QuickSlider::Volume), 0);

        assert_eq!(qs.set_slider(QuickSlider::Brightness, 145), 100);
        assert_eq!(qs.adjust_slider(QuickSlider::Brightness, -40), 60);
        assert_eq!(qs.slider_value(QuickSlider::Brightness), 60);

        assert_eq!(qs.adjust_slider(QuickSlider::MicGain, -200), 0);
        assert_eq!(qs.adjust_slider(QuickSlider::MicGain, 45), 45);
        assert_eq!(qs.slider_value(QuickSlider::MicGain), 45);
    }

    #[test]
    fn audio_output_selector_and_power_profile_cycle() {
        let mut qs = QuickSettingsCenter::new();
        qs.upsert_audio_output(AudioOutputDevice::new(
            2,
            "Studio Headphones",
            AudioOutputKind::Headphones,
        ));
        qs.upsert_audio_output(AudioOutputDevice::new(
            3,
            "AirPods LE",
            AudioOutputKind::BluetoothLeAudio,
        ));

        assert_eq!(qs.active_audio_output().unwrap().id, 1);
        assert!(qs.select_audio_output(3));
        assert_eq!(qs.active_audio_output().unwrap().name, "AirPods LE");
        assert!(!qs.select_audio_output(99));

        // Cycling wraps from id 3 back to id 1.
        assert_eq!(qs.cycle_audio_output().unwrap().id, 1);
        assert_eq!(qs.cycle_audio_output().unwrap().id, 2);

        // Removing active output falls back to first remaining device.
        assert!(qs.remove_audio_output(2));
        assert_eq!(qs.active_audio_output().unwrap().id, 1);

        // Power profile cycles Balanced -> Performance -> BatterySaver -> Balanced.
        assert_eq!(qs.power_profile(), PowerProfile::Balanced);
        assert_eq!(qs.cycle_power_profile(), PowerProfile::Performance);
        assert_eq!(qs.cycle_power_profile(), PowerProfile::BatterySaver);
        assert_eq!(qs.cycle_power_profile(), PowerProfile::Balanced);
    }

    #[test]
    fn status_pill_summary_reflects_live_state() {
        let mut qs = QuickSettingsCenter::new();
        let default_pill = qs.status_pill().format_compact();
        assert_eq!(default_pill, "WiFi | BTLE | Vol 70% | Bal | Shield");

        qs.set_tile(QuickTile::AirplaneMode, true);
        qs.set_tile(QuickTile::DoNotDisturb, true);
        qs.set_tile(QuickTile::NightShift, true);
        qs.toggle_volume_mute();
        qs.set_power_profile(PowerProfile::BatterySaver);

        let quiet_pill = qs.status_pill().format_compact();
        assert_eq!(quiet_pill, "Air | Mute | DND | Night | Saver | Shield");
    }
}
