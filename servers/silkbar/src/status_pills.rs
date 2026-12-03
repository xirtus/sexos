// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]`, zero-heap, host-testable Live Telemetry Status Pills for SilkBar.
//!
//! Formats crisp, compact status pills with zero heap allocation:
//! - **Battery % + EWMA ETA + Power Profile badge (`P` / `B` / `Q`)**
//! - **Audio Route (`BT` / `USB` / `HP` / `HDMI` / `SPK`) + mute / 4-bar peak meter**
//! - **Network / Captive Portal state** (Offline, Ethernet, Wi-Fi %, VPN, Captive Portal alert)
//! - **Do-Not-Disturb indicator** (`DND` / `DND (N)`, hidden when inactive)
//! - **Active Space pill strip** (up to 16 Spaces with active brackets and urgency markers)
//!
//! Host-testable directly with:
//! `rustc --edition 2021 --test servers/silkbar/src/status_pills.rs -o /tmp/status_pills_test && /tmp/status_pills_test`

#![allow(dead_code)]

/// Maximum number of Spaces displayed in the SilkBar Space pill strip.
pub const MAX_SPACES: usize = 16;

/// Maximum UTF-8 byte length of a Space name stored in a Space pill.
pub const MAX_SPACE_LABEL_LEN: usize = 16;

/// Fixed byte capacity for an individual status pill string.
pub const PILL_TEXT_CAP: usize = 48;

/// Fixed byte capacity for the combined Space pill strip string.
pub const STRIP_TEXT_CAP: usize = 192;

/// Fixed byte capacity for the full formatted telemetry summary line.
pub const SUMMARY_TEXT_CAP: usize = 256;

/// Zero-heap fixed-capacity UTF-8 text buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedText<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedText<N> {
    pub const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push_byte(&mut self, b: u8) {
        if self.len < N {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    pub fn push_str(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        if avail == 0 {
            return;
        }
        let mut take = bytes.len().min(avail);
        while take > 0 && !s.is_char_boundary(take) {
            take -= 1;
        }
        if take > 0 {
            self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
            self.len += take;
        }
    }

    pub fn push_u32(&mut self, mut v: u32) {
        let mut digits = [0u8; 10];
        let mut dlen = 0usize;
        if v == 0 {
            digits[0] = b'0';
            dlen = 1;
        } else {
            while v > 0 && dlen < digits.len() {
                digits[dlen] = b'0' + (v % 10) as u8;
                v /= 10;
                dlen += 1;
            }
        }
        for i in (0..dlen).rev() {
            self.push_byte(digits[i]);
        }
    }

    /// Format a duration in minutes as `"XhYm"` (or `"Ym"` if `< 60`).
    pub fn push_eta_mins(&mut self, mins: u16) {
        let h = mins / 60;
        let m = mins % 60;
        if h > 0 {
            self.push_u32(h as u32);
            self.push_byte(b'h');
            if m < 10 {
                self.push_byte(b'0');
            }
            self.push_u32(m as u32);
            self.push_byte(b'm');
        } else {
            self.push_u32(m as u32);
            self.push_byte(b'm');
        }
    }
}

pub type PillText = FixedText<PILL_TEXT_CAP>;
pub type StripText = FixedText<STRIP_TEXT_CAP>;
pub type SummaryText = FixedText<SUMMARY_TEXT_CAP>;

/// Visual emphasis level for a status pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillTone {
    Normal,
    Muted,
    Accent,
    Warning,
    Critical,
}

/// Semantic category of a status pill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillKind {
    Battery,
    Audio,
    Network,
    DoNotDisturb,
    SpaceStrip,
}

/// Formatted single status pill ready for SilkBar rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusPill {
    pub kind: PillKind,
    pub tone: PillTone,
    pub visible: bool,
    pub text: PillText,
}

impl StatusPill {
    #[inline]
    pub fn as_str(&self) -> &str {
        self.text.as_str()
    }
}

/// System power profile badge (`P` / `B` / `Q`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerProfile {
    Performance,
    Balanced,
    Quiet,
}

impl PowerProfile {
    #[inline]
    pub const fn badge(self) -> &'static str {
        match self {
            PowerProfile::Performance => "P",
            PowerProfile::Balanced => "B",
            PowerProfile::Quiet => "Q",
        }
    }
}

/// Battery charge state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryChargeState {
    Discharging,
    Charging,
    Full,
    AcOnly,
}

/// Pure integer EWMA smoother for battery ETA minutes (`alpha = 1/4`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryEwma {
    /// Smoothed ETA in quarter-minutes (fixed-point x4) for rounding accuracy.
    scaled_mins: Option<u32>,
    last_state: BatteryChargeState,
}

impl BatteryEwma {
    pub const fn new() -> Self {
        Self {
            scaled_mins: None,
            last_state: BatteryChargeState::AcOnly,
        }
    }

    /// Push a new raw ETA sample (in minutes). Resets automatically if charge
    /// state transitions (e.g. Discharging <-> Charging).
    pub fn push(&mut self, state: BatteryChargeState, raw_eta_mins: Option<u16>) {
        if state != self.last_state {
            self.scaled_mins = None;
            self.last_state = state;
        }
        match raw_eta_mins {
            None => {
                if matches!(state, BatteryChargeState::Full | BatteryChargeState::AcOnly) {
                    self.scaled_mins = None;
                }
            }
            Some(sample) => {
                let sample_x4 = (sample as u32).saturating_mul(4);
                self.scaled_mins = Some(match self.scaled_mins {
                    None => sample_x4,
                    Some(prev) => {
                        // EWMA with alpha = 1/4: (3 * prev + sample_x4 + 2) / 4
                        prev.saturating_mul(3)
                            .saturating_add(sample_x4)
                            .saturating_add(2)
                            / 4
                    }
                });
            }
        }
    }

    /// Current smoothed ETA rounded to the nearest whole minute.
    #[inline]
    pub const fn smoothed_mins(&self) -> Option<u16> {
        match self.scaled_mins {
            Some(s) => {
                let rounded = (s + 2) / 4;
                if rounded > u16::MAX as u32 {
                    Some(u16::MAX)
                } else {
                    Some(rounded as u16)
                }
            }
            None => None,
        }
    }

    pub fn reset(&mut self) {
        self.scaled_mins = None;
    }
}

/// Live battery telemetry snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryTelemetry {
    pub percent: u8,
    pub charge_state: BatteryChargeState,
    pub raw_eta_mins: Option<u16>,
    pub profile: PowerProfile,
}

impl BatteryTelemetry {
    pub const fn ac_balanced() -> Self {
        Self {
            percent: 100,
            charge_state: BatteryChargeState::AcOnly,
            raw_eta_mins: None,
            profile: PowerProfile::Balanced,
        }
    }
}

/// Active audio output route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioRoute {
    Bluetooth,
    Usb,
    Headphones,
    Hdmi,
    Speaker,
}

impl AudioRoute {
    #[inline]
    pub const fn tag(self) -> &'static str {
        match self {
            AudioRoute::Bluetooth => "BT",
            AudioRoute::Usb => "USB",
            AudioRoute::Headphones => "HP",
            AudioRoute::Hdmi => "HDMI",
            AudioRoute::Speaker => "SPK",
        }
    }
}

/// Live audio telemetry snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioTelemetry {
    pub route: AudioRoute,
    pub volume_pct: u8,
    pub muted: bool,
    /// Instantaneous output peak level (`0..=100`), rendered as a 4-bar meter.
    pub peak_level: u8,
}

impl AudioTelemetry {
    pub const fn default_speaker() -> Self {
        Self {
            route: AudioRoute::Speaker,
            volume_pct: 70,
            muted: false,
            peak_level: 0,
        }
    }
}

/// Format a `0..=100` peak level into a crisp 4-segment bar meter (`....` .. `||||`).
pub const fn peak_bar_4(peak_level: u8) -> &'static str {
    let lvl = if peak_level > 100 { 100 } else { peak_level };
    match lvl {
        0 => "....",
        1..=25 => "|...",
        26..=50 => "||..",
        51..=75 => "|||.",
        _ => "||||",
    }
}

/// Underlying network link kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkKind {
    Offline,
    Ethernet { link_mbps: u16 },
    Wifi { signal_pct: u8 },
    Vpn,
}

/// Live network & captive portal telemetry snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetworkTelemetry {
    pub kind: NetworkKind,
    /// True when SexNet detected a captive portal redirect on the active link.
    pub captive_portal: bool,
}

impl NetworkTelemetry {
    pub const fn offline() -> Self {
        Self {
            kind: NetworkKind::Offline,
            captive_portal: false,
        }
    }
}

/// Live Do-Not-Disturb telemetry snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DndTelemetry {
    pub enabled: bool,
    pub suppressed_count: u16,
}

impl DndTelemetry {
    pub const fn off() -> Self {
        Self {
            enabled: false,
            suppressed_count: 0,
        }
    }
}

/// Metadata for one Space in SilkBar's Space pill strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpacePillEntry {
    pub index: u8,
    label_buf: [u8; MAX_SPACE_LABEL_LEN],
    label_len: u8,
    pub active: bool,
    pub urgent: bool,
    pub window_count: u16,
}

impl SpacePillEntry {
    pub const fn empty() -> Self {
        Self {
            index: 0,
            label_buf: [0u8; MAX_SPACE_LABEL_LEN],
            label_len: 0,
            active: false,
            urgent: false,
            window_count: 0,
        }
    }

    pub fn new(index: u8, label: &str, active: bool, urgent: bool, window_count: u16) -> Self {
        let mut entry = Self::empty();
        entry.index = index;
        entry.active = active;
        entry.urgent = urgent;
        entry.window_count = window_count;
        let bytes = label.as_bytes();
        let mut cut = bytes.len().min(MAX_SPACE_LABEL_LEN);
        while cut > 0 && !label.is_char_boundary(cut) {
            cut -= 1;
        }
        entry.label_buf[..cut].copy_from_slice(&bytes[..cut]);
        entry.label_len = cut as u8;
        entry
    }

    #[inline]
    pub fn label(&self) -> &str {
        core::str::from_utf8(&self.label_buf[..self.label_len as usize]).unwrap_or("")
    }
}

/// Pure `#![no_std]` zero-heap live telemetry status pill bar for SilkBar.
pub struct StatusPillBar {
    battery: BatteryTelemetry,
    battery_ewma: BatteryEwma,
    audio: AudioTelemetry,
    network: NetworkTelemetry,
    dnd: DndTelemetry,
    spaces: [SpacePillEntry; MAX_SPACES],
    space_count: usize,
}

impl StatusPillBar {
    /// Construct a default `StatusPillBar` (`const fn` for static placement in SilkBar).
    pub const fn new() -> Self {
        Self {
            battery: BatteryTelemetry::ac_balanced(),
            battery_ewma: BatteryEwma::new(),
            audio: AudioTelemetry::default_speaker(),
            network: NetworkTelemetry::offline(),
            dnd: DndTelemetry::off(),
            spaces: [SpacePillEntry::empty(); MAX_SPACES],
            space_count: 0,
        }
    }

    /// Update battery telemetry and feed `raw_eta_mins` into the EWMA smoother.
    pub fn update_battery(&mut self, mut telemetry: BatteryTelemetry) {
        telemetry.percent = telemetry.percent.min(100);
        self.battery_ewma
            .push(telemetry.charge_state, telemetry.raw_eta_mins);
        self.battery = telemetry;
    }

    /// Current EWMA-smoothed battery ETA in minutes.
    #[inline]
    pub const fn battery_ewma_mins(&self) -> Option<u16> {
        self.battery_ewma.smoothed_mins()
    }

    /// Update audio route, volume, mute state, and peak level.
    pub fn update_audio(&mut self, mut telemetry: AudioTelemetry) {
        telemetry.volume_pct = telemetry.volume_pct.min(100);
        telemetry.peak_level = telemetry.peak_level.min(100);
        self.audio = telemetry;
    }

    /// Update network link and captive portal state.
    pub fn update_network(&mut self, telemetry: NetworkTelemetry) {
        self.network = telemetry;
    }

    /// Update Do-Not-Disturb state.
    pub fn update_dnd(&mut self, telemetry: DndTelemetry) {
        self.dnd = telemetry;
    }

    /// Replace the Space pill strip entries (clamped to `MAX_SPACES`).
    pub fn set_spaces(&mut self, entries: &[SpacePillEntry]) {
        let count = entries.len().min(MAX_SPACES);
        self.space_count = count;
        let mut i = 0;
        while i < count {
            self.spaces[i] = entries[i];
            i += 1;
        }
    }

    /// Mark `active_index` as the active Space in the strip.
    pub fn set_active_space(&mut self, active_index: u8) {
        let mut i = 0;
        while i < self.space_count {
            self.spaces[i].active = self.spaces[i].index == active_index;
            i += 1;
        }
    }

    /// Return the live Space pill slice.
    #[inline]
    pub fn spaces(&self) -> &[SpacePillEntry] {
        &self.spaces[..self.space_count]
    }

    /// Format the Battery % + EWMA ETA + Power Profile (`P`/`B`/`Q`) pill.
    pub fn battery_pill(&self) -> StatusPill {
        let mut text = PillText::new();
        let tone = match self.battery.charge_state {
            BatteryChargeState::AcOnly => {
                text.push_str("AC [");
                text.push_str(self.battery.profile.badge());
                text.push_byte(b']');
                PillTone::Normal
            }
            BatteryChargeState::Full => {
                text.push_u32(self.battery.percent as u32);
                text.push_str("% FULL [");
                text.push_str(self.battery.profile.badge());
                text.push_byte(b']');
                PillTone::Accent
            }
            BatteryChargeState::Charging => {
                text.push_byte(b'+');
                text.push_u32(self.battery.percent as u32);
                text.push_str("% ");
                if let Some(eta) = self.battery_ewma.smoothed_mins() {
                    text.push_eta_mins(eta);
                } else {
                    text.push_str("--");
                }
                text.push_str(" [");
                text.push_str(self.battery.profile.badge());
                text.push_byte(b']');
                PillTone::Accent
            }
            BatteryChargeState::Discharging => {
                text.push_u32(self.battery.percent as u32);
                text.push_str("% ");
                if let Some(eta) = self.battery_ewma.smoothed_mins() {
                    text.push_eta_mins(eta);
                } else {
                    text.push_str("--");
                }
                text.push_str(" [");
                text.push_str(self.battery.profile.badge());
                text.push_byte(b']');
                if self.battery.percent <= 10 {
                    PillTone::Critical
                } else if self.battery.percent <= 20 {
                    PillTone::Warning
                } else {
                    PillTone::Normal
                }
            }
        };

        StatusPill {
            kind: PillKind::Battery,
            tone,
            visible: true,
            text,
        }
    }

    /// Format the Audio Route (`BT`/`USB`/`HP`/`HDMI`/`SPK`) + mute / peak bar pill.
    pub fn audio_pill(&self) -> StatusPill {
        let mut text = PillText::new();
        text.push_str(self.audio.route.tag());
        let tone = if self.audio.muted {
            text.push_str(" MUTE");
            PillTone::Muted
        } else {
            text.push_byte(b' ');
            text.push_u32(self.audio.volume_pct as u32);
            text.push_str("% [");
            text.push_str(peak_bar_4(self.audio.peak_level));
            text.push_byte(b']');
            if self.audio.peak_level >= 95 {
                PillTone::Warning
            } else {
                PillTone::Normal
            }
        };

        StatusPill {
            kind: PillKind::Audio,
            tone,
            visible: true,
            text,
        }
    }

    /// Format the Network / Captive Portal status pill.
    pub fn network_pill(&self) -> StatusPill {
        let mut text = PillText::new();
        let tone = match self.network.kind {
            NetworkKind::Offline => {
                text.push_str("NET OFF");
                PillTone::Muted
            }
            NetworkKind::Ethernet { link_mbps } => {
                if self.network.captive_portal {
                    text.push_str("ETH PORTAL!");
                    PillTone::Warning
                } else {
                    text.push_str("ETH ");
                    if link_mbps >= 1000 && link_mbps % 1000 == 0 {
                        text.push_u32((link_mbps / 1000) as u32);
                        text.push_byte(b'G');
                    } else if link_mbps > 0 {
                        text.push_u32(link_mbps as u32);
                        text.push_byte(b'M');
                    } else {
                        text.push_str("UP");
                    }
                    PillTone::Normal
                }
            }
            NetworkKind::Wifi { signal_pct } => {
                if self.network.captive_portal {
                    text.push_str("WIFI PORTAL!");
                    PillTone::Warning
                } else {
                    text.push_str("WIFI ");
                    text.push_u32(signal_pct.min(100) as u32);
                    text.push_byte(b'%');
                    if signal_pct <= 25 {
                        PillTone::Warning
                    } else {
                        PillTone::Normal
                    }
                }
            }
            NetworkKind::Vpn => {
                if self.network.captive_portal {
                    text.push_str("VPN PORTAL!");
                    PillTone::Warning
                } else {
                    text.push_str("VPN");
                    PillTone::Accent
                }
            }
        };

        StatusPill {
            kind: PillKind::Network,
            tone,
            visible: true,
            text,
        }
    }

    /// Format the Do-Not-Disturb indicator pill (hidden when DND is off).
    pub fn dnd_pill(&self) -> StatusPill {
        let mut text = PillText::new();
        if self.dnd.enabled {
            text.push_str("DND");
            if self.dnd.suppressed_count > 99 {
                text.push_str(" (99+)");
            } else if self.dnd.suppressed_count > 0 {
                text.push_str(" (");
                text.push_u32(self.dnd.suppressed_count as u32);
                text.push_byte(b')');
            }
        }
        StatusPill {
            kind: PillKind::DoNotDisturb,
            tone: PillTone::Accent,
            visible: self.dnd.enabled,
            text,
        }
    }

    /// Format the compact Active Space pill strip (e.g. `"[1:Main] 2:Code 3:Web!"`).
    pub fn format_space_strip(&self) -> StripText {
        let mut strip = StripText::new();
        let mut i = 0;
        while i < self.space_count {
            if i > 0 {
                strip.push_byte(b' ');
            }
            let sp = &self.spaces[i];
            if sp.active {
                strip.push_byte(b'[');
            }
            strip.push_u32((sp.index as u32).saturating_add(1));
            let label = sp.label();
            if !label.is_empty() {
                strip.push_byte(b':');
                strip.push_str(label);
            }
            if sp.urgent {
                strip.push_byte(b'!');
            }
            if sp.active {
                strip.push_byte(b']');
            }
            i += 1;
        }
        strip
    }

    /// Count how many right-side telemetry pills are currently visible.
    pub fn visible_telemetry_count(&self) -> usize {
        let mut count = 3; // battery, audio, network are always visible
        if self.dnd.enabled {
            count += 1;
        }
        if self.space_count > 0 {
            count += 1;
        }
        count
    }

    /// Format the full single-line SilkBar status summary (Space strip + telemetry pills).
    pub fn format_summary(&self) -> SummaryText {
        let mut out = SummaryText::new();
        let strip = self.format_space_strip();
        if !strip.is_empty() {
            out.push_str(strip.as_str());
            out.push_str(" | ");
        }

        let pills = [
            self.network_pill(),
            self.audio_pill(),
            self.battery_pill(),
            self.dnd_pill(),
        ];

        let mut first = true;
        for pill in &pills {
            if !pill.visible || pill.text.is_empty() {
                continue;
            }
            if !first {
                out.push_str(" | ");
            }
            out.push_str(pill.as_str());
            first = false;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_ewma_eta_and_power_profile_badges() {
        let mut bar = StatusPillBar::new();

        // AC-only default.
        let ac = bar.battery_pill();
        assert_eq!(ac.as_str(), "AC [B]");
        assert_eq!(ac.tone, PillTone::Normal);

        // Discharging with EWMA smoothing across multiple samples.
        bar.update_battery(BatteryTelemetry {
            percent: 82,
            charge_state: BatteryChargeState::Discharging,
            raw_eta_mins: Some(120),
            profile: PowerProfile::Balanced,
        });
        assert_eq!(bar.battery_ewma_mins(), Some(120));
        assert_eq!(bar.battery_pill().as_str(), "82% 2h00m [B]");

        // Sudden spike to 200m is smoothed: (3*120 + 200)/4 = 140m = 2h20m.
        bar.update_battery(BatteryTelemetry {
            percent: 81,
            charge_state: BatteryChargeState::Discharging,
            raw_eta_mins: Some(200),
            profile: PowerProfile::Quiet,
        });
        assert_eq!(bar.battery_ewma_mins(), Some(140));
        assert_eq!(bar.battery_pill().as_str(), "81% 2h20m [Q]");

        // Transition to Charging resets EWMA immediately.
        bar.update_battery(BatteryTelemetry {
            percent: 64,
            charge_state: BatteryChargeState::Charging,
            raw_eta_mins: Some(45),
            profile: PowerProfile::Performance,
        });
        assert_eq!(bar.battery_ewma_mins(), Some(45));
        let chg = bar.battery_pill();
        assert_eq!(chg.as_str(), "+64% 45m [P]");
        assert_eq!(chg.tone, PillTone::Accent);

        // Low and critical battery tones.
        bar.update_battery(BatteryTelemetry {
            percent: 18,
            charge_state: BatteryChargeState::Discharging,
            raw_eta_mins: Some(25),
            profile: PowerProfile::Quiet,
        });
        assert_eq!(bar.battery_pill().tone, PillTone::Warning);

        bar.update_battery(BatteryTelemetry {
            percent: 8,
            charge_state: BatteryChargeState::Discharging,
            raw_eta_mins: None,
            profile: PowerProfile::Quiet,
        });
        let crit = bar.battery_pill();
        assert_eq!(crit.tone, PillTone::Critical);
        assert_eq!(crit.as_str(), "8% 25m [Q]");

        // Full battery.
        bar.update_battery(BatteryTelemetry {
            percent: 100,
            charge_state: BatteryChargeState::Full,
            raw_eta_mins: None,
            profile: PowerProfile::Performance,
        });
        assert_eq!(bar.battery_pill().as_str(), "100% FULL [P]");
    }

    #[test]
    fn audio_routes_mute_and_peak_bar() {
        let mut bar = StatusPillBar::new();

        let routes = [
            (AudioRoute::Bluetooth, "BT"),
            (AudioRoute::Usb, "USB"),
            (AudioRoute::Headphones, "HP"),
            (AudioRoute::Hdmi, "HDMI"),
            (AudioRoute::Speaker, "SPK"),
        ];
        for (route, tag) in routes {
            bar.update_audio(AudioTelemetry {
                route,
                volume_pct: 75,
                muted: false,
                peak_level: 50,
            });
            let pill = bar.audio_pill();
            assert!(pill.as_str().starts_with(tag));
            assert!(pill.as_str().ends_with(" 75% [||..]"));
            assert_eq!(pill.tone, PillTone::Normal);
        }

        // Peak bar levels and clipping warning.
        assert_eq!(peak_bar_4(0), "....");
        assert_eq!(peak_bar_4(12), "|...");
        assert_eq!(peak_bar_4(40), "||..");
        assert_eq!(peak_bar_4(70), "|||.");
        assert_eq!(peak_bar_4(98), "||||");

        bar.update_audio(AudioTelemetry {
            route: AudioRoute::Headphones,
            volume_pct: 90,
            muted: false,
            peak_level: 98,
        });
        assert_eq!(bar.audio_pill().as_str(), "HP 90% [||||]");
        assert_eq!(bar.audio_pill().tone, PillTone::Warning);

        // Muted state suppresses peak meter and uses Muted tone.
        bar.update_audio(AudioTelemetry {
            route: AudioRoute::Bluetooth,
            volume_pct: 75,
            muted: true,
            peak_level: 80,
        });
        let muted = bar.audio_pill();
        assert_eq!(muted.as_str(), "BT MUTE");
        assert_eq!(muted.tone, PillTone::Muted);
    }

    #[test]
    fn network_and_captive_portal_states() {
        let mut bar = StatusPillBar::new();

        assert_eq!(bar.network_pill().as_str(), "NET OFF");
        assert_eq!(bar.network_pill().tone, PillTone::Muted);

        bar.update_network(NetworkTelemetry {
            kind: NetworkKind::Ethernet { link_mbps: 1000 },
            captive_portal: false,
        });
        assert_eq!(bar.network_pill().as_str(), "ETH 1G");

        bar.update_network(NetworkTelemetry {
            kind: NetworkKind::Wifi { signal_pct: 84 },
            captive_portal: false,
        });
        assert_eq!(bar.network_pill().as_str(), "WIFI 84%");
        assert_eq!(bar.network_pill().tone, PillTone::Normal);

        // Captive portal overrides normal link with Warning tone.
        bar.update_network(NetworkTelemetry {
            kind: NetworkKind::Wifi { signal_pct: 84 },
            captive_portal: true,
        });
        let portal = bar.network_pill();
        assert_eq!(portal.as_str(), "WIFI PORTAL!");
        assert_eq!(portal.tone, PillTone::Warning);

        bar.update_network(NetworkTelemetry {
            kind: NetworkKind::Vpn,
            captive_portal: false,
        });
        assert_eq!(bar.network_pill().as_str(), "VPN");
        assert_eq!(bar.network_pill().tone, PillTone::Accent);
    }

    #[test]
    fn dnd_indicator_and_space_pill_strip_and_summary() {
        let mut bar = StatusPillBar::new();

        // DND off -> hidden.
        assert!(!bar.dnd_pill().visible);
        assert!(bar.dnd_pill().as_str().is_empty());
        assert_eq!(bar.visible_telemetry_count(), 3);

        // DND on with suppressed notifications.
        bar.update_dnd(DndTelemetry {
            enabled: true,
            suppressed_count: 3,
        });
        let dnd = bar.dnd_pill();
        assert!(dnd.visible);
        assert_eq!(dnd.as_str(), "DND (3)");

        bar.update_dnd(DndTelemetry {
            enabled: true,
            suppressed_count: 150,
        });
        assert_eq!(bar.dnd_pill().as_str(), "DND (99+)");

        // Space strip formatting + active switching.
        let spaces = [
            SpacePillEntry::new(0, "Main", true, false, 3),
            SpacePillEntry::new(1, "Code", false, false, 2),
            SpacePillEntry::new(2, "Web", false, true, 1),
            SpacePillEntry::new(3, "Media", false, false, 0),
        ];
        bar.set_spaces(&spaces);
        assert_eq!(
            bar.format_space_strip().as_str(),
            "[1:Main] 2:Code 3:Web! 4:Media"
        );
        assert_eq!(bar.visible_telemetry_count(), 5);

        bar.set_active_space(1);
        assert_eq!(
            bar.format_space_strip().as_str(),
            "1:Main [2:Code] 3:Web! 4:Media"
        );

        // Full summary combines Space strip + Network + Audio + Battery + DND.
        bar.update_network(NetworkTelemetry {
            kind: NetworkKind::Wifi { signal_pct: 92 },
            captive_portal: false,
        });
        bar.update_audio(AudioTelemetry {
            route: AudioRoute::Usb,
            volume_pct: 60,
            muted: false,
            peak_level: 30,
        });
        bar.update_battery(BatteryTelemetry {
            percent: 77,
            charge_state: BatteryChargeState::Discharging,
            raw_eta_mins: Some(185),
            profile: PowerProfile::Balanced,
        });
        bar.update_dnd(DndTelemetry {
            enabled: true,
            suppressed_count: 0,
        });
        assert_eq!(
            bar.format_summary().as_str(),
            "1:Main [2:Code] 3:Web! 4:Media | WIFI 92% | USB 60% [||..] | 77% 3h05m [B] | DND"
        );
    }
}
