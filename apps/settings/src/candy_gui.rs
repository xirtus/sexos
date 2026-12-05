// SPDX-License-Identifier: GPL-3.0-only
//! Flagship macOS Ventura/Sequoia Dark-Mode Noir GUI for Tatami (`apps/settings`).
//!
//! Renders a `#0B0D12` left sidebar (search pill, SexOS machine card, 11 color-badged
//! categories), `#11141D` main canvas with `#181C28` grouped rounded cards and `1px`
//! `#262D3F` top specular borders, Geist Sans proportional typography, smooth macOS
//! pill toggles, 4 Accent Tints, interactive sliders & segmented selectors, About This
//! SexOS Lips hero card, and the graphical GPT partition installer — zero heap allocation.

#[path = "noir_ui.rs"]
pub mod noir_ui;
#[path = "panes.rs"]
pub mod panes;
#[path = "languages.rs"]
pub mod languages;

pub use noir_ui::{
    draw_mono, draw_noir_card, draw_noir_slider, draw_noir_toggle, draw_noir_well, draw_sans,
    draw_sans_bold, draw_sans_sm, draw_sexos_lips, draw_sidebar_badge, fill_solid, noir_palette,
    Glyphs, Icon, ACCENT_TINTS,
};
#[cfg(test)]
pub use noir_ui::{NOIR_CANVAS, NOIR_CARD, NOIR_SIDEBAR, NOIR_TOP_SPECULAR};

use sex_config::account::{Picture, COLOURS as AVATAR_COLOURS, NAME_MAX};
use sex_config::{id, Config, Key, Kind, KEYS, LAYOUTS, ZONES};
use sex_theme::candy_ui::{
    button_text_color, draw_candy_badge, draw_candy_button, draw_candy_panel, draw_candy_selection_row, draw_candy_toggle,
    draw_candy_swatch, fill_rounded_rect, mix_rgb, ButtonState, ButtonStyle, CandyPalette,
};
use sex_theme::Mode;

use crate::about::Facts as KernelFacts;
use crate::facts;
use crate::grants;
use crate::model::{self, Model};
use crate::setup::{self, Setup, Step};
use crate::updates::{self, DotfilesConfig, UpdateCheckResult, DOTFILES_PLACEHOLDER};

/// Monospace cell of the Updates text fields (from the Candy Updates panel).
const CELL_W: usize = 8;
const CELL_H: usize = 16;
pub const SIDEBAR_W: i32 = 236;
pub const HEADER_H: i32 = 48;
pub const STATUS_H: i32 = 26;
pub const MAX_HITS: usize = 192;

/// Window corner radius presets (in px).
pub const CORNER_RADII: [(&str, u8); 3] = [("4 px", 4), ("8 px", 8), ("12 px", 12)];

/// Tab bar visual style presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabBarStyle {
    SilkPill,
    Classic,
}
impl TabBarStyle {
    pub const fn label(self) -> &'static str {
        match self {
            TabBarStyle::SilkPill => "SilkBar Pill",
            TabBarStyle::Classic => "Classic",
        }
    }
}

/// Window tiling behavior presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TilingStyle {
    HybridCandy,
    HyprlandMaster,
    KdeFloat,
}
impl TilingStyle {
    pub const fn label(self) -> &'static str {
        match self {
            TilingStyle::HybridCandy => "Hybrid",
            TilingStyle::HyprlandMaster => "Hyprland Tile",
            TilingStyle::KdeFloat => "Floating",
        }
    }
}

/// SilkBar window close button behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseBehavior {
    QuitApp,
    MinimizeDock,
    AskFirst,
}
impl CloseBehavior {
    pub const fn label(self) -> &'static str {
        match self {
            CloseBehavior::QuitApp => "Quit App",
            CloseBehavior::MinimizeDock => "Minimize",
            CloseBehavior::AskFirst => "Ask First",
        }
    }
}

/// Hotkey profile presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeybindProfile {
    HyprlandKde,
    HyprlandPure,
    KdeClassic,
}
impl KeybindProfile {
    pub const fn label(self) -> &'static str {
        match self {
            KeybindProfile::HyprlandKde => "Hyprland + KDE",
            KeybindProfile::HyprlandPure => "Hyprland",
            KeybindProfile::KdeClassic => "KDE Classic",
        }
    }
}

/// One-click desktop look presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePreset {
    pub name: &'static str,
    pub subtitle: &'static str,
    pub theme: i32,
    pub accent: i32,
    pub reduce_transparency: i32,
    pub animations: i32,
    pub corner_radius_idx: usize,
    pub tab_bar: TabBarStyle,
    pub tiling: TilingStyle,
    pub keybinds: KeybindProfile,
}

pub const PROFILES: [ProfilePreset; 4] = [
    ProfilePreset {
        name: "SexOS Noir Rose",
        subtitle: "Dark theme, SexOS Rose tint, frosted glass",
        theme: 1,
        accent: 0x00F4_3F5E,
        reduce_transparency: 0,
        animations: 1,
        corner_radius_idx: 2,
        tab_bar: TabBarStyle::SilkPill,
        tiling: TilingStyle::HybridCandy,
        keybinds: KeybindProfile::HyprlandKde,
    },
    ProfilePreset {
        name: "Noir Lavender",
        subtitle: "Dark theme, Noir Lavender tint, frosted glass",
        theme: 1,
        accent: 0x00A7_8BFA,
        reduce_transparency: 0,
        animations: 1,
        corner_radius_idx: 2,
        tab_bar: TabBarStyle::SilkPill,
        tiling: TilingStyle::HybridCandy,
        keybinds: KeybindProfile::HyprlandKde,
    },
    ProfilePreset {
        name: "Ice Cyan Studio",
        subtitle: "Dark theme, Ice Cyan tint, frosted glass",
        theme: 1,
        accent: 0x0038_BDF8,
        reduce_transparency: 0,
        animations: 1,
        corner_radius_idx: 0,
        tab_bar: TabBarStyle::SilkPill,
        tiling: TilingStyle::HyprlandMaster,
        keybinds: KeybindProfile::HyprlandPure,
    },
    ProfilePreset {
        name: "Graphite Minimal",
        subtitle: "Graphite tint, opaque surfaces, calm motion",
        theme: 1,
        accent: 0x0064_748B,
        reduce_transparency: 1,
        animations: 1,
        corner_radius_idx: 1,
        tab_bar: TabBarStyle::Classic,
        tiling: TilingStyle::KdeFloat,
        keybinds: KeybindProfile::KdeClassic,
    },
];

pub const HOTKEY_ROWS: [(&str, &str, &str); 8] = [
    ("Super + Enter", "Launch Spindle terminal", "Hyprland"),
    ("Super + Q / Alt + F4", "Close focused window", "Hyprland + KDE"),
    ("Super + 1..9", "Switch workspace / space", "Hyprland + KDE"),
    ("Alt + Tab / Super + J/K", "Cycle window focus", "KDE + Hyprland"),
    ("Super + F / F11", "Toggle fullscreen / zoom", "Hyprland + KDE"),
    ("Super + V", "Toggle floating / tiled mode", "Hyprland"),
    ("Super + Esc / Ctrl+Alt+L", "Lock session immediately", "KDE + Hyprland"),
    ("Super + D / Space", "Open SilkBar Spotlight", "Noir Desktop"),
];

pub const MAX_INSTALL_PARTS: usize = 16;
pub const MIN_INSTALL_SECTORS: u64 = 1536 * 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskPartKind {
    Esp,
    Msr,
    Windows,
    Linux,
    SexOs,
    FreeSpace,
    Other,
}

impl DiskPartKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Esp => "ESP",
            Self::Msr => "MSR",
            Self::Windows => "Windows",
            Self::Linux => "Linux",
            Self::SexOs => "SexOS",
            Self::FreeSpace => "Free Space",
            Self::Other => "Other",
        }
    }

    pub const fn color(self) -> u32 {
        match self {
            Self::Esp => 0x00F5_9E0B,
            Self::Msr => 0x0064_748B,
            Self::Windows => 0x0038_BDF8,
            Self::Linux => 0x0010_B981,
            Self::SexOs => 0x00F4_3F5E,
            Self::FreeSpace => 0x0047_5569,
            Self::Other => 0x00A7_8BFA,
        }
    }

    pub fn from_code(code: &[u8]) -> Self {
        match code {
            b"esp" => Self::Esp,
            b"msr" => Self::Msr,
            b"win" => Self::Windows,
            b"lin" => Self::Linux,
            b"sex" => Self::SexOs,
            b"free" => Self::FreeSpace,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskPartRow {
    pub part_num: u16,
    pub kind: DiskPartKind,
    pub first_lba: u64,
    pub sectors: u64,
    pub replaceable: bool,
    pub name: [u8; 32],
    pub name_len: usize,
}

impl DiskPartRow {
    pub const EMPTY: Self = Self {
        part_num: 0,
        kind: DiskPartKind::Other,
        first_lba: 0,
        sectors: 0,
        replaceable: false,
        name: [0; 32],
        name_len: 0,
    };

    pub fn new(part_num: u16, kind: DiskPartKind, first_lba: u64, sectors: u64, replaceable: bool, label: &[u8]) -> Self {
        let mut row = Self {
            part_num,
            kind,
            first_lba,
            sectors,
            replaceable: replaceable
                && !matches!(kind, DiskPartKind::Esp | DiskPartKind::Msr)
                && sectors >= MIN_INSTALL_SECTORS,
            name: [0; 32],
            name_len: 0,
        };
        let n = label.len().min(row.name.len());
        row.name[..n].copy_from_slice(&label[..n]);
        row.name_len = n;
        row
    }

    pub fn name_bytes(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

pub struct InstallState {
    pub total_sectors: u64,
    pub parts: [DiskPartRow; MAX_INSTALL_PARTS],
    pub part_count: usize,
    pub selected: Option<usize>,
    pub loaded: bool,
    pub plan_ready: bool,
    pub report: [u8; 512],
    pub report_len: usize,
}

impl InstallState {
    pub const fn new() -> Self {
        Self {
            total_sectors: 0,
            parts: [DiskPartRow::EMPTY; MAX_INSTALL_PARTS],
            part_count: 0,
            selected: None,
            loaded: false,
            plan_ready: false,
            report: [0; 512],
            report_len: 0,
        }
    }

    pub fn set_report(&mut self, bytes: &[u8]) {
        let n = bytes.len().min(self.report.len());
        self.report[..n].copy_from_slice(&bytes[..n]);
        self.report_len = n;
    }

    pub fn report_bytes(&self) -> &[u8] {
        &self.report[..self.report_len]
    }

    pub fn select_part(&mut self, idx: usize) -> bool {
        if idx < self.part_count && self.parts[idx].replaceable {
            self.selected = Some(idx);
            self.plan_ready = false;
            true
        } else {
            false
        }
    }

    pub fn selected_row(&self) -> Option<&DiskPartRow> {
        self.selected.and_then(|i| (i < self.part_count).then_some(&self.parts[i]))
    }

    pub fn parse_raw(&mut self, data: &[u8]) {
        self.total_sectors = 0;
        self.part_count = 0;
        self.selected = None;
        self.plan_ready = false;
        self.loaded = true;
        for line in data.split(|&b| b == b'\n') {
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix(b"DISK ") {
                self.total_sectors = parse_u64_ascii(rest);
            } else if let Some(rest) = line.strip_prefix(b"PART ") {
                if self.part_count >= MAX_INSTALL_PARTS {
                    continue;
                }
                let (num_b, r) = split_ws(rest);
                let (kind_b, r) = split_ws(r);
                let (first_b, r) = split_ws(r);
                let (sec_b, r) = split_ws(r);
                let (rep_b, name_b) = split_ws(r);
                let num = parse_u64_ascii(num_b) as u16;
                let kind = DiskPartKind::from_code(kind_b);
                let first = parse_u64_ascii(first_b);
                let sectors = parse_u64_ascii(sec_b);
                let replaceable = rep_b == b"1";
                let label = if name_b.is_empty() { kind.label().as_bytes() } else { name_b };
                self.parts[self.part_count] = DiskPartRow::new(num, kind, first, sectors, replaceable, label);
                self.part_count += 1;
            } else if let Some(rest) = line.strip_prefix(b"FREE ") {
                if self.part_count >= MAX_INSTALL_PARTS {
                    continue;
                }
                let (first_b, sec_b) = split_ws(rest);
                let first = parse_u64_ascii(first_b);
                let sectors = parse_u64_ascii(sec_b);
                self.parts[self.part_count] =
                    DiskPartRow::new(0, DiskPartKind::FreeSpace, first, sectors, true, b"Unallocated Free Space");
                self.part_count += 1;
            } else if line.starts_with(b"ERR ") {
                self.set_report(b"No GPT partition table found. Use Spindle `graft` for blank disks.");
            }
        }
        for i in 0..self.part_count {
            if self.parts[i].replaceable {
                self.selected = Some(i);
                break;
            }
        }
    }

    pub fn safety_summary(&self, out: &mut [u8; 160]) -> (usize, bool) {
        let mut n = 0usize;
        let mut push = |s: &[u8]| {
            let take = s.len().min(out.len().saturating_sub(n));
            out[n..n + take].copy_from_slice(&s[..take]);
            n += take;
        };
        let Some(row) = self.selected_row() else {
            push(b"Select a replaceable partition (>= 1.5 GiB) or Free Space. ESP, SexOS and tiny partitions are locked.");
            return (n, false);
        };
        let mut sz = [0u8; 16];
        let sz_len = format_size_short(row.sectors, &mut sz);
        if row.kind == DiskPartKind::FreeSpace {
            push(b"Will graft SexOS A/B + Store into Free Space (");
            push(&sz[..sz_len]);
            push(b"). All existing partitions remain untouched.");
            (n, false)
        } else {
            let mut num_buf = [0u8; 8];
            let num_len = format_u64_ascii(row.part_num as u64, &mut num_buf);
            push(b"Will replace ONLY Partition #");
            push(&num_buf[..num_len]);
            push(b" (");
            push(row.name_bytes());
            push(b", ");
            push(&sz[..sz_len]);
            push(b") with SexOS A/B + Store. All other partitions remain untouched.");
            (n, true)
        }
    }
}

fn split_ws(mut s: &[u8]) -> (&[u8], &[u8]) {
    while let Some(&b) = s.first() {
        if b == b' ' || b == b'\t' { s = &s[1..]; } else { break; }
    }
    let mut i = 0;
    while i < s.len() && s[i] != b' ' && s[i] != b'\t' {
        i += 1;
    }
    let head = &s[..i];
    let mut tail = &s[i..];
    while let Some(&b) = tail.first() {
        if b == b' ' || b == b'\t' { tail = &tail[1..]; } else { break; }
    }
    (head, tail)
}

fn parse_u64_ascii(s: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in s {
        if b.is_ascii_digit() { v = v.saturating_mul(10).saturating_add((b - b'0') as u64); } else { break; }
    }
    v
}

fn format_u64_ascii(mut v: u64, out: &mut [u8]) -> usize {
    let mut tmp = [0u8; 20];
    let mut k = 0;
    loop {
        tmp[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 { break; }
    }
    let mut n = 0;
    while k > 0 && n < out.len() {
        k -= 1;
        out[n] = tmp[k];
        n += 1;
    }
    n
}

fn format_size_short(sectors: u64, out: &mut [u8; 16]) -> usize {
    let mut n = 0usize;
    if sectors < 2048 * 1024 {
        let mib = sectors / 2048;
        n += format_u64_ascii(mib, &mut out[n..]);
        let suf = b" MiB";
        let take = suf.len().min(out.len() - n);
        out[n..n + take].copy_from_slice(&suf[..take]);
        n += take;
    } else {
        let gib = sectors / (2048 * 1024);
        let tenths = sectors % (2048 * 1024) * 10 / (2048 * 1024);
        n += format_u64_ascii(gib, &mut out[n..]);
        if n < out.len() { out[n] = b'.'; n += 1; }
        if n < out.len() { out[n] = b'0' + tenths as u8; n += 1; }
        let suf = b" GiB";
        let take = suf.len().min(out.len() - n);
        out[n..n + take].copy_from_slice(&suf[..take]);
        n += take;
    }
    n
}

/// Top-level macOS Noir System Settings sidebar categories + fallback schema view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidebarView {
    /// The person's own account: picture, name, password, sign-in options, Leeloo Passport.
    Accounts,
    Appearance,
    Network,
    Wifi,
    Bluetooth,
    Desktop,
    Sound,
    Display,
    Trackpad,
    Apps,
    Keyboard,
    /// Settings › Languages: spelling Language packs to graft and prune.
    Languages,
    /// Language & Region: the language, formats and keyboard, with samples.
    Language,
    Accessibility,
    Power,
    DateTime,
    Privacy,
    Install,
    Updates,
    About,
    /// Schema page navigated directly via `PgUp`/`PgDn`/`Tab`.
    SystemPage(usize),
}

/// Maximum saved Wi-Fi networks shared with Spindle (`/data/wifi.conf`).
pub const MAX_WIFI_KNOWN: usize = 16;
/// Maximum visible scanned Wi-Fi networks tracked in Tatami Settings.
pub const MAX_WIFI_SCAN: usize = 12;
/// Maximum serialized byte size for `/data/wifi.conf`.
pub const WIFI_CONF_MAX: usize = 2048;
/// Shared Wi-Fi configuration file path.
pub const WIFI_CONF_PATH: &[u8] = b"/data/wifi.conf";

/// Active text field focus in the Wi-Fi Quick Join form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiFieldFocus {
    None,
    Ssid,
    Password,
}

/// One saved Wi-Fi network entry from `/data/wifi.conf`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiKnownEntry {
    pub ssid: [u8; 32],
    pub ssid_len: usize,
    pub pass: [u8; 63],
    pub pass_len: usize,
}

impl WifiKnownEntry {
    pub const EMPTY: Self = Self {
        ssid: [0; 32],
        ssid_len: 0,
        pass: [0; 63],
        pass_len: 0,
    };

    pub fn from_slices(ssid: &[u8], pass: &[u8]) -> Option<Self> {
        if ssid.is_empty() || ssid.len() > 32 || pass.len() > 63 {
            return None;
        }
        let mut e = Self::EMPTY;
        e.ssid[..ssid.len()].copy_from_slice(ssid);
        e.ssid_len = ssid.len();
        e.pass[..pass.len()].copy_from_slice(pass);
        e.pass_len = pass.len();
        Some(e)
    }

    pub fn ssid_bytes(&self) -> &[u8] {
        &self.ssid[..self.ssid_len]
    }

    pub fn pass_bytes(&self) -> &[u8] {
        &self.pass[..self.pass_len]
    }
}

/// One visible scanned Wi-Fi network from `sexnet`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiScanEntry {
    pub scan_idx: u16,
    pub ssid: [u8; 32],
    pub ssid_len: usize,
    pub rssi: i8,
    pub channel: u8,
    pub security: u8,
}

impl WifiScanEntry {
    pub const EMPTY: Self = Self {
        scan_idx: 0,
        ssid: [0; 32],
        ssid_len: 0,
        rssi: 0,
        channel: 0,
        security: 0,
    };

    pub fn ssid_bytes(&self) -> &[u8] {
        &self.ssid[..self.ssid_len]
    }
}

/// Zero-heap state for the Candy Lavender Wi-Fi & Network Manager page.
pub struct WifiState {
    pub loaded: bool,
    pub connected: bool,
    pub status_label: [u8; 64],
    pub status_label_len: usize,
    pub active_ssid: [u8; 32],
    pub active_ssid_len: usize,
    pub ip_text: [u8; 32],
    pub ip_text_len: usize,
    pub signal_rssi: i8,
    pub known: [WifiKnownEntry; MAX_WIFI_KNOWN],
    pub known_count: usize,
    pub scanned: [WifiScanEntry; MAX_WIFI_SCAN],
    pub scan_count: usize,
    pub focus: WifiFieldFocus,
    pub form_ssid: [u8; 32],
    pub form_ssid_len: usize,
    pub form_pass: [u8; 63],
    pub form_pass_len: usize,
}

impl WifiState {
    pub const fn new() -> Self {
        Self {
            loaded: false,
            connected: false,
            status_label: [0; 64],
            status_label_len: 0,
            active_ssid: [0; 32],
            active_ssid_len: 0,
            ip_text: [0; 32],
            ip_text_len: 0,
            signal_rssi: 0,
            known: [WifiKnownEntry::EMPTY; MAX_WIFI_KNOWN],
            known_count: 0,
            scanned: [WifiScanEntry::EMPTY; MAX_WIFI_SCAN],
            scan_count: 0,
            focus: WifiFieldFocus::None,
            form_ssid: [0; 32],
            form_ssid_len: 0,
            form_pass: [0; 63],
            form_pass_len: 0,
        }
    }

    pub fn set_status(&mut self, msg: &[u8]) {
        let n = msg.len().min(self.status_label.len());
        self.status_label[..n].copy_from_slice(&msg[..n]);
        self.status_label_len = n;
    }

    pub fn status_bytes(&self) -> &[u8] {
        if self.status_label_len > 0 {
            &self.status_label[..self.status_label_len]
        } else if self.connected {
            b"Connected"
        } else {
            b"Disconnected"
        }
    }

    pub fn set_active_ssid(&mut self, ssid: &[u8]) {
        let n = ssid.len().min(self.active_ssid.len());
        self.active_ssid[..n].copy_from_slice(&ssid[..n]);
        self.active_ssid_len = n;
    }

    pub fn set_ip(&mut self, ip: &[u8]) {
        let n = ip.len().min(self.ip_text.len());
        self.ip_text[..n].copy_from_slice(&ip[..n]);
        self.ip_text_len = n;
    }

    pub fn ip_bytes(&self) -> &[u8] {
        if self.ip_text_len > 0 {
            &self.ip_text[..self.ip_text_len]
        } else {
            b"--"
        }
    }

    pub fn signal_quality_label(rssi: i8) -> &'static [u8] {
        if rssi == 0 {
            b"--"
        } else if rssi >= -55 {
            b"Excellent"
        } else if rssi >= -67 {
            b"Good"
        } else if rssi >= -78 {
            b"Fair"
        } else {
            b"Weak"
        }
    }

    pub fn find_known(&self, ssid: &[u8]) -> Option<usize> {
        self.known[..self.known_count]
            .iter()
            .position(|e| e.ssid_bytes() == ssid)
    }

    /// Parses `/data/wifi.conf` in either multi-network (`ssid=<SSID>\tpass=<PASS>\n`)
    /// or legacy 2-line (`<SSID>\n<PASS>\n` / `<SSID>\n`) format.
    pub fn parse_wifi_conf(&mut self, data: &[u8]) {
        self.known_count = 0;
        self.loaded = true;
        fn trim_cr(s: &[u8]) -> &[u8] {
            if let [rest @ .., b'\r'] = s { rest } else { s }
        }
        let has_kv = data.split(|&b| b == b'\n').map(trim_cr).any(|l| l.starts_with(b"ssid="));
        if has_kv {
            for raw in data.split(|&b| b == b'\n') {
                let line = trim_cr(raw);
                if line.is_empty() || line[0] == b'#' {
                    continue;
                }
                let Some(rest) = line.strip_prefix(b"ssid=") else { continue };
                let (ssid, pass) = if let Some(pos) = rest.windows(6).position(|w| w == b"\tpass=") {
                    (&rest[..pos], &rest[pos + 6..])
                } else if let Some(pos) = rest.iter().position(|&b| b == b'\t') {
                    let tail = &rest[pos + 1..];
                    (&rest[..pos], tail.strip_prefix(b"pass=").unwrap_or(tail))
                } else {
                    (rest, &b""[..])
                };
                if self.find_known(ssid).is_some() || self.known_count >= MAX_WIFI_KNOWN {
                    continue;
                }
                if let Some(entry) = WifiKnownEntry::from_slices(ssid, pass) {
                    self.known[self.known_count] = entry;
                    self.known_count += 1;
                }
            }
            return;
        }
        // Legacy 2-line fallback: `<ssid>\n<pass>\n` or `<ssid>\n`.
        let mut lines = data.split(|&b| b == b'\n').map(trim_cr);
        let Some(line1) = lines.next() else { return };
        if line1.is_empty() || line1.len() > 32 {
            return;
        }
        let line2 = lines.next().unwrap_or(b"");
        if line2.len() <= 63 {
            if let Some(entry) = WifiKnownEntry::from_slices(line1, line2) {
                self.known[0] = entry;
                self.known_count = 1;
            }
        }
    }

    /// Serializes known networks as `ssid=<SSID>\tpass=<PASS>\n` (MRU first).
    pub fn serialize_wifi_conf(&self, out: &mut [u8]) -> usize {
        let mut at = 0;
        let put = |out: &mut [u8], at: &mut usize, bytes: &[u8]| {
            let take = bytes.len().min(out.len().saturating_sub(*at));
            out[*at..*at + take].copy_from_slice(&bytes[..take]);
            *at += take;
        };
        for entry in &self.known[..self.known_count] {
            put(out, &mut at, b"ssid=");
            put(out, &mut at, entry.ssid_bytes());
            put(out, &mut at, b"\tpass=");
            put(out, &mut at, entry.pass_bytes());
            put(out, &mut at, b"\n");
        }
        at
    }

    /// Upserts `(ssid, pass)` to the top (MRU index 0) of the known networks list.
    pub fn upsert_known(&mut self, ssid: &[u8], pass: &[u8]) -> bool {
        let Some(entry) = WifiKnownEntry::from_slices(ssid, pass) else {
            return false;
        };
        if let Some(idx) = self.find_known(ssid) {
            for i in (1..=idx).rev() {
                self.known[i] = self.known[i - 1];
            }
            self.known[0] = entry;
            return true;
        }
        let shift_end = self.known_count.min(MAX_WIFI_KNOWN - 1);
        for i in (1..=shift_end).rev() {
            self.known[i] = self.known[i - 1];
        }
        self.known[0] = entry;
        if self.known_count < MAX_WIFI_KNOWN {
            self.known_count += 1;
        }
        true
    }

    /// Removes known network at `idx`.
    pub fn forget_known(&mut self, idx: usize) -> bool {
        if idx >= self.known_count {
            return false;
        }
        for i in idx + 1..self.known_count {
            self.known[i - 1] = self.known[i];
        }
        self.known_count -= 1;
        self.known[self.known_count] = WifiKnownEntry::EMPTY;
        true
    }

    /// Populates the quick-join form from scanned network `idx`.
    pub fn select_scanned(&mut self, idx: usize) -> bool {
        if idx >= self.scan_count {
            return false;
        }
        let s = self.scanned[idx];
        self.form_ssid = s.ssid;
        self.form_ssid_len = s.ssid_len;
        self.form_pass = [0; 63];
        self.form_pass_len = 0;
        self.focus = if s.security == 0 {
            WifiFieldFocus::Ssid
        } else {
            WifiFieldFocus::Password
        };
        true
    }

    /// Appends a printable ASCII character to the focused quick-join input field.
    pub fn type_char(&mut self, c: u8) -> bool {
        if !(0x20..0x7F).contains(&c) {
            return false;
        }
        match self.focus {
            WifiFieldFocus::Ssid => {
                if self.form_ssid_len < self.form_ssid.len() {
                    self.form_ssid[self.form_ssid_len] = c;
                    self.form_ssid_len += 1;
                    true
                } else {
                    false
                }
            }
            WifiFieldFocus::Password => {
                if self.form_pass_len < self.form_pass.len() {
                    self.form_pass[self.form_pass_len] = c;
                    self.form_pass_len += 1;
                    true
                } else {
                    false
                }
            }
            WifiFieldFocus::None => false,
        }
    }

    /// Deletes the last byte from the focused quick-join input field.
    pub fn backspace(&mut self) -> bool {
        match self.focus {
            WifiFieldFocus::Ssid if self.form_ssid_len > 0 => {
                self.form_ssid_len -= 1;
                self.form_ssid[self.form_ssid_len] = 0;
                true
            }
            WifiFieldFocus::Password if self.form_pass_len > 0 => {
                self.form_pass_len -= 1;
                self.form_pass[self.form_pass_len] = 0;
                true
            }
            _ => false,
        }
    }

    pub fn form_ssid_bytes(&self) -> &[u8] {
        &self.form_ssid[..self.form_ssid_len]
    }

    pub fn form_pass_bytes(&self) -> &[u8] {
        &self.form_pass[..self.form_pass_len]
    }
}

pub struct SidebarItem {
    pub label: &'static str,
    pub view: SidebarView,
    pub icon: Icon,
    pub badge_color: u32,
    /// The schema page Tatami's keyboard model follows for this pane.
    pub schema_section: &'static str,
    /// A small gap above this row groups the sidebar, as macOS does.
    pub gap: bool,
}

pub const SIDEBAR_ITEMS: [SidebarItem; 19] = [
    SidebarItem { label: "Wi-Fi", view: SidebarView::Wifi, icon: Icon::Network, badge_color: 0x003B_82F6, schema_section: "privacy", gap: false },
    SidebarItem { label: "Bluetooth", view: SidebarView::Bluetooth, icon: Icon::Bluetooth, badge_color: 0x0025_63EB, schema_section: "bluetooth", gap: false },
    SidebarItem { label: "Appearance", view: SidebarView::Appearance, icon: Icon::Appearance, badge_color: 0x0033_3A4D, schema_section: "appearance", gap: true },
    SidebarItem { label: "Desktop & Widgets", view: SidebarView::Desktop, icon: Icon::Desktop, badge_color: 0x0014_B8A6, schema_section: "desktop", gap: false },
    SidebarItem { label: "Displays", view: SidebarView::Display, icon: Icon::Display, badge_color: 0x000E_A5E9, schema_section: "display", gap: false },
    SidebarItem { label: "Sound", view: SidebarView::Sound, icon: Icon::Sound, badge_color: 0x00EF_4444, schema_section: "sound", gap: false },
    SidebarItem { label: "Trackpad & Mouse", view: SidebarView::Trackpad, icon: Icon::Trackpad, badge_color: 0x0064_748B, schema_section: "pointer", gap: true },
    SidebarItem { label: "Keyboard", view: SidebarView::Keyboard, icon: Icon::Keyboard, badge_color: 0x0063_66F1, schema_section: "keyboard", gap: false },
    SidebarItem { label: "Languages", view: SidebarView::Languages, icon: Icon::Globe, badge_color: 0x000D_9488, schema_section: "keyboard", gap: false },
    SidebarItem { label: "Language & Region", view: SidebarView::Language, icon: Icon::Globe, badge_color: 0x0007_89C9, schema_section: "locale", gap: false },
    SidebarItem { label: "Accessibility", view: SidebarView::Accessibility, icon: Icon::Accessibility, badge_color: 0x0022_77F6, schema_section: "accessibility", gap: false },
    SidebarItem { label: "Lock Screen & Power", view: SidebarView::Power, icon: Icon::Power, badge_color: 0x0016_A34A, schema_section: "session", gap: true },
    SidebarItem { label: "Users & Accounts", view: SidebarView::Accounts, icon: Icon::Person, badge_color: 0x00DB_2777, schema_section: "privacy", gap: false },
    SidebarItem { label: "Date & Time", view: SidebarView::DateTime, icon: Icon::Clock, badge_color: 0x0071_7A8C, schema_section: "time", gap: false },
    SidebarItem { label: "Privacy & Security", view: SidebarView::Privacy, icon: Icon::Privacy, badge_color: 0x0010_B981, schema_section: "privacy", gap: false },
    SidebarItem { label: "Apps & Notifications", view: SidebarView::Apps, icon: Icon::Apps, badge_color: 0x00A8_55F7, schema_section: "open", gap: false },
    SidebarItem { label: "Storage", view: SidebarView::Install, icon: Icon::Storage, badge_color: 0x00F5_9E0B, schema_section: "storage", gap: true },
    SidebarItem { label: "Software Update", view: SidebarView::Updates, icon: Icon::Update, badge_color: 0x0038_BDF8, schema_section: "updates", gap: false },
    SidebarItem { label: "About", view: SidebarView::About, icon: Icon::About, badge_color: 0x00F4_3F5E, schema_section: "setup", gap: false },
];

impl SidebarView {
    /// The pane that shows a schema section's settings.
    pub fn from_section(sec: &str, idx: usize) -> Self {
        match sec {
            "storage" => return SidebarView::Install,
            "updates" => return SidebarView::Updates,
            "setup" => return SidebarView::About,
            "privacy" => return SidebarView::Privacy,
            _ => {}
        }
        KEYS.iter().find(|k| k.section() == sec).and_then(|k| panes::pane_of(k.id)).unwrap_or(SidebarView::SystemPage(idx))
    }

    pub fn active_sidebar_idx(self) -> usize {
        let view = match self {
            SidebarView::Network => SidebarView::Wifi,
            SidebarView::SystemPage(idx) => {
                let (pages, n) = model::pages();
                if idx >= n { return usize::MAX; }
                match SidebarView::from_section(pages[idx], idx) { SidebarView::SystemPage(_) => return usize::MAX, v => v }
            }
            v => v,
        };
        SIDEBAR_ITEMS.iter().position(|it| it.view == view).unwrap_or(usize::MAX)
    }
}
/// Snapshot of editable desktop preferences for one-click Undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrefSnapshot {
    pub theme: i32,
    pub accent: i32,
    pub reduce_transparency: i32,
    pub animations: i32,
    pub corner_radius_idx: usize,
    pub tab_bar: TabBarStyle,
    pub tiling: TilingStyle,
    pub keybinds: KeybindProfile,
}

pub const SYSTEM_REPO: &str = "xirtus/sexos";
pub const DOTFILES_REPO: &str = "xirtus/sexosdotfiles";
/// Editable text fields in the Tatami Updates & Private Dotfiles panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatesField {
    FeedUrl,
    DotfilesRepo,
    DotfilesBranch,
    DotfilesToken,
}

impl UpdatesField {
    pub const fn next(self) -> Self {
        match self {
            Self::FeedUrl => Self::DotfilesRepo,
            Self::DotfilesRepo => Self::DotfilesBranch,
            Self::DotfilesBranch => Self::DotfilesToken,
            Self::DotfilesToken => Self::FeedUrl,
        }
    }
}

pub struct UpdatesState {
    pub config: DotfilesConfig,
    pub config_loaded: bool,
    pub focused_field: Option<UpdatesField>,
    pub local_version: Option<u64>,
    pub update_result: UpdateCheckResult,
    pub system_checked: bool,
    pub system_status: [u8; 96],
    pub system_status_len: usize,
    pub dotfiles_synced: bool,
    pub dotfiles_status: [u8; 96],
    pub dotfiles_status_len: usize,
}

impl UpdatesState {
    pub const fn new() -> Self {
        Self {
            config: DotfilesConfig::new(),
            config_loaded: false,
            focused_field: None,
            local_version: None,
            update_result: UpdateCheckResult::None,
            system_checked: false,
            system_status: [0; 96],
            system_status_len: 0,
            dotfiles_synced: false,
            dotfiles_status: [0; 96],
            dotfiles_status_len: 0,
        }
    }

    pub fn set_system_status(&mut self, msg: &[u8]) {
        let n = msg.len().min(self.system_status.len());
        self.system_status[..n].copy_from_slice(&msg[..n]);
        self.system_status_len = n;
    }

    pub fn system_status_bytes(&self) -> &[u8] {
        if self.system_status_len > 0 {
            &self.system_status[..self.system_status_len]
        } else {
            b"Click 'Check for Updates' to query github.com/xirtus/sexos releases."
        }
    }

    pub fn set_dotfiles_status(&mut self, msg: &[u8]) {
        let n = msg.len().min(self.dotfiles_status.len());
        self.dotfiles_status[..n].copy_from_slice(&msg[..n]);
        self.dotfiles_status_len = n;
    }

    pub fn dotfiles_status_bytes(&self) -> &[u8] {
        if self.dotfiles_status_len > 0 {
            &self.dotfiles_status[..self.dotfiles_status_len]
        } else if self.config.has_valid_repo() {
            b"Ready - click 'Sync Dotfiles Now' to fetch configs."
        } else {
            b"Enter your repo (owner/sexosdotfiles) and click Save Config."
        }
    }

    pub fn type_char(&mut self, c: u8) -> bool {
        let Some(field) = self.focused_field else {
            return false;
        };
        match field {
            UpdatesField::FeedUrl => self.config.push_feed_url_char(c),
            UpdatesField::DotfilesRepo => self.config.push_repo_char(c),
            UpdatesField::DotfilesBranch => self.config.push_branch_char(c),
            UpdatesField::DotfilesToken => self.config.push_token_char(c),
        }
        true
    }

    pub fn backspace(&mut self) -> bool {
        let Some(field) = self.focused_field else {
            return false;
        };
        match field {
            UpdatesField::FeedUrl => self.config.pop_feed_url_char(),
            UpdatesField::DotfilesRepo => self.config.pop_repo_char(),
            UpdatesField::DotfilesBranch => self.config.pop_branch_char(),
            UpdatesField::DotfilesToken => self.config.pop_token_char(),
        }
        true
    }

    pub fn next_field(&mut self) {
        self.focused_field = Some(match self.focused_field {
            Some(f) => f.next(),
            None => UpdatesField::FeedUrl,
        });
    }
}

/// Live structured facts for About This SexOS and Storage cards.
#[derive(Clone, Copy)]
pub struct AboutState {
    pub kernel: KernelFacts,
    pub slot: [u8; 8],
    pub slot_len: usize,
    pub version: [u8; 16],
    pub version_len: usize,
    pub image_mib: Option<u64>,
    pub image_hash: [u8; 72],
    pub image_hash_len: usize,
    pub fs_health: [u8; 64],
    pub fs_health_len: usize,
    pub disk_summary: [u8; 64],
    pub disk_summary_len: usize,
}

impl AboutState {
    pub const fn new() -> Self {
        Self {
            kernel: KernelFacts {
                cores: None,
                program_limit: None,
                program_lent: None,
                free_frames: None,
                kernel_heap: None,
                domains: 0,
                uptime_s: 0,
            },
            slot: [0; 8],
            slot_len: 0,
            version: [0; 16],
            version_len: 0,
            image_mib: None,
            image_hash: [0; 72],
            image_hash_len: 0,
            fs_health: [0; 64],
            fs_health_len: 0,
            disk_summary: [0; 64],
            disk_summary_len: 0,
        }
    }

    pub fn update_about(&mut self, k: KernelFacts, facts_raw: &[u8]) {
        self.kernel = k;
        if let Some(s) = facts::field(facts_raw, "slot") {
            let n = s.len().min(self.slot.len());
            self.slot[..n].copy_from_slice(&s[..n]);
            self.slot_len = n;
        }
        if let Some(v) = facts::field(facts_raw, "version") {
            let n = v.len().min(self.version.len());
            self.version[..n].copy_from_slice(&v[..n]);
            self.version_len = n;
        }
        self.image_mib = facts::field(facts_raw, "image_bytes")
            .and_then(|v| core::str::from_utf8(v).ok())
            .and_then(|s| s.parse::<u64>().ok())
            .map(|b| b >> 20);
        if let Some(h) = facts::field(facts_raw, "image") {
            let n = h.len().min(self.image_hash.len());
            self.image_hash[..n].copy_from_slice(&h[..n]);
            self.image_hash_len = n;
        }
    }

    pub fn update_storage(&mut self, facts_raw: &[u8]) {
        let mut out = [0u8; 64];
        let mut at = 0usize;
        let mut push = |b: &[u8]| {
            let take = b.len().min(out.len().saturating_sub(at));
            out[at..at + take].copy_from_slice(&b[..take]);
            at += take;
        };
        if let Some(fs_v) = facts::field(facts_raw, "filesystem") {
            let mut it = fs_v.split(|&b| b == b' ');
            let _ = it.next();
            let total = it.next().and_then(|v| core::str::from_utf8(v).ok()).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let free = it.next().and_then(|v| core::str::from_utf8(v).ok()).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let mut tmp = [0u8; 16];
            push(b"sexfs Healthy (");
            let l1 = format_size_short(free * 8, &mut tmp);
            push(&tmp[..l1]);
            push(b" free / ");
            let l2 = format_size_short(total * 8, &mut tmp);
            push(&tmp[..l2]);
            push(b")");
        } else {
            push(b"Live Read-Only / No SexFS Mounted");
        }
        self.fs_health[..at].copy_from_slice(&out[..at]);
        self.fs_health_len = at;

        let mut dout = [0u8; 64];
        let mut dat = 0usize;
        let mut dpush = |b: &[u8]| {
            let take = b.len().min(dout.len().saturating_sub(dat));
            dout[dat..dat + take].copy_from_slice(&b[..take]);
            dat += take;
        };
        if let Some(disk_v) = facts::field(facts_raw, "disk") {
            let mut it = disk_v.split(|&b| b == b' ');
            let sectors = it.next().and_then(|v| core::str::from_utf8(v).ok()).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
            let kind = it.next().unwrap_or(b"unknown");
            let mut tmp = [0u8; 16];
            let l = format_size_short(sectors, &mut tmp);
            dpush(&tmp[..l]);
            dpush(b" (");
            dpush(kind);
            dpush(b")");
        }
        self.disk_summary[..dat].copy_from_slice(&dout[..dat]);
        self.disk_summary_len = dat;
    }

    pub fn slot_badge(&self) -> &[u8] {
        match &self.slot[..self.slot_len] {
            b"a" => b"Slot A",
            b"b" => b"Slot B",
            b"none" => b"Live USB",
            _ => b"SexOS",
        }
    }
}

/// Interactive hitbox action emitted on click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiAction {
    SelectView(SidebarView),
    FocusSearch,
    ClearSearch,
    SetTheme(i32),
    SetAccent(i32),
    ToggleFrostedGlass,
    ToggleAnimations,
    ToggleBoolSetting(u16),
    SetSettingValue(u16, i32),
    StepSetting(u16, bool),
    ToggleSetBit(u16, u8),
    /// Press on a slider: drag to change the key's value.
    Slider(u16),
    /// Open the key's pop-up menu.
    OpenMenu(u16),
    /// A press outside the open menu.
    CloseMenu,
    /// The first-start setup's row (`Setup::pick`).
    SetupPick(usize),
    SetupNext,
    SetupBack,
    /// "Set Up Later".
    SetupSkip,
    /// A click on a password box on the Account step (0 password, 1 confirm).
    SetupFocus(u8),
    /// A click on an answered step in the setup rail.
    SetupGoto(usize),
    /// The "Finish setting up" banner's button.
    ResumeSetup,
    ApplyProfile(usize),
    Undo,
    ResetDefaults,
    SelectRow(usize),
    StepRow(usize, bool),
    SetGrant(usize, bool),
    StartPassword,
    CancelPassword,
    SelectInstallPart(usize),
    InstallRefresh,
    InstallPlan,
    InstallExecute,
    FocusUpdatesField(UpdatesField),
    CheckSystemUpdate,
    InstallSystemUpdate,
    RefreshUpdates,
    SaveDotfilesConfig,
    SyncDotfiles,
    ToggleDotfilesAutoSync,
    WifiScan,
    WifiRefresh,
    WifiConnectKnown(usize),
    WifiForgetKnown(usize),
    WifiSelectScan(usize),
    WifiFocusSsid,
    WifiFocusPass,
    WifiJoinSubmit,
    FocusAccountName,
    SaveAccountName,
    SetAvatarColour(u8),
    SetAvatarLips(bool),
    BackupStart,
    BackupNow,
    BackupShowPhrase,
    BackupHidePhrase,
    BackupConfirm,
    RestoreFocus,
    /// Keychain card: a form field takes the keys.
    KeychainFocus(KeyField),
    /// Keychain card: the next kind (API key, token, password).
    KeychainKind,
    KeychainAdd,
    /// Keychain card: prune the entry shown in this row.
    KeychainPrune(usize),
    RestoreRun,
    /// Wink: open the "Add your phone" sheet, or close it.
    WinkAddPhone,
    WinkClose,
    /// Settings › Languages: graft or prune the `n`th language (`sex_langpacks::language`).
    ToggleLanguage(u8),
    /// Settings › Languages: the `n`th language is typed with an input method; open its
    /// input setting (Keyboard).
    OpenInputMethod(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub action: UiAction,
}

impl HitRect {
    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

/// The account as Files keeps it (`sex_config::account`), and the name being typed.
pub struct AccountState {
    /// Files answered; false until then (or when it could not be asked).
    pub loaded: bool,
    /// An account exists (it has a name).
    pub exists: bool,
    pub name: [u8; NAME_MAX],
    pub name_len: usize,
    pub picture: Picture,
    pub password_set: bool,
    pub phone: bool,
    pub two_step: bool,
    /// The name field while it has the keys.
    pub editing: bool,
    pub edit: [u8; NAME_MAX],
    pub edit_len: usize,
    /// Backup through Leeloo Passport (`sex_config::trousseau`), when Files answered.
    pub backup: Option<sex_config::trousseau::State>,
    /// The recovery phrase while it is shown (word indexes), wiped when hidden.
    pub phrase: Option<[u16; 24]>,
    /// The phrase being typed to restore a backup.
    pub restore: [u8; RESTORE_TEXT],
    pub restore_len: usize,
    pub restore_editing: bool,
    /// The last thing a backup or restore said.
    pub backup_note: &'static [u8],
    pub backup_note_bad: bool,
}

/// A field of the Keychain card's form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyField { Name, Sites, Apps, Value }
impl KeyField {
    pub fn next(self) -> KeyField {
        match self { KeyField::Name => KeyField::Sites, KeyField::Sites => KeyField::Apps, KeyField::Apps => KeyField::Value, KeyField::Value => KeyField::Name }
    }
}

/// Fixed room for typed or loaded text (Tatami's GUI keeps no heap).
#[derive(Clone, Copy)]
pub struct Text<const N: usize> { pub b: [u8; N], pub n: usize }
impl<const N: usize> Text<N> {
    pub const fn new() -> Self { Self { b: [0; N], n: 0 } }
    pub fn bytes(&self) -> &[u8] { &self.b[..self.n] }
    pub fn set(&mut self, v: &[u8]) { self.wipe(); let n = v.len().min(N); self.b[..n].copy_from_slice(&v[..n]); self.n = n; }
    pub fn push(&mut self, c: u8) -> bool { if self.n < N { self.b[self.n] = c; self.n += 1; true } else { false } }
    pub fn pop(&mut self) { if self.n > 0 { self.n -= 1; unsafe { core::ptr::write_volatile(&mut self.b[self.n], 0) }; } }
    pub fn wipe(&mut self) { for b in self.b.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; } self.n = 0; }
}

/// Kinds the form offers: (word Files keeps, label).
pub const KEY_KINDS: [(&str, &[u8]); 3] = [("api_key", b"API key"), ("token", b"Token"), ("password", b"Password")];
pub const KEY_ROWS: usize = 16;

/// One keychain entry as the card shows it (never its value).
#[derive(Clone, Copy)]
pub struct KeyRow { pub name: Text<64>, pub kind: Text<16>, pub sites: Text<96>, pub apps: Text<64>, pub last_used: u64 }
impl KeyRow { pub const fn new() -> Self { Self { name: Text::new(), kind: Text::new(), sites: Text::new(), apps: Text::new(), last_used: 0 } } }

/// Settings > Users & Accounts > Keychain (`sex_config::keychain`).
pub struct KeychainState {
    /// Files answered: the keychain is there.
    pub available: bool,
    pub rows: [KeyRow; KEY_ROWS],
    pub count: usize,
    /// Entries past the rows shown.
    pub more: usize,
    /// The three latest uses: "time  app  key".
    pub uses: [Text<96>; 3],
    pub uses_n: usize,
    pub focus: Option<KeyField>,
    pub name: Text<64>,
    pub sites: Text<256>,
    pub apps: Text<128>,
    pub value: Text<512>,
    pub kind: usize,
    pub note: &'static [u8],
    pub note_bad: bool,
}
impl KeychainState {
    pub const fn new() -> Self {
        Self {
            available: false, rows: [KeyRow::new(); KEY_ROWS], count: 0, more: 0, uses: [Text::new(); 3], uses_n: 0,
            focus: None, name: Text::new(), sites: Text::new(), apps: Text::new(), value: Text::new(), kind: 0, note: b"", note_bad: false,
        }
    }
    /// Takes a typed character into the focused field, if that field takes it.
    pub fn type_char(&mut self, c: u8) {
        match self.focus {
            Some(KeyField::Name) if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-') => { self.name.push(c); }
            Some(KeyField::Sites) if c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'*' | b',' | b' ') => { self.sites.push(c.to_ascii_lowercase()); }
            Some(KeyField::Apps) if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b',' | b' ') => { self.apps.push(c.to_ascii_lowercase()); }
            Some(KeyField::Value) if (0x20..0x7F).contains(&c) => { self.value.push(c); }
            _ => {}
        }
    }
    pub fn backspace(&mut self) {
        match self.focus {
            Some(KeyField::Name) => self.name.pop(),
            Some(KeyField::Sites) => self.sites.pop(),
            Some(KeyField::Apps) => self.apps.pop(),
            Some(KeyField::Value) => self.value.pop(),
            None => {}
        }
    }
    /// The form holds what an entry needs.
    pub fn ready(&self) -> bool {
        leeloo_keychain::valid_name(self.name.bytes())
            && self.sites.bytes().split(|c| *c == b',').map(|s| s.trim_ascii()).filter(|s| !s.is_empty()).all(leeloo_keychain::valid_pattern)
            && self.sites.bytes().iter().any(|c| c.is_ascii_alphanumeric())
            && leeloo_keychain::valid_value(self.value.bytes())
    }
    /// Empties the form; the typed key is wiped.
    pub fn clear_form(&mut self) { self.name.wipe(); self.sites.wipe(); self.apps.wipe(); self.value.wipe(); self.focus = None; self.kind = 0; }
}

/// Room for 24 words of up to 8 letters and the spaces between them.
pub const RESTORE_TEXT: usize = 24 * 9;

/// The words typed so far: BIP-39 indexes of those recognised, how many there were.
pub fn restore_words(text: &[u8]) -> ([u16; 24], usize, usize) {
    let mut out = [0u16; 24];
    let (mut known, mut total) = (0, 0);
    for w in text.split(|c| *c == b' ' || *c == b',' || *c == b'\n').filter(|w| !w.is_empty()) {
        total += 1;
        let found = core::str::from_utf8(w).ok().and_then(leeloo_trousseau::find);
        if let Some(i) = found { if known < 24 { out[known] = i; } known += 1; }
    }
    (out, known, total)
}

impl AccountState {
    pub const fn new() -> Self {
        Self {
            loaded: false, exists: false, name: [0; NAME_MAX], name_len: 0, picture: Picture { colour: 0, lips: false },
            password_set: false, phone: false, two_step: false, editing: false, edit: [0; NAME_MAX], edit_len: 0,
            backup: None, phrase: None, restore: [0; RESTORE_TEXT], restore_len: 0, restore_editing: false,
            backup_note: b"", backup_note_bad: false,
        }
    }
    pub fn name(&self) -> &[u8] { &self.name[..self.name_len] }
    pub fn restore_bytes(&self) -> &[u8] { &self.restore[..self.restore_len] }
    pub fn restore_char(&mut self, c: u8) {
        if self.restore_len < RESTORE_TEXT && (c.is_ascii_alphabetic() || c == b' ') {
            if c == b' ' && (self.restore_len == 0 || self.restore[self.restore_len - 1] == b' ') { return; }
            self.restore[self.restore_len] = c.to_ascii_lowercase();
            self.restore_len += 1;
        }
    }
    pub fn restore_backspace(&mut self) { self.restore_len = self.restore_len.saturating_sub(1); }
    /// Wipes the shown phrase and the typed one.
    pub fn forget_phrases(&mut self) {
        if let Some(p) = self.phrase.as_mut() { for w in p.iter_mut() { unsafe { core::ptr::write_volatile(w, 0) }; } }
        self.phrase = None;
        for b in self.restore.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
        self.restore_len = 0;
        self.restore_editing = false;
    }
    pub fn edit_bytes(&self) -> &[u8] { &self.edit[..self.edit_len] }
    /// Starts typing in the name field, from the saved name.
    pub fn start_edit(&mut self) {
        self.edit = self.name;
        self.edit_len = self.name_len;
        self.editing = true;
    }
    pub fn type_char(&mut self, c: u8) {
        if self.edit_len < NAME_MAX && (0x20..0x7F).contains(&c) { self.edit[self.edit_len] = c; self.edit_len += 1; }
    }
    /// Removes the last character (a whole UTF-8 character).
    pub fn backspace(&mut self) {
        while self.edit_len > 0 {
            self.edit_len -= 1;
            if self.edit[self.edit_len] & 0xC0 != 0x80 { break; }
        }
    }
}

/// Settings GUI state (static / stack; zero heap).
/// A slider's track as drawn, for turning pointer x into a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Track {
    pub key: u16,
    pub x: i32,
    pub w: i32,
    pub min: i32,
    pub max: i32,
}

/// Where an open pop-up menu hangs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MenuAnchor {
    pub key: u16,
    pub x: i32,
    pub y: i32,
    pub w: i32,
}

const MAX_TRACKS: usize = 24;

pub struct GuiState {
    pub view: SidebarView,
    pub tracks: [Option<Track>; MAX_TRACKS],
    pub track_count: usize,
    pub anchors: [Option<MenuAnchor>; MAX_TRACKS],
    pub anchor_count: usize,
    /// The slider being dragged and the value it shows; saved on release.
    pub drag: Option<Track>,
    pub drag_value: i32,
    pub menu: Option<MenuAnchor>,
    pub menu_scroll: usize,
    pub menu_rect: Option<HitRect>,
    pub search_focused: bool,
    pub search_selected: bool,
    pub scroll_y: i32,
    pub corner_radius_idx: usize,
    pub tab_bar: TabBarStyle,
    pub tiling: TilingStyle,
    pub close_behavior: CloseBehavior,
    pub keybinds: KeybindProfile,
    pub trackpad_tap_click: bool,
    pub trackpad_natural_scroll: bool,
    pub trackpad_three_finger_spaces: bool,
    pub trackpad_four_finger_overview: bool,
    pub text_prediction: bool,
    pub text_autocorrect: bool,
    pub wifi_enabled: bool,
    pub active_profile: Option<usize>,
    pub undo: Option<PrefSnapshot>,
    pub hovered: Option<UiAction>,
    pub pressed: Option<UiAction>,
    pub hits: [Option<HitRect>; MAX_HITS],
    pub hit_count: usize,
    pub install: InstallState,
    pub updates: UpdatesState,
    pub languages: languages::LanguagesState,
    pub wifi: WifiState,
    pub about: AboutState,
    pub grant_rows: [grants::Row; grants::ROWS_MAX],
    pub grant_count: usize,
    pub account: AccountState,
    pub keychain: KeychainState,
    /// "Add your phone" (Wink) while its sheet is open.
    pub wink: Option<WinkSheet>,
}

/// What the Wink sheet shows: the live code and how far the phone has got.
pub struct WinkSheet {
    pub code: leeloo_wink::qr::QrCode,
    pub shown: crate::wink::Shown,
    pub left: u64,
}

impl GuiState {
    pub const fn new() -> Self {
        Self {
            view: SidebarView::Appearance,
            tracks: [None; MAX_TRACKS],
            track_count: 0,
            anchors: [None; MAX_TRACKS],
            anchor_count: 0,
            drag: None,
            drag_value: 0,
            menu: None,
            menu_scroll: 0,
            menu_rect: None,
            search_focused: false,
            search_selected: false,
            scroll_y: 0,
            corner_radius_idx: 2,
            tab_bar: TabBarStyle::SilkPill,
            tiling: TilingStyle::HybridCandy,
            close_behavior: CloseBehavior::QuitApp,
            keybinds: KeybindProfile::HyprlandKde,
            trackpad_tap_click: true,
            trackpad_natural_scroll: true,
            trackpad_three_finger_spaces: true,
            trackpad_four_finger_overview: true,
            text_prediction: true,
            text_autocorrect: true,
            wifi_enabled: true,
            active_profile: Some(0),
            undo: None,
            hovered: None,
            pressed: None,
            hits: [None; MAX_HITS],
            hit_count: 0,
            install: InstallState::new(),
            updates: UpdatesState::new(),
            languages: languages::LanguagesState::new(),
            wifi: WifiState::new(),
            about: AboutState::new(),
            grant_rows: [grants::Row::EMPTY; grants::ROWS_MAX],
            grant_count: 0,
            account: AccountState::new(),
            keychain: KeychainState::new(),
            wink: None,
        }
    }

    pub fn set_grants(&mut self, rows: &[grants::Row]) {
        let n = rows.len().min(grants::ROWS_MAX);
        self.grant_rows[..n].copy_from_slice(&rows[..n]);
        self.grant_count = n;
    }

    pub fn snapshot(&self, values: &Config) -> PrefSnapshot {
        PrefSnapshot {
            theme: values.value(id::THEME),
            accent: values.value(id::ACCENT),
            reduce_transparency: values.value(id::REDUCE_TRANSPARENCY),
            animations: values.value(id::ANIMATIONS),
            corner_radius_idx: self.corner_radius_idx,
            tab_bar: self.tab_bar,
            tiling: self.tiling,
            keybinds: self.keybinds,
        }
    }

    pub fn save_undo(&mut self, values: &Config) {
        self.undo = Some(self.snapshot(values));
    }

    pub fn hit_at(&self, px: i32, py: i32) -> Option<UiAction> {
        for slot in self.hits[..self.hit_count].iter().rev() {
            if let Some(h) = slot {
                if h.contains(px, py) {
                    return Some(h.action);
                }
            }
        }
        None
    }

    fn clear_hits(&mut self) {
        self.hit_count = 0;
        self.track_count = 0;
        self.anchor_count = 0;
        self.menu_rect = None;
    }

    fn push_track(&mut self, t: Track) {
        if self.track_count < MAX_TRACKS { self.tracks[self.track_count] = Some(t); self.track_count += 1; }
    }

    fn push_anchor(&mut self, key: u16, x: i32, y: i32, w: i32) {
        if self.anchor_count < MAX_TRACKS { self.anchors[self.anchor_count] = Some(MenuAnchor { key, x, y, w }); self.anchor_count += 1; }
    }

    /// Leaves the setup screen's pressed and hovered buttons behind.
    pub fn clear_for_window(&mut self) {
        self.hovered = None;
        self.pressed = None;
        self.clear_hits();
    }

    /// The slider track drawn for `key` in the last frame.
    pub fn track(&self, key: u16) -> Option<Track> {
        self.tracks[..self.track_count].iter().flatten().copied().find(|t| t.key == key)
    }

    /// Opens `key`'s pop-up menu under its button, scrolled to the chosen value.
    pub fn open_menu(&mut self, key: u16, value: i32) {
        self.menu = self.anchors[..self.anchor_count].iter().flatten().copied().find(|a| a.key == key);
        self.menu_scroll = (value.max(0) as usize).saturating_sub(5);
    }

    /// True when (`px`, `py`) is inside the open menu.
    pub fn in_menu(&self, px: i32, py: i32) -> bool {
        self.menu_rect.is_some_and(|r| r.contains(px, py))
    }

    fn push_hit(&mut self, x: i32, y: i32, w: i32, h: i32, action: UiAction) {
        if self.hit_count < MAX_HITS && w > 0 && h > 0 {
            self.hits[self.hit_count] = Some(HitRect { x, y, w, h, action });
            self.hit_count += 1;
        }
    }

    fn btn_state(&self, action: UiAction) -> ButtonState {
        if self.pressed == Some(action) {
            ButtonState::Pressed
        } else if self.hovered == Some(action) {
            ButtonState::Hover
        } else {
            ButtonState::Rest
        }
    }

    pub fn apply_profile(&mut self, idx: usize, values: &Config) -> [(u16, i32); 4] {
        let p = PROFILES[idx.min(PROFILES.len() - 1)];
        self.save_undo(values);
        self.corner_radius_idx = p.corner_radius_idx;
        self.tab_bar = p.tab_bar;
        self.tiling = p.tiling;
        self.keybinds = p.keybinds;
        self.active_profile = Some(idx.min(PROFILES.len() - 1));
        [
            (id::THEME, p.theme),
            (id::ACCENT, p.accent),
            (id::REDUCE_TRANSPARENCY, p.reduce_transparency),
            (id::ANIMATIONS, p.animations),
        ]
    }

    pub fn take_undo(&mut self) -> Option<[(u16, i32); 4]> {
        let snap = self.undo.take()?;
        self.corner_radius_idx = snap.corner_radius_idx;
        self.tab_bar = snap.tab_bar;
        self.tiling = snap.tiling;
        self.keybinds = snap.keybinds;
        self.active_profile = None;
        Some([
            (id::THEME, snap.theme),
            (id::ACCENT, snap.accent),
            (id::REDUCE_TRANSPARENCY, snap.reduce_transparency),
            (id::ANIMATIONS, snap.animations),
        ])
    }

    pub fn reset_defaults(&mut self, values: &Config) -> [(u16, i32); 4] {
        self.apply_profile(0, values)
    }

    pub fn palette(&self, values: &Config) -> CandyPalette {
        let mode = Mode::from_setting(values.value(id::THEME));
        noir_palette(mode, values.value(id::ACCENT))
    }

    pub fn scroll_by(&mut self, delta: i32) {
        self.scroll_y = (self.scroll_y + delta).clamp(0, 8000);
    }
}

/// Renders the whole Tatami window: sidebar of panes, the chosen pane, any open menu.
pub fn render_gui(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, m: &Model) {
    if w < 220 || h < 200 || buf.len() < w * h {
        return;
    }
    gui.clear_hits();
    follow_language(m.values.value(id::LANGUAGE));
    let pal = gui.palette(&m.values);
    let (wi, hi) = (w as i32, h as i32);

    fill_solid(buf, w, h, 0, 0, wi, hi, pal.bg);
    fill_solid(buf, w, h, 0, 0, SIDEBAR_W, hi, pal.panel);
    fill_solid(buf, w, h, SIDEBAR_W, 0, 1, hi, pal.specular);

    // Sidebar: search field.
    let sbx = 12;
    let sby = 12;
    let sbw = SIDEBAR_W - 24;
    let sbh = 30;
    let search_border = if gui.search_focused || m.searching() { pal.accent } else { pal.specular };
    draw_noir_well(buf, w, h, sbx, sby, sbw, sbh, 8, search_border, &pal);
    noir_ui::draw_icon(buf, w, h, g, sbx + 8, sby + 8, Icon::Search, pal.text_dim);
    if m.query_len == 0 {
        draw_sans(buf, w, h, g, sbx + 27, sby + 7, sbw - 38, b"Search", pal.text_dim);
        if gui.search_focused {
            fill_solid(buf, w, h, sbx + 26, sby + 7, 1, 16, pal.accent);
        }
    } else {
        let q = &m.query[..m.query_len];
        let qw = g.measure(0, 13, q).min(sbw - 52);
        if gui.search_selected {
            fill_rounded_rect(buf, w, h, sbx + 25, sby + 5, qw + 4, 20, 4, pal.selection);
        }
        draw_sans(buf, w, h, g, sbx + 27, sby + 7, sbw - 52, q, pal.text);
        if gui.search_focused && !gui.search_selected {
            fill_solid(buf, w, h, sbx + 28 + qw, sby + 7, 1, 16, pal.accent);
        }
        let cx = sbx + sbw - 22;
        fill_rounded_rect(buf, w, h, cx, sby + 7, 16, 16, 8, pal.control);
        draw_sans_sm(buf, w, h, g, cx + 5, sby + 7, 10, b"x", pal.text_dim);
        gui.push_hit(cx - 2, sby + 4, 22, 22, UiAction::ClearSearch);
    }
    gui.push_hit(sbx, sby, if m.query_len > 0 { sbw - 24 } else { sbw }, sbh, UiAction::FocusSearch);

    // The person's account card, as on a Mac: picture, name, and what it is. It opens
    // Users & Accounts. Shown when the window is tall enough for it and every pane.
    let gaps = SIDEBAR_ITEMS.iter().filter(|it| it.gap).count() as i32;
    let rows_n = SIDEBAR_ITEMS.len() as i32;
    let with_card = hi >= 52 + 58 + rows_n * 30 + gaps * 12 + 12;
    let mut sy = 52;
    if with_card {
        let prof_h = 48;
        if gui.view == SidebarView::Accounts && !m.searching() {
            fill_rounded_rect(buf, w, h, sbx - 2, sy - 2, sbw + 4, prof_h + 4, 12, pal.accent);
        }
        draw_noir_card(buf, w, h, sbx, sy, sbw, prof_h, 10, &pal);
        let account_name = if gui.account.exists { gui.account.name() } else { &b""[..] };
        draw_avatar(buf, w, h, g, sbx + 24, sy + 24, 16, gui.account.picture, account_name, 13);
        if gui.account.exists {
            draw_sans_bold(buf, w, h, g, sbx + 48, sy + 8, sbw - 56, 13, account_name, pal.text);
            draw_sans_sm(buf, w, h, g, sbx + 48, sy + 25, sbw - 56, b"Leeloo Multipass account", pal.text_dim);
        } else {
            draw_sans_bold(buf, w, h, g, sbx + 48, sy + 8, sbw - 56, 13, b"Add your name", pal.accent);
            draw_sans_sm(buf, w, h, g, sbx + 48, sy + 25, sbw - 56, b"Picture, password, sign-in", pal.text_dim);
        }
        gui.push_hit(sbx, sy, sbw, prof_h, UiAction::SelectView(SidebarView::Accounts));
        sy += prof_h + 10;
    }
    // Pane rows, as tall as fit (30 px down to 22 px), grouped by small gaps.
    let pitch = ((hi - sy - 8 - gaps * 12) / rows_n).clamp(22, 30);
    let row_h = pitch - 2;
    let active_idx = if m.searching() { usize::MAX } else { gui.view.active_sidebar_idx() };
    for (idx, item) in SIDEBAR_ITEMS.iter().enumerate() {
        if item.gap && idx > 0 {
            sy += 12;
        }
        if sy + row_h > hi - 4 {
            break;
        }
        let active = idx == active_idx;
        let act = UiAction::SelectView(item.view);
        if active {
            fill_rounded_rect(buf, w, h, sbx, sy, sbw, row_h, 7, pal.selection);
        } else if gui.hovered == Some(act) {
            fill_rounded_rect(buf, w, h, sbx, sy, sbw, row_h, 7, pal.control);
        }
        draw_sidebar_badge(buf, w, h, g, sbx + 6, sy + (row_h - 20) / 2, item.badge_color, item.icon);
        draw_sans(buf, w, h, g, sbx + 34, sy + (row_h - 16) / 2, sbw - 40, crate::l10n::ui(item.label).as_bytes(), if active { pal.text } else { pal.text_dim });
        gui.push_hit(sbx, sy - (pitch - row_h) / 2, sbw, pitch, act);
        sy += pitch;
    }

    // Header: the pane's title (Undo and Reset on Appearance, whose presets they undo).
    let cx = SIDEBAR_W + 28;
    let cw = (wi - SIDEBAR_W - 56).clamp(220, 760);
    let title: &[u8] = if m.searching() {
        b"Search Results"
    } else {
        match gui.view {
            SidebarView::SystemPage(idx) => {
                let (pages, n) = model::pages();
                if idx < n { model::page_title(pages[idx]).as_bytes() } else { b"Settings" }
            }
            SidebarView::Network => b"Wi-Fi",
            v => SIDEBAR_ITEMS.iter().find(|it| it.view == v).map_or(&b"Settings"[..], |it| it.label.as_bytes()),
        }
    };
    let title_words = core::str::from_utf8(title).ok().and_then(|t| SIDEBAR_ITEMS.iter().find(|it| it.label == t)).map(|it| crate::l10n::ui(it.label));
    let title: &[u8] = title_words.as_deref().map_or(title, |t| t.as_bytes());
    let header_buttons = gui.view == SidebarView::Appearance && !m.searching();
    let reset_w = 64;
    let undo_w = 58;
    let reset_x = wi - reset_w - 16;
    let undo_x = reset_x - undo_w - 8;
    let btn_y = 10;
    let btn_h = 26;
    let undo_style = if gui.undo.is_some() { ButtonStyle::Normal } else { ButtonStyle::Disabled };
    let undo_state = if gui.undo.is_some() { gui.btn_state(UiAction::Undo) } else { ButtonState::Rest };
    let reset_state = gui.btn_state(UiAction::ResetDefaults);

    // Body, scrolled under the header.
    let body_top = HEADER_H + 18;
    let body_bottom = hi - STATUS_H - 8;
    let mut content_y = body_top - gui.scroll_y;
    let banner = m.values.value(id::SETUP_LATER) != 0 && !m.searching();
    if banner {
        render_setup_banner(buf, w, h, g, gui, &pal, cx, content_y, cw, body_top, body_bottom);
        content_y += SETUP_BANNER_H;
    }
    let total_h = if banner { SETUP_BANNER_H } else { 0 } + if m.searching() {
        render_search_results(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom)
    } else if let Some(groups) = panes::groups(gui.view) {
        panes::render_groups(buf, w, h, g, gui, m, &pal, cx, content_y, cw, groups, body_top, body_bottom)
    } else {
        match gui.view {
            SidebarView::Appearance => render_appearance(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Network | SidebarView::Wifi => {
                render_wifi(buf, w, h, g, gui, &pal, cx, content_y, cw, (body_bottom - body_top).max(200));
                (body_bottom - body_top).max(200)
            }
            SidebarView::Privacy => render_privacy(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Install => render_storage_install(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Updates => render_updates(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Accounts => render_accounts(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::About => render_about(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Languages => languages::render(buf, w, h, g, gui, &pal, cx, content_y, cw, body_top, body_bottom),
            SidebarView::Language => render_language(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
            _ => render_system_page(buf, w, h, g, gui, m, &pal, cx, content_y, cw, body_top, body_bottom),
        }
    };
    let view_h = (body_bottom - body_top).max(60);
    let max_scroll = (total_h - view_h).max(0);
    if gui.scroll_y > max_scroll {
        gui.scroll_y = max_scroll;
    }

    // Header over any scrolled content.
    fill_solid(buf, w, h, SIDEBAR_W + 1, 0, wi - SIDEBAR_W - 1, HEADER_H, pal.bg);
    fill_solid(buf, w, h, SIDEBAR_W + 1, HEADER_H - 1, wi - SIDEBAR_W - 1, 1, pal.hairline);
    draw_sans_bold(buf, w, h, g, cx, 14, cw - 156, 17, title, pal.text);
    if header_buttons {
        draw_candy_button(buf, w, h, undo_x, btn_y, undo_w, btn_h, 7, undo_style, undo_state, &pal);
        draw_sans_sm(buf, w, h, g, undo_x + 15, btn_y + 6, undo_w - 12, b"Undo", button_text_color(undo_style, &pal));
        if gui.undo.is_some() {
            gui.push_hit(undo_x, btn_y, undo_w, btn_h, UiAction::Undo);
        }
        draw_candy_button(buf, w, h, reset_x, btn_y, reset_w, btn_h, 7, ButtonStyle::Normal, reset_state, &pal);
        draw_sans_sm(buf, w, h, g, reset_x + 15, btn_y + 6, reset_w - 12, b"Reset", button_text_color(ButtonStyle::Normal, &pal));
        gui.push_hit(reset_x, btn_y, reset_w, btn_h, UiAction::ResetDefaults);
    }

    if let Some(ref entry) = m.entry {
        render_password_modal(buf, w, h, g, gui, entry, m, &pal);
    }
    if gui.wink.is_some() {
        render_wink_sheet(buf, w, h, g, gui, &pal);
    }

    // Status line: what the last change did.
    let status_y = hi - STATUS_H;
    fill_solid(buf, w, h, SIDEBAR_W + 1, status_y, wi - SIDEBAR_W - 1, STATUS_H, pal.bg);
    if m.status_len > 0 {
        draw_sans_sm(buf, w, h, g, cx, status_y + 6, cw, &m.status[..m.status_len], pal.text_dim);
    }

    panes::render_menu(buf, w, h, g, gui, m, &pal);
}

/// Helper: draws a setting label + description + toggle switch inside a card row.
#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    pal: &CandyPalette,
    x: i32,
    y: i32,
    cw: i32,
    title: &[u8],
    subtitle: &[u8],
    on: bool,
    act: UiAction,
    divider: bool,
) {
    let row_h = if subtitle.is_empty() { 40 } else { 48 };
    if divider {
        fill_solid(buf, w, h, x + 14, y, cw - 28, 1, pal.hairline);
    }
    if subtitle.is_empty() {
        draw_sans(buf, w, h, g, x + 14, y + 12, cw - 82, title, pal.text);
    } else {
        draw_sans(buf, w, h, g, x + 14, y + 8, cw - 82, title, pal.text);
        draw_sans_sm(buf, w, h, g, x + 14, y + 26, cw - 82, subtitle, pal.text_dim);
    }
    let ty = y + (row_h - 22) / 2;
    draw_noir_toggle(buf, w, h, x + cw - 56, ty, 42, 22, on, gui.btn_state(act), pal);
    gui.push_hit(x + cw - 62, ty - 4, 54, 30, act);
}

/// Helper: draws a segmented pill bar for up to 5 choices.
#[allow(clippy::too_many_arguments)]
fn draw_segmented<F>(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    pal: &CandyPalette,
    x: i32,
    y: i32,
    total_w: i32,
    labels: &[&[u8]],
    active_idx: usize,
    mut make_act: F,
) where
    F: FnMut(usize) -> UiAction,
{
    let n = labels.len().max(1) as i32;
    draw_noir_well(buf, w, h, x, y, total_w, 28, 8, pal.specular, pal);
    let seg_w = ((total_w - 6) / n).max(32);
    for (i, &lbl) in labels.iter().enumerate() {
        let sx = x + 3 + i as i32 * seg_w;
        let sw = if i + 1 == labels.len() { x + total_w - 3 - sx } else { seg_w - 2 };
        let act = make_act(i);
        let active = i == active_idx;
        let hovered = gui.hovered == Some(act);
        if active {
            fill_rounded_rect(buf, w, h, sx, y + 3, sw, 22, 6, pal.accent);
        } else if hovered {
            fill_rounded_rect(buf, w, h, sx, y + 3, sw, 22, 6, pal.control_hover);
        }
        let tw = g.measure(if active { 1 } else { 0 }, 11, lbl).min(sw - 6);
        let tx = sx + ((sw - tw) / 2).max(3);
        let ink = if active { pal.text_on_accent } else { pal.text_dim };
        g.draw_text(buf, w, h, tx, y + 7, sw - 6, 11, if active { 1 } else { 0 }, lbl, ink);
        gui.push_hit(sx, y + 2, sw, 24, act);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_appearance(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;

    // Theme Mode Card.
    draw_noir_card(buf, w, h, x, y, cw, 66, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 12, b"Theme", pal.text);
    let cur_theme = m.values.value(id::THEME).clamp(0, 2) as usize;
    draw_segmented(
        buf,
        w,
        h,
        g,
        gui,
        pal,
        x + 14,
        y + 30,
        cw - 28,
        &[b"Light", b"Dark", b"High Contrast"],
        cur_theme,
        |i| UiAction::SetTheme(i as i32),
    );
    y += 78;

    // 4 Accent Tints Picker Card.
    draw_noir_card(buf, w, h, x, y, cw, 82, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 12, b"Accent colour", pal.text);
    let cur_accent = (m.values.value(id::ACCENT) as u32) & 0x00FF_FFFF;
    let card_gap = 10;
    let tint_w = ((cw - 28 - card_gap * 3) / 4).max(76);
    for (i, (name, rgb_i32)) in ACCENT_TINTS.iter().enumerate() {
        let tx = x + 14 + i as i32 * (tint_w + card_gap);
        let ty = y + 32;
        let act = UiAction::SetAccent(*rgb_i32);
        let selected = cur_accent == *rgb_i32 as u32
            || (i == 0 && cur_accent == 0x00D6_336C);
        let hovered = gui.hovered == Some(act);
        let bg = if selected { pal.selection } else if hovered { pal.control_hover } else { pal.well };
        let rim = if selected { *rgb_i32 as u32 } else { pal.specular };
        fill_rounded_rect(buf, w, h, tx, ty, tint_w, 38, 8, rim);
        fill_rounded_rect(buf, w, h, tx + 1, ty + 1, tint_w - 2, 36, 7, bg);
        draw_candy_swatch(buf, w, h, tx + 10, ty + 9, 20, *rgb_i32 as u32, selected, hovered, pal);
        draw_sans_sm(
            buf,
            w,
            h,
            g,
            tx + 36,
            ty + 12,
            tint_w - 42,
            name.as_bytes(),
            if selected { pal.text } else { pal.text_dim },
        );
        gui.push_hit(tx, ty, tint_w, 38, act);
    }
    y += 94;

    // Glass and motion.
    draw_noir_card(buf, w, h, x, y, cw, 98, 10, pal);
    let frosted_on = m.values.value(id::REDUCE_TRANSPARENCY) == 0;
    draw_toggle_row(
        buf, w, h, g, gui, pal, x, y, cw,
        b"Translucent glass",
        b"SilkBar, menus and popovers blur what is behind them",
        frosted_on,
        UiAction::ToggleFrostedGlass,
        false,
    );
    let anim_on = m.values.value(id::ANIMATIONS) != 0;
    draw_toggle_row(
        buf, w, h, g, gui, pal, x, y + 48, cw,
        b"Animations",
        b"Windows, desktops and the SilkBar move smoothly",
        anim_on,
        UiAction::ToggleAnimations,
        true,
    );
    y += 118;

    // One-click Noir Presets.
    draw_sans_bold(buf, w, h, g, x + 2, y, cw, 12, b"Presets", pal.text_dim);
    y += 20;
    for (idx, p) in PROFILES.iter().enumerate() {
        let act = UiAction::ApplyProfile(idx);
        let active = gui.active_profile == Some(idx);
        let hovered = gui.hovered == Some(act);
        draw_noir_card(buf, w, h, x, y, cw, 48, 9, pal);
        if active {
            fill_rounded_rect(buf, w, h, x + 1, y + 1, cw - 2, 46, 8, pal.selection);
        } else if hovered {
            fill_rounded_rect(buf, w, h, x + 1, y + 1, cw - 2, 46, 8, pal.control);
        }
        draw_candy_swatch(buf, w, h, x + 14, y + 12, 24, p.accent as u32, active, hovered, pal);
        draw_sans_bold(buf, w, h, g, x + 48, y + 8, cw - 140, 13, p.name.as_bytes(), pal.text);
        draw_sans_sm(buf, w, h, g, x + 48, y + 26, cw - 140, p.subtitle.as_bytes(), pal.text_dim);
        let badge_col = if active { pal.accent } else { pal.control };
        let badge_ink = if active { pal.text_on_accent } else { pal.text };
        draw_candy_badge(buf, w, h, x + cw - 78, y + 13, 64, 22, badge_col, pal);
        draw_sans_bold(buf, w, h, g, x + cw - 62, y + 16, 48, 11, if active { b"Active" } else { b"Apply" }, badge_ink);
        gui.push_hit(x, y, cw, 48, act);
        y += 56;
    }
    y - start_y
}

#[allow(clippy::too_many_arguments)]
fn render_privacy(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;

    // The lock screen password (idle and lock timing live in Lock Screen & Power).
    draw_noir_card(buf, w, h, x, y, cw, 54, 12, pal);
    draw_sans(buf, w, h, g, x + 16, y + 10, cw - 200, b"Login password", pal.text);
    draw_sans_sm(buf, w, h, g, x + 16, y + 29, cw - 200, b"Unlocks the lock screen and your encrypted home", pal.text_dim);
    let pw_act = UiAction::StartPassword;
    draw_candy_button(buf, w, h, x + cw - 166, y + 13, 150, 28, 7, ButtonStyle::Normal, gui.btn_state(pw_act), pal);
    draw_sans(buf, w, h, g, x + cw - 150, y + 19, 130, b"Change Password...", pal.text);
    gui.push_hit(x + cw - 166, y + 13, 150, 28, pw_act);
    y += 76;

    // First-Run Consent Defaults Card.
    draw_noir_card(buf, w, h, x, y, cw, 118, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Default Consent for New Programs", pal.text);
    let net_v = m.values.value(id::FIRST_RUN_NETWORK).clamp(0, 2) as usize;
    let mic_v = m.values.value(id::FIRST_RUN_MICROPHONE).clamp(0, 2) as usize;
    draw_sans(buf, w, h, g, x + 14, y + 40, 130, b"Network", pal.text);
    draw_segmented(buf, w, h, g, gui, pal, x + 150, y + 34, cw - 164, &[b"Ask", b"Deny", b"Allow"], net_v, |i| UiAction::SetSettingValue(id::FIRST_RUN_NETWORK, i as i32));
    draw_sans(buf, w, h, g, x + 14, y + 80, 130, b"Microphone", pal.text);
    draw_segmented(buf, w, h, g, gui, pal, x + 150, y + 74, cw - 164, &[b"Ask", b"Deny", b"Allow"], mic_v, |i| UiAction::SetSettingValue(id::FIRST_RUN_MICROPHONE, i as i32));
    y += 130;

    // Per-App Permissions List (`grants::Row`).
    let rows_h = if gui.grant_count == 0 { 64 } else { 36 + gui.grant_count as i32 * 40 };
    draw_noir_card(buf, w, h, x, y, cw, rows_h, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Application Permissions", pal.text);
    if gui.grant_count == 0 {
        draw_sans_sm(buf, w, h, g, x + 14, y + 34, cw - 28, b"No grafted packages currently request Network or Microphone grants.", pal.text_dim);
    } else {
        for i in 0..gui.grant_count {
            let row = gui.grant_rows[i];
            let ry = y + 34 + i as i32 * 40;
            if i > 0 {
                fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline);
            }
            draw_sans_bold(buf, w, h, g, x + 14, ry + 11, 130, 13, row.program(), pal.text);
            let perm_col = if row.bit == grants::GRANTS[0].0 { 0x003B_82F6 } else { 0x00F4_3F5E };
            draw_candy_badge(buf, w, h, x + 148, ry + 9, 86, 20, perm_col, pal);
            draw_sans_bold(buf, w, h, g, x + 158, ry + 12, 70, 11, row.word().as_bytes(), 0x00FF_FFFF);

            let (st_lbl, st_col): (&[u8], u32) = if !row.answered {
                (b"Unasked", pal.control)
            } else if row.allowed {
                (b"Allowed", pal.mint)
            } else {
                (b"Denied", pal.danger)
            };
            draw_candy_badge(buf, w, h, x + 244, ry + 9, 70, 20, st_col, pal);
            draw_sans_bold(buf, w, h, g, x + 252, ry + 12, 58, 11, st_lbl, if row.answered && row.allowed { 0x000B_0D12 } else { pal.text });

            // Clickable Allow & Revoke pills.
            let allow_act = UiAction::SetGrant(i, true);
            let deny_act = UiAction::SetGrant(i, false);
            let ax = x + cw - 134;
            let dx = x + cw - 68;
            draw_candy_button(buf, w, h, ax, ry + 8, 58, 22, 6, if row.answered && row.allowed { ButtonStyle::Active } else { ButtonStyle::Normal }, gui.btn_state(allow_act), pal);
            draw_sans_sm(buf, w, h, g, ax + 12, ry + 12, 40, b"Allow", pal.text);
            gui.push_hit(ax, ry + 6, 58, 26, allow_act);

            draw_candy_button(buf, w, h, dx, ry + 8, 56, 22, 6, if row.answered && !row.allowed { ButtonStyle::Danger } else { ButtonStyle::Normal }, gui.btn_state(deny_act), pal);
            draw_sans_sm(buf, w, h, g, dx + 8, ry + 12, 44, b"Revoke", pal.text);
            gui.push_hit(dx, ry + 6, 56, 26, deny_act);
        }
    }
    y += rows_h + 12;
    y - start_y
}

#[allow(clippy::too_many_arguments)]
fn render_storage_install(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;

    // Storage Facts Summary Card (if loaded from Files).
    let info = &m.info[..m.info_len];
    if !info.is_empty() {
        let mut line_count = 0i32;
        for l in info.split(|&b| b == b'\n') {
            if !l.is_empty() { line_count += 1; }
        }
        let info_h = (32 + line_count.min(6) * 17).max(58);
        draw_noir_card(buf, w, h, x, y, cw, info_h, 10, pal);
        draw_sans_bold(buf, w, h, g, x + 14, y + 9, cw - 28, 12, b"Active Filesystem & Volumes", pal.text);
        let mut ly = y + 29;
        for l in info.split(|&b| b == b'\n').filter(|l| !l.is_empty()).take(6) {
            draw_sans_sm(buf, w, h, g, x + 14, ly, cw - 28, l, pal.text_dim);
            ly += 17;
        }
        y += info_h + 10;
    }

    // 1. Visual horizontal color-coded GPT Partition Bar card.
    let bar_card_h = 88;
    draw_noir_card(buf, w, h, x, y, cw, bar_card_h, 10, pal);
    let mut hdr = [0u8; 64];
    let mut hlen = 0usize;
    let prefix = b"GPT Disk Partition Map";
    hdr[..prefix.len()].copy_from_slice(prefix);
    hlen += prefix.len();
    if gui.install.total_sectors > 0 {
        let mut sz = [0u8; 16];
        let sl = format_size_short(gui.install.total_sectors, &mut sz);
        let sep = b" (";
        hdr[hlen..hlen + sep.len()].copy_from_slice(sep);
        hlen += sep.len();
        let take = sl.min(hdr.len() - hlen - 1);
        hdr[hlen..hlen + take].copy_from_slice(&sz[..take]);
        hlen += take;
        hdr[hlen] = b')';
        hlen += 1;
    }
    draw_sans_bold(buf, w, h, g, x + 14, y + 9, cw - 110, 12, &hdr[..hlen], pal.text);

    let ref_w = 78;
    let ref_act = UiAction::InstallRefresh;
    draw_candy_button(buf, w, h, x + cw - ref_w - 10, y + 6, ref_w, 22, 7, ButtonStyle::Normal, gui.btn_state(ref_act), pal);
    draw_sans_sm(buf, w, h, g, x + cw - ref_w + 6, y + 10, ref_w - 12, b"Refresh", pal.text);
    gui.push_hit(x + cw - ref_w - 10, y + 6, ref_w, 22, ref_act);

    let bar_x = x + 14;
    let bar_y = y + 34;
    let bar_w = (cw - 28).max(80);
    let bar_h = 28;
    fill_rounded_rect(buf, w, h, bar_x, bar_y, bar_w, bar_h, 6, pal.well);

    let count = gui.install.part_count;
    if count > 0 {
        let sum_sectors: u64 = gui.install.parts[..count].iter().map(|p| p.sectors.max(1)).sum::<u64>().max(1);
        let min_seg = 24.min(bar_w / (count as i32).max(1)).max(8);
        let mut sx = bar_x;
        let bar_right = bar_x + bar_w;
        for i in 0..count {
            let p = gui.install.parts[i];
            let rem_parts = (count - 1 - i) as i32;
            let raw_w = ((p.sectors as u128 * bar_w as u128) / sum_sectors as u128) as i32;
            let max_here = (bar_right - sx - rem_parts * min_seg).max(min_seg);
            let seg_w = if i + 1 == count { (bar_right - sx).max(1) } else { raw_w.clamp(min_seg, max_here) };
            let selected = gui.install.selected == Some(i);
            let col = p.kind.color();
            if selected {
                fill_rounded_rect(buf, w, h, sx, bar_y - 2, seg_w.saturating_sub(2).max(4), bar_h + 4, 5, 0x00FF_FFFF);
                fill_rounded_rect(buf, w, h, sx + 2, bar_y, seg_w.saturating_sub(6).max(2), bar_h, 4, col);
            } else {
                fill_rounded_rect(buf, w, h, sx, bar_y, seg_w.saturating_sub(2).max(4), bar_h, 4, col);
            }
            if seg_w >= 46 {
                let lbl = if p.kind == DiskPartKind::FreeSpace { b"Free" as &[u8] } else { p.kind.label().as_bytes() };
                draw_sans_bold(buf, w, h, g, sx + 6, bar_y + 7, seg_w - 10, 11, lbl, 0x000B_0D12);
            }
            if p.replaceable {
                gui.push_hit(sx, bar_y, seg_w, bar_h, UiAction::SelectInstallPart(i));
            }
            sx += seg_w;
        }
    } else {
        let msg: &[u8] = if gui.install.loaded {
            b"No GPT partitions detected (click Refresh or use Spindle `graft`)."
        } else {
            b"Click Refresh to scan GPT partitions."
        };
        draw_sans_sm(buf, w, h, g, bar_x + 10, bar_y + 8, bar_w - 20, msg, pal.text_dim);
    }

    let legend: [(&[u8], u32); 5] = [
        (b"ESP", DiskPartKind::Esp.color()),
        (b"Windows", DiskPartKind::Windows.color()),
        (b"Linux", DiskPartKind::Linux.color()),
        (b"SexOS", DiskPartKind::SexOs.color()),
        (b"Free", DiskPartKind::FreeSpace.color()),
    ];
    let mut lx = bar_x;
    for (lbl, col) in legend {
        if lx + 72 > bar_x + bar_w { break; }
        fill_rounded_rect(buf, w, h, lx, y + 69, 10, 10, 3, col);
        draw_sans_sm(buf, w, h, g, lx + 14, y + 67, 56, lbl, pal.text_dim);
        lx += g.measure(0, 11, lbl) + 28;
    }
    y += bar_card_h + 10;

    // 2. Clickable Partition Rows.
    for i in 0..count {
        let p = gui.install.parts[i];
        let selected = gui.install.selected == Some(i);
        let act = UiAction::SelectInstallPart(i);
        draw_noir_card(buf, w, h, x, y, cw, 30, 8, pal);
        if selected {
            fill_rounded_rect(buf, w, h, x + 1, y + 1, cw - 2, 28, 7, pal.selection);
        } else if p.replaceable && gui.hovered == Some(act) {
            fill_rounded_rect(buf, w, h, x + 1, y + 1, cw - 2, 28, 7, pal.control);
        }
        fill_rounded_rect(buf, w, h, x + 10, y + 9, 12, 12, 4, p.kind.color());

        let mut num_lbl = [0u8; 8];
        let num_len = if p.kind == DiskPartKind::FreeSpace {
            num_lbl[..4].copy_from_slice(b"FREE");
            4
        } else {
            num_lbl[0] = b'#';
            1 + format_u64_ascii(p.part_num as u64, &mut num_lbl[1..])
        };
        draw_mono(buf, w, h, g, x + 28, y + 8, 44, &num_lbl[..num_len], pal.text);
        let name_col = if p.replaceable { pal.text } else { pal.text_dim };
        draw_sans(buf, w, h, g, x + 76, y + 8, (cw - 270).max(80), p.name_bytes(), name_col);
        draw_sans_sm(buf, w, h, g, x + cw - 190, y + 9, 64, p.kind.label().as_bytes(), pal.text_dim);

        let mut sz = [0u8; 16];
        let sz_len = format_size_short(p.sectors, &mut sz);
        draw_mono(buf, w, h, g, x + cw - 130, y + 8, 66, &sz[..sz_len], name_col);

        if !p.replaceable {
            draw_candy_badge(buf, w, h, x + cw - 68, y + 5, 60, 20, 0x003B_2F1A, pal);
            draw_sans_bold(buf, w, h, g, x + cw - 60, y + 8, 48, 10, b"LOCKED", 0x00FB_BF24);
        } else {
            let pill_col = if selected { pal.accent } else { pal.control };
            let pill_ink = if selected { pal.text_on_accent } else { pal.text };
            let pill_txt: &[u8] = if selected { b"Target" } else { b"Select" };
            draw_candy_badge(buf, w, h, x + cw - 68, y + 5, 60, 20, pill_col, pal);
            draw_sans_bold(buf, w, h, g, x + cw - 57, y + 8, 48, 10, pill_txt, pill_ink);
            gui.push_hit(x, y, cw, 30, act);
        }
        y += 34;
    }

    // 3. Safety Summary Panel & Action Buttons.
    let summary_h = 84;
    let mut sum_buf = [0u8; 160];
    let (sum_len, is_amber) = gui.install.safety_summary(&mut sum_buf);
    let has_target = gui.install.selected_row().is_some();
    let badge_bg = if !has_target { pal.control } else if is_amber { pal.honey } else { pal.mint };
    let badge_lbl: &[u8] = if !has_target { b"SAFETY" } else if is_amber { b"SINGLE-PART" } else { b"SAFE FREE" };

    draw_noir_card(buf, w, h, x, y, cw, summary_h, 10, pal);
    fill_rounded_rect(buf, w, h, x + 2, y + 6, 4, summary_h - 12, 2, badge_bg);
    draw_candy_badge(buf, w, h, x + 14, y + 8, 92, 20, badge_bg, pal);
    draw_sans_bold(buf, w, h, g, x + 22, y + 11, 80, 10, badge_lbl, 0x000B_0D12);

    let split_at = sum_buf[..sum_len].iter().take(68).rposition(|&b| b == b' ').unwrap_or(sum_len.min(68));
    draw_sans_sm(buf, w, h, g, x + 114, y + 11, cw - 128, &sum_buf[..split_at], pal.text);
    if split_at < sum_len {
        draw_sans_sm(buf, w, h, g, x + 14, y + 34, cw - 28, sum_buf[split_at..sum_len].trim_ascii_start(), pal.text);
    }

    let rep = gui.install.report_bytes();
    if !rep.is_empty() {
        let mut ry = y + 52;
        for line in rep.split(|&b| b == b'\n').filter(|l| !l.is_empty()).take(2) {
            draw_sans_sm(buf, w, h, g, x + 14, ry, cw - 28, line, pal.text_dim);
            ry += 15;
        }
    } else {
        draw_sans_sm(buf, w, h, g, x + 14, y + 54, cw - 28, b"Click 'Plan Graft' for a dry-run preview before writing anything.", pal.text_dim);
    }
    y += summary_h + 10;

    // Language, keyboard and zone the new system starts in (carried by the installer).
    y += panes::render_groups(buf, w, h, g, gui, m, pal, x, y, cw, panes::GRAFT, _top, _bot);

    let plan_w = 132;
    let go_w = 132;
    let plan_style = if has_target { ButtonStyle::Normal } else { ButtonStyle::Disabled };
    let plan_act = UiAction::InstallPlan;
    draw_candy_button(buf, w, h, x, y, plan_w, 30, 8, plan_style, if has_target { gui.btn_state(plan_act) } else { ButtonState::Rest }, pal);
    draw_sans_bold(buf, w, h, g, x + 26, y + 8, plan_w - 20, 12, b"Plan Graft", button_text_color(plan_style, pal));
    if has_target { gui.push_hit(x, y, plan_w, 30, plan_act); }

    let go_x = x + plan_w + 12;
    let go_style = if has_target { ButtonStyle::Primary } else { ButtonStyle::Disabled };
    let go_act = UiAction::InstallExecute;
    draw_candy_button(buf, w, h, go_x, y, go_w, 30, 8, go_style, if has_target { gui.btn_state(go_act) } else { ButtonState::Rest }, pal);
    draw_sans_bold(buf, w, h, g, go_x + 28, y + 8, go_w - 20, 12, b"Graft Now", button_text_color(go_style, pal));
    if has_target { gui.push_hit(go_x, y, go_w, 30, go_act); }
    y += 40;
    y - start_y
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

/// Draws a clickable Candy Lavender rounded text input field.
/// When `masked` is true and `value` is non-empty, renders crisp masked dots (`••••••••`).
#[allow(clippy::too_many_arguments)]
fn draw_text_input(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    pal: &CandyPalette,
    x: i32,
    y: i32,
    iw: i32,
    ih: i32,
    value: &[u8],
    placeholder: &[u8],
    masked: bool,
    field: UpdatesField,
) {
    let focused = gui.updates.focused_field == Some(field);
    let act = UiAction::FocusUpdatesField(field);
    let hovered = gui.hovered == Some(act);

    let rim = if focused {
        pal.accent
    } else if hovered {
        pal.rim_accent
    } else {
        pal.hairline
    };
    fill_rounded_rect(buf, w, h, x, y, iw, ih, 6, rim);
    fill_rounded_rect(buf, w, h, x + 1, y + 1, iw - 2, ih - 2, 5, pal.control);

    let inner_x = x + 8;
    let inner_w = (iw - 16).max(8);
    let text_y = y + (ih - CELL_H as i32) / 2;

    if value.is_empty() {
        if focused {
            draw_sans(buf, w, h, g, inner_x, text_y, inner_w, b"_", pal.accent);
        } else {
            draw_sans(buf, w, h, g, inner_x, text_y, inner_w, placeholder, pal.text_dim);
        }
    } else if masked {
        // Render masked password dots (up to 16 crisp dots, minimum 8 when set).
        let max_dots = ((inner_w - 12) / 10).clamp(1, 16) as usize;
        let dot_count = value.len().clamp(8, max_dots).min(max_dots);
        let dot_y = y + ih / 2 - 2;
        for i in 0..dot_count {
            fill_rounded_rect(buf, w, h, inner_x + i as i32 * 10, dot_y, 5, 5, 2, pal.text);
        }
        if focused {
            let cx = inner_x + dot_count as i32 * 10 + 2;
            if cx + 8 <= x + iw - 4 {
                draw_sans(buf, w, h, g, cx, text_y, 10, b"_", pal.accent);
            }
        }
    } else {
        // Show the trailing portion of long values when focused so typing stays visible.
        let max_chars = (inner_w / CELL_W as i32).max(1) as usize;
        let show_chars = if focused { max_chars.saturating_sub(1).max(1) } else { max_chars };
        let start = if focused && value.len() > show_chars {
            value.len() - show_chars
        } else {
            0
        };
        let slice = &value[start..];
        draw_sans(buf, w, h, g, inner_x, text_y, inner_w, slice, pal.text);
        if focused {
            let cx = inner_x + (slice.len().min(show_chars) as i32) * CELL_W as i32;
            if cx + CELL_W as i32 <= x + iw - 4 {
                draw_sans(buf, w, h, g, cx, text_y, CELL_W as i32, b"_", pal.accent);
            }
        }
    }

    gui.push_hit(x, y, iw, ih, act);
}

#[allow(clippy::too_many_arguments)]
fn render_updates(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;
    let info = &m.info[..m.info_len];

    // 1. SexOS System Update Card (public github.com/xirtus/sexos Releases).
    let sys_h = 186;
    draw_candy_panel(buf, w, h, x, y, cw, sys_h, 10, pal);
    let update_avail = matches!(gui.updates.update_result, UpdateCheckResult::Available { .. });
    let sys_bar_col = match gui.updates.update_result {
        UpdateCheckResult::Available { .. } => 0x00A7_8BFA, // Candy Lavender alert
        UpdateCheckResult::UpToDate { .. } => 0x0034_D399,  // Mint up-to-date
        UpdateCheckResult::Error => 0x00F4_3F5E,            // Rose error
        UpdateCheckResult::None => pal.accent,
    };
    fill_rounded_rect(buf, w, h, x + 2, y + 6, 4, sys_h - 12, 2, sys_bar_col);
    draw_sans(buf, w, h, g, x + 14, y + 8, cw - 120, b"SexOS System Updates (xirtus/sexos)", pal.text);

    let (slot_badge, slot_col): (&[u8], u32) = if contains_bytes(info, b"slot A") {
        (b"SLOT A", pal.mint)
    } else if contains_bytes(info, b"slot B") {
        (b"SLOT B", pal.sky)
    } else if contains_bytes(info, b"USB stick") {
        (b"LIVE USB", pal.honey)
    } else {
        (b"A/B SLOT", pal.accent)
    };
    draw_candy_badge(buf, w, h, x + cw - 92, y + 6, 80, 20, slot_col, pal);
    draw_sans(buf, w, h, g, x + cw - 84, y + 8, 68, slot_badge, 0x0010_0C1C);

    // Compact local slot & version summary (up to 2 lines from Files).
    let mut ly = y + 32;
    let mut shown_lines = 0usize;
    if !info.is_empty() {
        for line in info.split(|&b| b == b'\n') {
            if shown_lines >= 2 {
                break;
            }
            if !line.is_empty() {
                draw_sans(buf, w, h, g, x + 14, ly, cw - 28, line, pal.text_dim);
                ly += 17;
                shown_lines += 1;
            }
        }
    } else {
        draw_sans(buf,
            w,
            h,
            g,
            x + 14,
            ly,
            cw - 28,
            b"Atomic A/B system updates from github.com/xirtus/sexos Releases.",
            pal.text_dim,
        );
    }

    // Editable Release Feed URL row.
    let cfg = gui.updates.config;
    let feed_y = y + 70;
    draw_sans(buf, w, h, g, x + 14, feed_y + 4, 48, b"Feed:", pal.text_dim);
    let feed_val = if cfg.feed_url_len > 0 {
        &cfg.feed_url[..cfg.feed_url_len]
    } else {
        updates::DEFAULT_FEED_URL.as_bytes()
    };
    draw_text_input(
        buf,
        w,
        h,
        g,
        gui,
        pal,
        x + 62,
        feed_y,
        (cw - 76).max(120),
        24,
        feed_val,
        updates::DEFAULT_FEED_URL.as_bytes(),
        false,
        UpdatesField::FeedUrl,
    );

    // Candy Lavender Update Alert Banner.
    let banner_y = y + 100;
    let banner_h = 34;
    let mut banner_buf = [0u8; 96];
    let banner_len = updates::format_update_banner(gui.updates.update_result, &mut banner_buf);
    let (banner_bg, banner_fg, banner_txt): (u32, u32, &[u8]) = match gui.updates.update_result {
        UpdateCheckResult::Available { .. } => (
            mix_rgb(pal.card, 0x00A7_8BFA, 72),
            pal.text,
            &banner_buf[..banner_len],
        ),
        UpdateCheckResult::UpToDate { .. } => (
            mix_rgb(pal.card, 0x0034_D399, 54),
            pal.text,
            &banner_buf[..banner_len],
        ),
        UpdateCheckResult::Error => (
            mix_rgb(pal.card, 0x00F4_3F5E, 56),
            pal.text,
            gui.updates.system_status_bytes(),
        ),
        UpdateCheckResult::None => (
            pal.control,
            pal.text_dim,
            gui.updates.system_status_bytes(),
        ),
    };
    fill_rounded_rect(buf, w, h, x + 14, banner_y, cw - 28, banner_h, 8, banner_bg);
    if update_avail {
        draw_candy_badge(buf, w, h, x + 22, banner_y + 7, 52, 20, pal.accent, pal);
        draw_sans(buf, w, h, g, x + 32, banner_y + 9, 40, b"NEW", pal.text_on_accent);
        draw_sans(buf, w, h, g, x + 82, banner_y + 9, cw - 106, banner_txt, banner_fg);
    } else {
        draw_sans(buf, w, h, g, x + 24, banner_y + 9, cw - 48, banner_txt, banner_fg);
    }

    // System update buttons: Check for Updates | Install Update | Refresh Slot.
    let sys_btn_y = y + sys_h - 36;
    let chk_w = 160;
    let chk_act = UiAction::CheckSystemUpdate;
    let chk_style = if update_avail { ButtonStyle::Normal } else { ButtonStyle::Primary };
    draw_candy_button(buf, w, h, x + 14, sys_btn_y, chk_w, 26, 8, chk_style, gui.btn_state(chk_act), pal);
    draw_sans(buf,
        w,
        h,
        g,
        x + 26,
        sys_btn_y + 5,
        chk_w - 20,
        b"Check for Updates",
        button_text_color(chk_style, pal),
    );
    gui.push_hit(x + 14, sys_btn_y, chk_w, 26, chk_act);

    let inst_x = x + 14 + chk_w + 10;
    let inst_w = 136;
    let inst_act = UiAction::InstallSystemUpdate;
    let inst_style = if update_avail { ButtonStyle::Primary } else { ButtonStyle::Normal };
    draw_candy_button(buf, w, h, inst_x, sys_btn_y, inst_w, 26, 8, inst_style, gui.btn_state(inst_act), pal);
    draw_sans(buf,
        w,
        h,
        g,
        inst_x + 14,
        sys_btn_y + 5,
        inst_w - 20,
        b"Graft Update",
        button_text_color(inst_style, pal),
    );
    gui.push_hit(inst_x, sys_btn_y, inst_w, 26, inst_act);

    let ref_x = inst_x + inst_w + 10;
    let ref_w = 116;
    if ref_x + ref_w <= x + cw - 10 {
        let ref_act = UiAction::RefreshUpdates;
        draw_candy_button(buf, w, h, ref_x, sys_btn_y, ref_w, 26, 8, ButtonStyle::Subtle, gui.btn_state(ref_act), pal);
        draw_sans(buf, w, h, g, ref_x + 10, sys_btn_y + 5, ref_w - 16, b"Refresh Slot", pal.text_dim);
        gui.push_hit(ref_x, sys_btn_y, ref_w, 26, ref_act);
    }

    y += sys_h + 10;

    // 2. User-Configurable Private Dotfiles Sync Card (/data/tatami/dotfiles.conf).
    let dot_h = (_bot - y).clamp(210, 240);
    draw_candy_panel(buf, w, h, x, y, cw, dot_h, 10, pal);
    let dot_col = if gui.updates.dotfiles_synced {
        0x0034_D399
    } else if cfg.has_valid_repo() {
        pal.accent
    } else {
        0x0064_748B
    };
    fill_rounded_rect(buf, w, h, x + 2, y + 6, 4, dot_h - 12, 2, dot_col);
    draw_sans(buf, w, h, g, x + 14, y + 8, cw - 124, b"Private Dotfiles Sync (GitHub Raw)", pal.text);

    let dot_badge: &[u8] = if gui.updates.dotfiles_synced {
        b"SYNCED"
    } else if cfg.has_valid_repo() {
        b"READY"
    } else {
        b"SETUP"
    };
    draw_candy_badge(buf, w, h, x + cw - 86, y + 6, 74, 20, dot_col, pal);
    draw_sans(buf, w, h, g, x + cw - 76, y + 8, 60, dot_badge, 0x0010_0C1C);

    // Row 1: Dotfiles Repo (owner/repo) + Branch.
    let r1_y = y + 34;
    let branch_lbl_w = 62;
    let branch_in_w = 96;
    let repo_in_w = (cw - 14 - 56 - 10 - branch_lbl_w - branch_in_w - 14).max(120);
    draw_sans(buf, w, h, g, x + 14, r1_y + 4, 52, b"Repo:", pal.text_dim);
    draw_text_input(
        buf,
        w,
        h,
        g,
        gui,
        pal,
        x + 68,
        r1_y,
        repo_in_w,
        24,
        &cfg.repo[..cfg.repo_len],
        DOTFILES_PLACEHOLDER.as_bytes(),
        false,
        UpdatesField::DotfilesRepo,
    );

    let br_lbl_x = x + 68 + repo_in_w + 10;
    draw_sans(buf, w, h, g, br_lbl_x, r1_y + 4, branch_lbl_w, b"Branch:", pal.text_dim);
    let br_val = if cfg.branch_len > 0 {
        &cfg.branch[..cfg.branch_len]
    } else {
        b""
    };
    draw_text_input(
        buf,
        w,
        h,
        g,
        gui,
        pal,
        br_lbl_x + branch_lbl_w,
        r1_y,
        branch_in_w,
        24,
        br_val,
        updates::DEFAULT_BRANCH.as_bytes(),
        false,
        UpdatesField::DotfilesBranch,
    );

    // Row 2: GitHub Token (masked as dots).
    let r2_y = y + 64;
    draw_sans(buf, w, h, g, x + 14, r2_y + 4, 52, b"Token:", pal.text_dim);
    draw_text_input(
        buf,
        w,
        h,
        g,
        gui,
        pal,
        x + 68,
        r2_y,
        (cw - 82).max(120),
        24,
        &cfg.token[..cfg.token_len],
        b"ghp_... (optional, masked for private repos)",
        true,
        UpdatesField::DotfilesToken,
    );

    // Row 3: Auto-sync toggle.
    let tog_y = y + 95;
    draw_sans(buf, w, h, g, x + 14, tog_y + 2, cw - 90, b"Auto-sync dotfiles on login", pal.text);
    let tog_act = UiAction::ToggleDotfilesAutoSync;
    draw_candy_toggle(buf, w, h, x + cw - 62, tog_y, 46, 22, gui.updates.config.auto_sync, gui.btn_state(tog_act), pal);
    gui.push_hit(x + cw - 66, tog_y - 2, 54, 26, tog_act);

    // Row 4: Sync targets & status.
    draw_sans(buf,
        w,
        h,
        g,
        x + 14,
        y + 123,
        cw - 28,
        b"Files: brootlite/provider_pack.json, tailor/proxy.conf, wifi.conf",
        pal.text_dim,
    );
    let st_col = if gui.updates.dotfiles_synced { 0x0034_D399 } else { pal.accent };
    draw_sans(buf, w, h, g, x + 14, y + 144, cw - 28, gui.updates.dotfiles_status_bytes(), st_col);

    // Row 5: Save Config & Sync Dotfiles Now buttons.
    let dot_btn_y = y + dot_h - 34;
    let save_w = 120;
    let save_act = UiAction::SaveDotfilesConfig;
    draw_candy_button(buf, w, h, x + 14, dot_btn_y, save_w, 26, 8, ButtonStyle::Normal, gui.btn_state(save_act), pal);
    draw_sans(buf, w, h, g, x + 28, dot_btn_y + 5, save_w - 20, b"Save Config", pal.text);
    gui.push_hit(x + 14, dot_btn_y, save_w, 26, save_act);

    let sync_x = x + 14 + save_w + 10;
    let sync_w = 166;
    let sync_act = UiAction::SyncDotfiles;
    draw_candy_button(buf, w, h, sync_x, dot_btn_y, sync_w, 26, 8, ButtonStyle::Primary, gui.btn_state(sync_act), pal);
    draw_sans(buf, w, h, g, sync_x + 16, dot_btn_y + 5, sync_w - 20, b"Sync Dotfiles Now", pal.text_on_accent);
    gui.push_hit(sync_x, dot_btn_y, sync_w, 26, sync_act);
    y += dot_h + 12;
    y - start_y
}

fn format_rssi(rssi: i8, out: &mut [u8; 24]) -> usize {
    let mut n = 0usize;
    if rssi == 0 {
        out[..2].copy_from_slice(b"--");
        return 2;
    }
    if rssi < 0 {
        out[n] = b'-';
        n += 1;
    }
    let abs = rssi.unsigned_abs() as u64;
    n += format_u64_ascii(abs, &mut out[n..]);
    let suf = b" dBm";
    let take = suf.len().min(out.len().saturating_sub(n));
    out[n..n + take].copy_from_slice(&suf[..take]);
    n + take
}

#[allow(clippy::too_many_arguments)]
fn render_wifi(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    ch: i32,
) {
    let max_y = y + ch;

    // 1. Current Connection Status Card.
    let status_h = 78;
    draw_noir_card(buf, w, h, x, y, cw, status_h, 10, pal);
    let accent_bar = if gui.wifi.connected { 0x0034_D399 } else { pal.accent };
    fill_rounded_rect(buf, w, h, x + 2, y + 6, 4, status_h - 12, 2, accent_bar);

    draw_sans(buf, w, h, g, x + 14, y + 8, cw - 240, b"Current Wi-Fi Connection", pal.text);

    // Status pill badge.
    let badge_lbl: &[u8] = if gui.wifi.connected { b"CONNECTED" } else { b"DISCONNECTED" };
    let badge_col = if gui.wifi.connected { 0x0034_D399 } else { pal.control };
    let badge_ink = if gui.wifi.connected { 0x0010_0C1C } else { pal.text_dim };
    let badge_w = if gui.wifi.connected { 88 } else { 108 };
    draw_candy_badge(buf, w, h, x + 14, y + 30, badge_w, 20, badge_col, pal);
    draw_sans(buf, w, h, g, x + 20, y + 32, badge_w - 8, badge_lbl, badge_ink);

    // Connected SSID / Status text next to badge.
    let ssid_text: &[u8] = if gui.wifi.active_ssid_len > 0 {
        &gui.wifi.active_ssid[..gui.wifi.active_ssid_len]
    } else {
        gui.wifi.status_bytes()
    };
    draw_sans(buf, w, h, g, x + 22 + badge_w, y + 32, (cw - badge_w - 220).max(80), ssid_text, pal.text);

    // Second info line: IP & Signal quality.
    let mut meta = [0u8; 96];
    let mut mn = 0usize;
    let put_meta = |buf: &mut [u8; 96], at: &mut usize, bytes: &[u8]| {
        let take = bytes.len().min(buf.len().saturating_sub(*at));
        buf[*at..*at + take].copy_from_slice(&bytes[..take]);
        *at += take;
    };
    put_meta(&mut meta, &mut mn, b"IP: ");
    put_meta(&mut meta, &mut mn, gui.wifi.ip_bytes());
    put_meta(&mut meta, &mut mn, b"   Signal: ");
    let mut rbuf = [0u8; 24];
    let rlen = format_rssi(gui.wifi.signal_rssi, &mut rbuf);
    put_meta(&mut meta, &mut mn, &rbuf[..rlen]);
    if gui.wifi.signal_rssi != 0 {
        put_meta(&mut meta, &mut mn, b" (");
        put_meta(&mut meta, &mut mn, WifiState::signal_quality_label(gui.wifi.signal_rssi));
        put_meta(&mut meta, &mut mn, b")");
    }
    draw_sans(buf, w, h, g, x + 14, y + 54, cw - 220, &meta[..mn], pal.text_dim);

    // Action buttons on right of Status card: Scan Wi-Fi + Refresh.
    let scan_w = 96;
    let ref_w = 78;
    let ref_x = x + cw - ref_w - 10;
    let scan_x = ref_x - scan_w - 8;
    let scan_act = UiAction::WifiScan;
    draw_candy_button(buf, w, h, scan_x, y + 10, scan_w, 26, 8, ButtonStyle::Primary, gui.btn_state(scan_act), pal);
    draw_sans(buf, w, h, g, scan_x + 12, y + 15, scan_w - 16, b"Scan Wi-Fi", pal.text_on_accent);
    gui.push_hit(scan_x, y + 10, scan_w, 26, scan_act);

    let ref_act = UiAction::WifiRefresh;
    draw_candy_button(buf, w, h, ref_x, y + 10, ref_w, 26, 8, ButtonStyle::Normal, gui.btn_state(ref_act), pal);
    draw_sans(buf, w, h, g, ref_x + 11, y + 15, ref_w - 14, b"Refresh", pal.text);
    gui.push_hit(ref_x, y + 10, ref_w, 26, ref_act);

    y += status_h + 10;

    // 2. Known / Saved Networks Card (`/data/wifi.conf`).
    let known_count = gui.wifi.known_count;
    let known_rows = known_count.min(4);
    let known_h = (38 + known_rows.max(1) as i32 * 30 + 6).min((max_y - y - 160).max(74));
    draw_noir_card(buf, w, h, x, y, cw, known_h, 10, pal);
    draw_sans(buf, w, h, g, x + 14, y + 8, cw - 130, b"Known / Saved Networks (/data/wifi.conf)", pal.text);

    let mut cnt_buf = [0u8; 16];
    let mut cn = format_u64_ascii(known_count as u64, &mut cnt_buf);
    let suf = b" saved";
    cnt_buf[cn..cn + suf.len()].copy_from_slice(suf);
    cn += suf.len();
    draw_candy_badge(buf, w, h, x + cw - 82, y + 6, 70, 20, pal.control, pal);
    draw_sans(buf, w, h, g, x + cw - 74, y + 8, 58, &cnt_buf[..cn], pal.accent);

    let mut ky = y + 32;
    if known_count == 0 {
        draw_sans(
            buf,
            w,
            h,
            g,
            x + 14,
            ky + 4,
            cw - 28,
            b"No saved networks yet. Add or join a network below for boot auto-connect.",
            pal.text_dim,
        );
    } else {
        for i in 0..known_rows {
            if ky + 28 > y + known_h - 4 {
                break;
            }
            let entry = gui.wifi.known[i];
            draw_candy_selection_row(buf, w, h, x + 10, ky, cw - 20, 26, 7, pal);
            draw_sans(buf, w, h, g, x + 18, ky + 5, (cw - 290).max(80), entry.ssid_bytes(), pal.text);

            // Auto-connect Candy badge.
            let ac_w = 104;
            let ac_x = x + cw - 252;
            if ac_x > x + 120 {
                draw_candy_badge(buf, w, h, ac_x, ky + 3, ac_w, 20, pal.accent, pal);
                draw_sans(buf, w, h, g, ac_x + 6, ky + 5, ac_w - 8, b"Auto-connect", pal.text_on_accent);
            }

            // Connect button.
            let conn_w = 68;
            let conn_x = x + cw - 142;
            let conn_act = UiAction::WifiConnectKnown(i);
            draw_candy_button(buf, w, h, conn_x, ky + 2, conn_w, 22, 6, ButtonStyle::Normal, gui.btn_state(conn_act), pal);
            draw_sans(buf, w, h, g, conn_x + 6, ky + 5, conn_w - 8, b"Connect", pal.text);
            gui.push_hit(conn_x, ky + 2, conn_w, 22, conn_act);

            // Forget button.
            let fgt_w = 58;
            let fgt_x = x + cw - 68;
            let fgt_act = UiAction::WifiForgetKnown(i);
            draw_candy_button(buf, w, h, fgt_x, ky + 2, fgt_w, 22, 6, ButtonStyle::Subtle, gui.btn_state(fgt_act), pal);
            draw_sans(buf, w, h, g, fgt_x + 5, ky + 5, fgt_w - 8, b"Forget", pal.text_dim);
            gui.push_hit(fgt_x, ky + 2, fgt_w, 22, fgt_act);

            ky += 30;
        }
    }
    y += known_h + 10;

    // 3. Scan & Quick Join Card (available networks + SSID/Password form).
    let join_h = (max_y - y).max(126);
    draw_noir_card(buf, w, h, x, y, cw, join_h, 10, pal);
    draw_sans(buf, w, h, g, x + 14, y + 8, cw - 28, b"Available Networks & Quick Join", pal.text);

    // Available scanned networks list (above quick-join form).
    let form_y = (y + join_h - 46).max(y + 56);
    let mut sy = y + 30;
    if gui.wifi.scan_count == 0 {
        draw_sans(
            buf,
            w,
            h,
            g,
            x + 14,
            sy + 2,
            cw - 28,
            b"Click 'Scan Wi-Fi' to list nearby networks, or enter an SSID below.",
            pal.text_dim,
        );
    } else {
        for i in 0..gui.wifi.scan_count {
            if sy + 24 > form_y - 6 {
                break;
            }
            let s = gui.wifi.scanned[i];
            let act = UiAction::WifiSelectScan(i);
            let st = gui.btn_state(act);
            let style = if st == ButtonState::Hover { ButtonStyle::Active } else { ButtonStyle::Subtle };
            draw_candy_button(buf, w, h, x + 10, sy, cw - 20, 22, 6, style, st, pal);
            let name = if s.ssid_len > 0 { s.ssid_bytes() } else { b"(hidden)" };
            draw_sans(buf, w, h, g, x + 18, sy + 3, (cw - 210).max(80), name, pal.text);

            let mut rb = [0u8; 24];
            let rl = format_rssi(s.rssi, &mut rb);
            draw_sans(buf, w, h, g, x + cw - 178, sy + 3, 72, &rb[..rl], pal.text_dim);

            let sec_lbl: &[u8] = if s.security == 0 { b"Open" } else { b"WPA2/3" };
            draw_candy_badge(buf, w, h, x + cw - 86, sy + 2, 64, 18, pal.control, pal);
            draw_sans(buf, w, h, g, x + cw - 78, sy + 3, 52, sec_lbl, pal.accent);

            gui.push_hit(x + 10, sy, cw - 20, 22, act);
            sy += 24;
        }
    }

    // Quick-join input row: [SSID input] [Password input] [Save & Join].
    fill_solid(buf, w, h, x + 12, form_y - 6, cw - 24, 1, pal.hairline);
    let join_w = 104;
    let field_area = (cw - 36 - join_w).max(160);
    let ssid_w = (field_area * 48) / 100;
    let pass_w = (field_area - ssid_w - 8).max(76);
    let ssid_x = x + 12;
    let pass_x = ssid_x + ssid_w + 8;
    let join_x = x + cw - join_w - 12;

    // SSID box.
    let ssid_focused = gui.wifi.focus == WifiFieldFocus::Ssid;
    let ssid_act = UiAction::WifiFocusSsid;
    let ssid_style = if ssid_focused { ButtonStyle::Active } else { ButtonStyle::Normal };
    draw_candy_button(buf, w, h, ssid_x, form_y + 4, ssid_w, 28, 7, ssid_style, gui.btn_state(ssid_act), pal);
    if gui.wifi.form_ssid_len > 0 {
        draw_sans(buf, w, h, g, ssid_x + 8, form_y + 10, ssid_w - 14, gui.wifi.form_ssid_bytes(), pal.text);
    } else {
        draw_sans(buf, w, h, g, ssid_x + 8, form_y + 10, ssid_w - 14, b"SSID...", pal.text_dim);
    }
    gui.push_hit(ssid_x, form_y + 4, ssid_w, 28, ssid_act);

    // Password box (masked with '*').
    let pass_focused = gui.wifi.focus == WifiFieldFocus::Password;
    let pass_act = UiAction::WifiFocusPass;
    let pass_style = if pass_focused { ButtonStyle::Active } else { ButtonStyle::Normal };
    draw_candy_button(buf, w, h, pass_x, form_y + 4, pass_w, 28, 7, pass_style, gui.btn_state(pass_act), pal);
    if gui.wifi.form_pass_len > 0 {
        let mask = [b'*'; 63];
        draw_sans(buf, w, h, g, pass_x + 8, form_y + 10, pass_w - 14, &mask[..gui.wifi.form_pass_len], pal.text);
    } else {
        draw_sans(buf, w, h, g, pass_x + 8, form_y + 10, pass_w - 14, b"Passphrase...", pal.text_dim);
    }
    gui.push_hit(pass_x, form_y + 4, pass_w, 28, pass_act);

    // Save & Join button.
    let can_join = gui.wifi.form_ssid_len > 0;
    let join_act = UiAction::WifiJoinSubmit;
    let join_style = if can_join { ButtonStyle::Primary } else { ButtonStyle::Disabled };
    let join_state = if can_join { gui.btn_state(join_act) } else { ButtonState::Rest };
    draw_candy_button(buf, w, h, join_x, form_y + 4, join_w, 28, 8, join_style, join_state, pal);
    draw_sans(buf, w, h, g, join_x + 8, form_y + 10, join_w - 12, b"Save & Join", button_text_color(join_style, pal));
    gui.push_hit(join_x, form_y + 4, join_w, 28, join_act);
}

#[allow(clippy::too_many_arguments)]
fn render_accounts(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    _m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;
    let acct_name: [u8; NAME_MAX] = gui.account.name;
    let shown_name = if gui.account.editing { gui.account.edit_bytes() } else { &acct_name[..gui.account.name_len] };
    let mut shown = [0u8; NAME_MAX];
    let shown_len = shown_name.len();
    shown[..shown_len].copy_from_slice(shown_name);
    let picture = gui.account.picture;

    // The picture, large, with the name under it.
    let card_h = 250;
    draw_noir_card(buf, w, h, x, y, cw, card_h, 12, pal);
    let acx = x + cw / 2;
    draw_avatar(buf, w, h, g, acx, y + 62, 44, picture, &shown[..shown_len], 26);
    if gui.account.exists {
        let nw = g.measure(1, 20, &acct_name[..gui.account.name_len]).min(cw - 40);
        draw_sans_bold(buf, w, h, g, acx - nw / 2, y + 116, cw - 40, 20, &acct_name[..gui.account.name_len], pal.text);
        let sub: &[u8] = b"Keyholder \xE2\x80\xA2 signs in at the lock screen";
        let sw = g.measure(0, 11, sub).min(cw - 40);
        draw_sans_sm(buf, w, h, g, acx - sw / 2, y + 144, cw - 40, sub, pal.text_dim);
    } else {
        let msg: &[u8] = b"This computer has no account name yet. Type your name below.";
        let mw = g.measure(0, 13, msg).min(cw - 40);
        draw_sans(buf, w, h, g, acx - mw / 2, y + 120, cw - 40, msg, pal.accent);
    }
    // Picture colours, then the lips instead of the initial.
    let dot = 22;
    let gap = 8;
    let n = AVATAR_COLOURS.len() as i32;
    let row_w = n * dot + (n - 1) * gap + gap * 3 + 2 * dot;
    let mut dx = acx - row_w / 2;
    let dy = y + 176;
    for (i, _) in AVATAR_COLOURS.iter().enumerate() {
        let act = UiAction::SetAvatarColour(i as u8);
        let p = Picture { colour: i as u8, lips: false };
        if picture.colour as usize == i {
            fill_circle(buf, w, h, dx + dot / 2, dy + dot / 2, dot / 2 + 3, pal.accent);
            fill_circle(buf, w, h, dx + dot / 2, dy + dot / 2, dot / 2 + 1, pal.panel);
        } else if gui.hovered == Some(act) {
            fill_circle(buf, w, h, dx + dot / 2, dy + dot / 2, dot / 2 + 2, pal.hairline);
        }
        draw_avatar(buf, w, h, g, dx + dot / 2, dy + dot / 2, dot / 2, p, b"", 11);
        // The target is bigger than the dot: half the gap each side, and above and below.
        gui.push_hit(dx - gap / 2, dy - gap, dot + gap, dot + 2 * gap, act);
        dx += dot + gap;
    }
    dx += gap * 2;
    for lips in [false, true] {
        let act = UiAction::SetAvatarLips(lips);
        let p = Picture { colour: picture.colour, lips };
        if picture.lips == lips {
            fill_circle(buf, w, h, dx + dot / 2, dy + dot / 2, dot / 2 + 3, pal.accent);
            fill_circle(buf, w, h, dx + dot / 2, dy + dot / 2, dot / 2 + 1, pal.panel);
        }
        draw_avatar(buf, w, h, g, dx + dot / 2, dy + dot / 2, dot / 2, p, if shown_len > 0 { &shown[..shown_len] } else { b"A" }, 11);
        gui.push_hit(dx - gap / 2, dy - gap, dot + gap, dot + 2 * gap, act);
        dx += dot + gap;
    }
    let hint: &[u8] = b"Pick a colour, and your initial or the lips. Photos come with Leeloo Passport sync.";
    let hw = g.measure(0, 11, hint).min(cw - 40);
    draw_sans_sm(buf, w, h, g, acx - hw / 2, y + 212, cw - 40, hint, pal.text_dim);
    y += card_h + 12;

    // Name.
    let missing = !gui.account.exists;
    draw_noir_card(buf, w, h, x, y, cw, 86, 10, pal);
    if missing && !gui.account.editing {
        // Setup and Settings never fill this in: show where it goes.
        fill_rounded_rect(buf, w, h, x + 10, y + 34, cw - 20, 40, 9, pal.accent);
    }
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Name", pal.text);
    let field_w = cw - 28 - 96;
    draw_account_name_field(buf, w, h, g, gui, pal, x + 14, y + 38, field_w, 32, &shown[..shown_len]);
    let save_act = UiAction::SaveAccountName;
    let can_save = gui.account.editing && gui.account.edit_len > 0;
    let style = if can_save { ButtonStyle::Primary } else { ButtonStyle::Disabled };
    draw_candy_button(buf, w, h, x + cw - 98, y + 41, 84, 26, 7, style, if can_save { gui.btn_state(save_act) } else { ButtonState::Rest }, pal);
    draw_sans_bold(buf, w, h, g, x + cw - 82, y + 47, 70, 11, b"Save", button_text_color(style, pal));
    if can_save { gui.push_hit(x + cw - 98, y + 41, 84, 26, save_act); }
    y += 98;

    // Password.
    draw_noir_card(buf, w, h, x, y, cw, 64, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 12, cw - 200, 13, b"Password", pal.text);
    let pw_note: &[u8] = if gui.account.password_set { b"Set. Used at the lock screen and to open your encrypted home." } else { b"Not set: anyone at this computer can unlock it." };
    draw_sans_sm(buf, w, h, g, x + 14, y + 34, cw - 200, pw_note, if gui.account.password_set { pal.text_dim } else { pal.accent });
    let pw_act = UiAction::StartPassword;
    let pw_label: &[u8] = if gui.account.password_set { b"Change Password..." } else { b"Set Password..." };
    draw_candy_button(buf, w, h, x + cw - 166, y + 19, 152, 26, 7, ButtonStyle::Primary, gui.btn_state(pw_act), pal);
    draw_sans_bold(buf, w, h, g, x + cw - 154, y + 25, 132, 11, pw_label, pal.text_on_accent);
    gui.push_hit(x + cw - 166, y + 19, 152, 26, pw_act);
    y += 76;

    y += render_backup(buf, w, h, g, gui, pal, x, y, cw);
    y += render_keychain(buf, w, h, g, gui, pal, x, y, cw);

    // Sign-in options and the Passport: what exists today, and what is on its way.
    let rows: [(&[u8], &[u8], bool); 4] = [
        (b"Sign in with your phone", b"Your iPhone or Android phone's passkey signs you in, by QR code (Wink).", gui.account.phone),
        (b"2-step verification", b"A 6-digit code from an authenticator app after your password.", gui.account.two_step),
        (b"Recovery", b"Your recovery phrase opens your backup; phone and other devices come next.", gui.account.backup.is_some_and(|b| b.key && b.confirmed)),
        (b"Leeloo Passport", b"passport.xirtus.com: one account for this computer, your phone and the web.", false),
    ];
    let opts_h = 40 + rows.len() as i32 * 52;
    draw_noir_card(buf, w, h, x, y, cw, opts_h, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Sign-in Options & Leeloo Passport", pal.text);
    for (i, (title, note, on)) in rows.iter().enumerate() {
        let ry = y + 36 + i as i32 * 52;
        if i > 0 { fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline); }
        draw_sans(buf, w, h, g, x + 14, ry + 9, cw - 150, title, pal.text);
        draw_sans_sm(buf, w, h, g, x + 14, ry + 29, cw - 150, note, pal.text_dim);
        // The phone row: added from here, with the Wink sheet.
        if i == 0 && !*on && gui.account.exists {
            let act = UiAction::WinkAddPhone;
            draw_candy_button(buf, w, h, x + cw - 132, ry + 12, 118, 26, 7, ButtonStyle::Primary, gui.btn_state(act), pal);
            let lbl: &[u8] = b"Add Phone...";
            let lw = g.measure(1, 11, lbl);
            draw_sans_bold(buf, w, h, g, x + cw - 73 - lw / 2, ry + 19, 110, 11, lbl, pal.text_on_accent);
            gui.push_hit(x + cw - 132, ry + 12, 118, 26, act);
            continue;
        }
        let (lbl, col): (&[u8], u32) = if *on { (b"On", pal.mint) } else { (b"Coming soon", pal.control) };
        draw_candy_badge(buf, w, h, x + cw - 112, ry + 14, 98, 22, col, pal);
        let lw = g.measure(1, 11, lbl);
        draw_sans_bold(buf, w, h, g, x + cw - 63 - lw / 2, ry + 18, 90, 11, lbl, if *on { 0x000B_0D12 } else { pal.text_dim });
    }
    y += opts_h + 12;
    y - start_y
}

/// "2026-11-29 14:05 UTC" for seconds since 1970.
pub(crate) fn civil_text(secs: u64, out: &mut [u8; 24]) -> usize {
    let days = (secs / 86_400) as i64;
    let (hh, mm) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    // Howard Hinnant's days-to-civil.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    fn put(out: &mut [u8; 24], n: &mut usize, v: u64, digits: usize, after: u8) {
        for k in 0..digits { out[*n + k] = b'0' + (v / 10u64.pow((digits - 1 - k) as u32) % 10) as u8; }
        *n += digits;
        if after != 0 { out[*n] = after; *n += 1; }
    }
    let mut n = 0;
    put(out, &mut n, y as u64, 4, b'-');
    put(out, &mut n, m as u64, 2, b'-');
    put(out, &mut n, d as u64, 2, b' ');
    put(out, &mut n, hh, 2, b':');
    put(out, &mut n, mm, 2, 0);
    for b in b" UTC" { out[n] = *b; n += 1; }
    n
}

/// Backup & Restore through Leeloo Passport: the phrase, Back Up Now, and Restore.
#[allow(clippy::too_many_arguments)]
fn render_backup(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette, x: i32, y: i32, cw: i32) -> i32 {
    let state = gui.account.backup;
    let has_key = state.is_some_and(|s| s.key);
    let confirmed = state.is_some_and(|s| s.confirmed);
    let phrase = gui.account.phrase;
    // Header 36, back up 62, phrase line 40, the words 6 rows + 40, restore 96, note 22.
    let phrase_h = if phrase.is_some() { 6 * 26 + 8 + 40 } else { 0 };
    let card_h = 36 + 62 + 40 + phrase_h + 96 + if gui.account.backup_note.is_empty() { 0 } else { 22 };
    draw_noir_card(buf, w, h, x, y, cw, card_h, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Backup & Restore \xE2\x80\xA2 Leeloo Passport", pal.text);
    let mut ry = y + 36;

    // Back up: what it holds, when it last ran.
    draw_sans(buf, w, h, g, x + 14, ry + 4, cw - 200, b"Wi-Fi, tether, settings and your account", pal.text);
    let mut when = [0u8; 48];
    let (note, bad): (&[u8], bool) = match state {
        None => (b"Leeloo Passport backup is not available right now.", true),
        Some(s) if !s.key => (b"Not backed up yet. Sealed on this computer; only your phrase opens it.", true),
        Some(s) if s.sealed == 0 => (b"Not backed up yet.", true),
        Some(s) => {
            let pre = b"Last backed up ";
            when[..pre.len()].copy_from_slice(pre);
            let mut t = [0u8; 24];
            let n = civil_text(s.sealed, &mut t);
            when[pre.len()..pre.len() + n].copy_from_slice(&t[..n]);
            (&when[..pre.len() + n], false)
        }
    };
    draw_sans_sm(buf, w, h, g, x + 14, ry + 26, cw - 200, note, if bad { pal.accent } else { pal.text_dim });
    let act = if has_key { UiAction::BackupNow } else { UiAction::BackupStart };
    let label: &[u8] = if has_key { b"Back Up Now" } else { b"Set Up Backup..." };
    if state.is_some() {
        draw_candy_button(buf, w, h, x + cw - 166, ry + 9, 152, 26, 7, ButtonStyle::Primary, gui.btn_state(act), pal);
        draw_sans_bold(buf, w, h, g, x + cw - 154, ry + 15, 132, 11, label, pal.text_on_accent);
        gui.push_hit(x + cw - 166, ry + 9, 152, 26, act);
    }
    ry += 52;
    fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline);
    ry += 10;

    // The recovery phrase: highlighted until the owner says it is written down.
    if has_key {
        let (msg, col): (&[u8], u32) = if confirmed {
            (b"Recovery phrase written down. Keep it somewhere safe and offline.", pal.text_dim)
        } else {
            (b"Write down your 24-word recovery phrase: it is the only way to open your backup.", pal.accent)
        };
        draw_sans_sm(buf, w, h, g, x + 14, ry + 6, cw - 200, msg, col);
        let pact = if phrase.is_some() { UiAction::BackupHidePhrase } else { UiAction::BackupShowPhrase };
        let plabel: &[u8] = if phrase.is_some() { b"Hide Phrase" } else { b"Show Phrase..." };
        let pstyle = if confirmed { ButtonStyle::Normal } else { ButtonStyle::Primary };
        draw_candy_button(buf, w, h, x + cw - 166, ry, 152, 26, 7, pstyle, gui.btn_state(pact), pal);
        draw_sans_bold(buf, w, h, g, x + cw - 154, ry + 6, 132, 11, plabel, button_text_color(pstyle, pal));
        gui.push_hit(x + cw - 166, ry, 152, 26, pact);
    } else {
        draw_sans_sm(buf, w, h, g, x + 14, ry + 6, cw - 28, b"Set up backup to get your 24-word recovery phrase.", pal.text_dim);
    }
    ry += 40;
    if let Some(words) = phrase {
        let col_w = (cw - 28) / 4;
        for (i, wi) in words.iter().enumerate() {
            let (c, r) = (i / 6, i % 6);
            let wx = x + 14 + c as i32 * col_w;
            let wy = ry + r as i32 * 26;
            fill_rounded_rect(buf, w, h, wx, wy, col_w - 8, 22, 6, pal.well);
            let mut num = [0u8; 3];
            let nl = if i + 1 >= 10 { num[0] = b'0' + ((i + 1) / 10) as u8; num[1] = b'0' + ((i + 1) % 10) as u8; 2 } else { num[0] = b'0' + (i + 1) as u8; 1 };
            draw_sans_sm(buf, w, h, g, wx + 8, wy + 4, 22, &num[..nl], pal.text_dim);
            draw_sans(buf, w, h, g, wx + 32, wy + 3, col_w - 44, leeloo_trousseau::word(*wi).as_bytes(), pal.text);
        }
        ry += 6 * 26 + 8;
        draw_sans_sm(buf, w, h, g, x + 14, ry + 8, cw - 200, b"Never type it into a website or send it to anyone.", pal.text_dim);
        if !confirmed {
            let cact = UiAction::BackupConfirm;
            draw_candy_button(buf, w, h, x + cw - 166, ry + 2, 152, 26, 7, ButtonStyle::Primary, gui.btn_state(cact), pal);
            draw_sans_bold(buf, w, h, g, x + cw - 154, ry + 8, 132, 11, b"I Wrote It Down", pal.text_on_accent);
            gui.push_hit(x + cw - 166, ry + 2, 152, 26, cact);
        }
        ry += 40;
    }
    fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline);
    ry += 10;

    // Restore: the phrase, typed word by word.
    draw_sans(buf, w, h, g, x + 14, ry + 2, cw - 28, b"Restore from a backup", pal.text);
    let (_, known, total) = restore_words(gui.account.restore_bytes());
    let mut cnt = [0u8; 40];
    let cn = {
        let mut n = 0;
        if known >= 10 { cnt[n] = b'0' + (known / 10) as u8; n += 1; }
        cnt[n] = b'0' + (known % 10) as u8; n += 1;
        for b in b" of 24 words" { cnt[n] = *b; n += 1; }
        if total > known { for b in b" (check the others)" { if n < cnt.len() { cnt[n] = *b; n += 1; } } }
        n
    };
    let fy = ry + 26;
    let fw = cw - 28 - 112;
    let ract = UiAction::RestoreFocus;
    let focused = gui.account.restore_editing;
    let rim = if focused { pal.accent } else if gui.hovered == Some(ract) { pal.rim_accent } else { pal.hairline };
    fill_rounded_rect(buf, w, h, x + 14, fy, fw, 32, 7, rim);
    fill_rounded_rect(buf, w, h, x + 15, fy + 1, fw - 2, 30, 6, pal.control);
    let text = gui.account.restore_bytes();
    if text.is_empty() && !focused {
        draw_sans(buf, w, h, g, x + 24, fy + 8, fw - 20, b"Type your 24-word recovery phrase", pal.text_dim);
    } else {
        // The end of what was typed stays in view.
        let mut start = 0;
        while start < text.len() && g.measure(0, 13, &text[start..]) > fw - 30 { start += 1; }
        draw_sans(buf, w, h, g, x + 24, fy + 8, fw - 20, &text[start..], pal.text);
        if focused { fill_solid(buf, w, h, x + 25 + g.measure(0, 13, &text[start..]).min(fw - 26), fy + 9, 1, 15, pal.accent); }
    }
    gui.push_hit(x + 14, fy, fw, 32, ract);
    let ready = known == 24 && total == 24;
    let run = UiAction::RestoreRun;
    let style = if ready { ButtonStyle::Primary } else { ButtonStyle::Disabled };
    draw_candy_button(buf, w, h, x + cw - 112, fy + 3, 98, 26, 7, style, if ready { gui.btn_state(run) } else { ButtonState::Rest }, pal);
    draw_sans_bold(buf, w, h, g, x + cw - 92, fy + 9, 80, 11, b"Restore", button_text_color(style, pal));
    if ready { gui.push_hit(x + cw - 112, fy + 3, 98, 26, run); }
    draw_sans_sm(buf, w, h, g, x + 14, fy + 40, cw - 28, if total == 0 { b"Replaces Wi-Fi, tether, settings and the account here with the backup's." } else { &cnt[..cn] }, if total > known { pal.accent } else { pal.text_dim });
    if !gui.account.backup_note.is_empty() {
        draw_sans_sm(buf, w, h, g, x + 14, fy + 62, cw - 28, gui.account.backup_note, if gui.account.backup_note_bad { pal.accent } else { pal.mint });
    }
    card_h + 12
}

/// One field of the Keychain form; the key itself shows as dots.
#[allow(clippy::too_many_arguments)]
fn draw_key_input(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette, x: i32, y: i32, iw: i32, field: KeyField, placeholder: &[u8]) {
    let act = UiAction::KeychainFocus(field);
    let focused = gui.keychain.focus == Some(field);
    let rim = if focused { pal.accent } else if gui.hovered == Some(act) { pal.rim_accent } else { pal.hairline };
    fill_rounded_rect(buf, w, h, x, y, iw, 26, 6, rim);
    fill_rounded_rect(buf, w, h, x + 1, y + 1, iw - 2, 24, 5, pal.control);
    let k = &gui.keychain;
    let value = match field { KeyField::Name => k.name.bytes(), KeyField::Sites => k.sites.bytes(), KeyField::Apps => k.apps.bytes(), KeyField::Value => k.value.bytes() };
    let inner = iw - 20;
    if value.is_empty() && !focused {
        draw_sans(buf, w, h, g, x + 10, y + 5, inner, placeholder, pal.text_dim);
    } else if field == KeyField::Value {
        let dots = value.len().min((inner / 10).max(1) as usize);
        for i in 0..dots { fill_rounded_rect(buf, w, h, x + 10 + i as i32 * 10, y + 11, 5, 5, 2, pal.text); }
        if focused { fill_solid(buf, w, h, x + 12 + dots as i32 * 10, y + 6, 1, 15, pal.accent); }
    } else {
        // The end of what was typed stays in view.
        let mut start = 0;
        while start < value.len() && g.measure(0, 13, &value[start..]) > inner - 4 { start += 1; }
        draw_sans(buf, w, h, g, x + 10, y + 5, inner, &value[start..], pal.text);
        if focused { fill_solid(buf, w, h, x + 11 + g.measure(0, 13, &value[start..]).min(inner), y + 6, 1, 15, pal.accent); }
    }
    gui.push_hit(x, y, iw, 26, act);
}

/// Keychain • Leeloo Multipass: the keys apps use without seeing them, adding and
/// pruning them, and their latest uses.
#[allow(clippy::too_many_arguments)]
fn render_keychain(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette, x: i32, y: i32, cw: i32) -> i32 {
    let rows_h = if gui.keychain.count == 0 { 30 } else { gui.keychain.count as i32 * 46 + if gui.keychain.more > 0 { 20 } else { 0 } };
    let uses_h = if gui.keychain.uses_n > 0 { 24 + gui.keychain.uses_n as i32 * 18 } else { 0 };
    let note_h = if gui.keychain.note.is_empty() { 0 } else { 22 };
    let card_h = 36 + 24 + rows_h + 10 + 26 + 4 * 34 + 40 + note_h + uses_h + 6;
    draw_noir_card(buf, w, h, x, y, cw, card_h, 10, pal);
    draw_sans_bold(buf, w, h, g, x + 14, y + 10, cw - 28, 13, b"Keychain \xE2\x80\xA2 Leeloo Multipass", pal.text);
    let mut ry = y + 36;
    let intro: &[u8] = if gui.keychain.available { b"Keys and passwords your apps use without ever seeing them." } else { b"The keychain is not available right now." };
    draw_sans_sm(buf, w, h, g, x + 14, ry, cw - 28, intro, if gui.keychain.available { pal.text_dim } else { pal.accent });
    ry += 24;

    if gui.keychain.count == 0 {
        draw_sans(buf, w, h, g, x + 14, ry + 4, cw - 28, b"No keys yet.", pal.text_dim);
        ry += 30;
    }
    for i in 0..gui.keychain.count {
        let r = gui.keychain.rows[i];
        fill_rounded_rect(buf, w, h, x + 14, ry, cw - 28, 40, 7, pal.well);
        draw_sans(buf, w, h, g, x + 24, ry + 4, cw - 160, r.name.bytes(), pal.text);
        let mut line = Text::<200>::new();
        let label = KEY_KINDS.iter().find(|k| k.0.as_bytes() == r.kind.bytes()).map_or(r.kind.bytes(), |k| k.1);
        for b in label { line.push(*b); }
        for b in b" \xE2\x80\xA2 " { line.push(*b); }
        for b in r.sites.bytes() { line.push(*b); }
        for b in b" \xE2\x80\xA2 for " { line.push(*b); }
        for b in if r.apps.n == 0 { &b"no apps yet"[..] } else { r.apps.bytes() } { line.push(*b); }
        draw_sans_sm(buf, w, h, g, x + 24, ry + 22, cw - 160, line.bytes(), pal.text_dim);
        let act = UiAction::KeychainPrune(i);
        draw_candy_button(buf, w, h, x + cw - 110, ry + 7, 86, 26, 7, ButtonStyle::Normal, gui.btn_state(act), pal);
        draw_sans_bold(buf, w, h, g, x + cw - 94, ry + 13, 70, 11, b"Prune", button_text_color(ButtonStyle::Normal, pal));
        gui.push_hit(x + cw - 110, ry + 7, 86, 26, act);
        ry += 46;
    }
    if gui.keychain.more > 0 {
        draw_sans_sm(buf, w, h, g, x + 14, ry, cw - 28, b"More keys are kept than fit here.", pal.text_dim);
        ry += 20;
    }
    fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline);
    ry += 10;

    // Add a key: every field the entry needs, the key itself masked.
    draw_sans(buf, w, h, g, x + 14, ry + 2, cw - 28, b"Add a key", pal.text);
    ry += 26;
    let label_w = 64;
    let fx = x + 14 + label_w;
    let fw = cw - 28 - label_w;
    let kind_w = 110;
    draw_sans_sm(buf, w, h, g, x + 14, ry + 6, label_w, b"Name", pal.text_dim);
    draw_key_input(buf, w, h, g, gui, pal, fx, ry, fw - kind_w - 8, KeyField::Name, b"nexusmods.com");
    let kact = UiAction::KeychainKind;
    draw_candy_button(buf, w, h, fx + fw - kind_w, ry, kind_w, 26, 7, ButtonStyle::Normal, gui.btn_state(kact), pal);
    draw_sans_bold(buf, w, h, g, fx + fw - kind_w + 12, ry + 6, kind_w - 24, 11, KEY_KINDS[gui.keychain.kind % KEY_KINDS.len()].1, button_text_color(ButtonStyle::Normal, pal));
    gui.push_hit(fx + fw - kind_w, ry, kind_w, 26, kact);
    ry += 34;
    draw_sans_sm(buf, w, h, g, x + 14, ry + 6, label_w, b"Sites", pal.text_dim);
    draw_key_input(buf, w, h, g, gui, pal, fx, ry, fw, KeyField::Sites, b"api.nexusmods.com, *.example.com");
    ry += 34;
    draw_sans_sm(buf, w, h, g, x + 14, ry + 6, label_w, b"Apps", pal.text_dim);
    draw_key_input(buf, w, h, g, gui, pal, fx, ry, fw, KeyField::Apps, b"sexport, vegavis");
    ry += 34;
    draw_sans_sm(buf, w, h, g, x + 14, ry + 6, label_w, b"Key", pal.text_dim);
    draw_key_input(buf, w, h, g, gui, pal, fx, ry, fw, KeyField::Value, b"Paste or type the key");
    ry += 34;
    let ready = gui.keychain.available && gui.keychain.ready();
    let add = UiAction::KeychainAdd;
    let style = if ready { ButtonStyle::Primary } else { ButtonStyle::Disabled };
    draw_sans_sm(buf, w, h, g, x + 14, ry + 10, cw - 200, b"Only the sites listed ever receive it.", pal.text_dim);
    draw_candy_button(buf, w, h, x + cw - 166, ry + 4, 152, 26, 7, style, if ready { gui.btn_state(add) } else { ButtonState::Rest }, pal);
    draw_sans_bold(buf, w, h, g, x + cw - 154, ry + 10, 132, 11, b"Add to Keychain", button_text_color(style, pal));
    if ready { gui.push_hit(x + cw - 166, ry + 4, 152, 26, add); }
    ry += 40;
    if !gui.keychain.note.is_empty() {
        draw_sans_sm(buf, w, h, g, x + 14, ry, cw - 28, gui.keychain.note, if gui.keychain.note_bad { pal.accent } else { pal.mint });
        ry += 22;
    }
    if gui.keychain.uses_n > 0 {
        draw_sans(buf, w, h, g, x + 14, ry + 2, cw - 28, b"Recent uses", pal.text);
        ry += 24;
        for i in 0..gui.keychain.uses_n {
            let u = gui.keychain.uses[i];
            draw_sans_sm(buf, w, h, g, x + 14, ry, cw - 28, u.bytes(), pal.text_dim);
            ry += 18;
        }
    }
    card_h + 12
}

/// The account name field: a click starts typing; Enter saves, Esc puts the saved name back.
#[allow(clippy::too_many_arguments)]
fn draw_account_name_field(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette, x: i32, y: i32, iw: i32, ih: i32, value: &[u8]) {
    let act = UiAction::FocusAccountName;
    let focused = gui.account.editing;
    let rim = if focused { pal.accent } else if gui.hovered == Some(act) { pal.rim_accent } else { pal.hairline };
    fill_rounded_rect(buf, w, h, x, y, iw, ih, 7, rim);
    fill_rounded_rect(buf, w, h, x + 1, y + 1, iw - 2, ih - 2, 6, pal.control);
    let ty = y + (ih - CELL_H as i32) / 2;
    if value.is_empty() && !focused {
        draw_sans(buf, w, h, g, x + 10, ty, iw - 20, b"Your name", pal.text_dim);
    } else {
        draw_sans(buf, w, h, g, x + 10, ty, iw - 20, value, pal.text);
        if focused {
            let cx = x + 11 + g.measure(0, 13, value).min(iw - 24);
            fill_solid(buf, w, h, cx, ty + 1, 1, 15, pal.accent);
        }
    }
    gui.push_hit(x, y, iw, ih, act);
}

/// A filled anti-aliased circle.
fn fill_circle(buf: &mut [u32], w: usize, h: usize, cx: i32, cy: i32, r: i32, color: u32) {
    shade_circle(buf, w, h, cx, cy, r, color, color);
}

/// A disc shaded from `top` to `bottom`, its edge anti-aliased (4x4 samples a pixel).
fn shade_circle(buf: &mut [u32], w: usize, h: usize, cx: i32, cy: i32, r: i32, top: u32, bottom: u32) {
    if r <= 0 { return; }
    let r16 = (r * 16) as i64;
    for py in (cy - r - 1).max(0)..(cy + r + 1).min(h as i32) {
        let t = (((py - (cy - r)).clamp(0, 2 * r)) * 255 / (2 * r).max(1)) as u32;
        let color = blend_rgb(top, bottom, t);
        for px in (cx - r - 1).max(0)..(cx + r + 1).min(w as i32) {
            let mut n = 0u32;
            for sy in 0..4 { for sx in 0..4 {
                let (dx, dy) = ((px * 16 + sx * 4 + 2 - cx * 16) as i64, (py * 16 + sy * 4 + 2 - cy * 16) as i64);
                if dx * dx + dy * dy <= r16 * r16 { n += 1; }
            } }
            if n == 0 { continue; }
            let at = py as usize * w + px as usize;
            buf[at] = blend_rgb(buf[at], color, n * 255 / 16);
        }
    }
}

/// `a` toward `b` by `t` of 255.
fn blend_rgb(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| ((((a >> s) & 0xFF) * (255 - t) + ((b >> s) & 0xFF) * t) / 255) << s;
    ch(16) | ch(8) | ch(0)
}

/// The account picture (`sex_config::account::Picture`) as the lock card draws it: a
/// shaded disc with the name's first letter or the lips; a silhouette with no name.
#[allow(clippy::too_many_arguments)]
fn draw_avatar(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, cx: i32, cy: i32, r: i32, picture: Picture, name: &[u8], px: i32) {
    let (top, bottom) = picture.shades();
    shade_circle(buf, w, h, cx, cy, r, top, bottom);
    if r < 12 && name.is_empty() { return; }
    if picture.lips && !name.is_empty() {
        draw_white_lips(buf, w, h, cx, cy, (r * 13 / 10) as u32);
    } else if let Some(first) = core::str::from_utf8(name).ok().and_then(|s| s.chars().next()) {
        let mut b = [0u8; 4];
        let letter = first.to_uppercase().next().unwrap_or(first).encode_utf8(&mut b).as_bytes();
        let lw = g.measure(1, px, letter);
        g.draw_text(buf, w, h, cx - lw / 2 - 1, cy - px * 7 / 10, lw + 8, px, 1, letter, 0x00FF_FFFF);
    } else {
        // Head and shoulders.
        fill_circle(buf, w, h, cx, cy - r / 4, r * 2 / 7, 0x00DD_E2EC);
        let sr = r * 4 / 7;
        let scy = cy + r * 3 / 5;
        for py in (scy - sr).max(0)..(cy + r).min(h as i32) {
            for px2 in (cx - sr).max(0)..(cx + sr).min(w as i32) {
                let (dx, dy) = (px2 - cx, py - scy);
                let (ex, ey) = (px2 - cx, py - cy);
                if dx * dx + dy * dy <= sr * sr && ex * ex + ey * ey <= (r - 1) * (r - 1) {
                    let at = py as usize * w + px2 as usize;
                    buf[at] = 0x00DD_E2EC;
                }
            }
        }
    }
}

/// The brand lips in white, `width` wide, centred on (cx, cy).
fn draw_white_lips(buf: &mut [u32], w: usize, h: usize, cx: i32, cy: i32, width: u32) {
    let width = width.clamp(8, 256);
    let mh = sex_pdx::brand::height_for(width) as i32;
    let (x0, y0) = (cx - width as i32 / 2, cy - mh / 2);
    let mut row = [0u8; 256];
    for y in 0..mh {
        sex_pdx::brand::coverage_row(width, y as u32, &mut row);
        let py = y0 + y;
        if py < 0 || py as usize >= h { continue; }
        for x in 0..width as i32 {
            let px = x0 + x;
            let c = row[x as usize];
            if c == 0 || px < 0 || px as usize >= w { continue; }
            let at = py as usize * w + px as usize;
            buf[at] = blend_rgb(buf[at], 0x00FF_FFFF, c as u32);
        }
    }
}


#[allow(clippy::too_many_arguments)]
fn render_about(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    _m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    _top: i32,
    _bot: i32,
) -> i32 {
    let start_y = y;

    // Centered macOS "About This Mac"-style Hero Card with SexOS Lips Emblem.
    let hero_h = 158;
    draw_noir_card(buf, w, h, x, y, cw, hero_h, 12, pal);
    let mid_x = x + cw / 2;
    fill_rounded_rect(buf, w, h, mid_x - 62, y + 14, 124, 72, 18, 0x0024_2022);
    draw_sexos_lips(buf, w, h, mid_x, y + 50, 96, false);

    let title = b"SexOS";
    let tw = g.measure(1, 20, title);
    draw_sans_bold(buf, w, h, g, mid_x - tw / 2, y + 92, cw - 32, 20, title, pal.text);

    let sub = b"Single-Address-Space Microkernel";
    let sw = g.measure(0, 12, sub);
    draw_sans_sm(buf, w, h, g, mid_x - sw / 2, y + 116, cw - 32, sub, pal.text_dim);

    let slot_b = gui.about.slot_badge();
    let badge_w = g.measure(1, 11, slot_b) + 24;
    draw_candy_badge(buf, w, h, mid_x - badge_w / 2, y + 132, badge_w, 18, pal.accent, pal);
    draw_sans_bold(buf, w, h, g, mid_x - badge_w / 2 + 12, y + 134, badge_w, 11, slot_b, pal.text_on_accent);
    y += hero_h + 12;

    // System Hardware & Health Specification Card.
    let a = &gui.about;
    let spec_h = 224;
    draw_noir_card(buf, w, h, x, y, cw, spec_h, 10, pal);
    let mut row_y = y + 4;
    let draw_spec = |buf: &mut [u32], g: &mut Glyphs, ry: i32, k: &[u8], v: &[u8], div: bool| {
        if div {
            fill_solid(buf, w, h, x + 14, ry, cw - 28, 1, pal.hairline);
        }
        draw_sans_bold(buf, w, h, g, x + 16, ry + 10, 150, 12, k, pal.text_dim);
        draw_sans(buf, w, h, g, x + 172, ry + 10, cw - 188, v, pal.text);
    };

    // 1. Processor
    let mut cpu_buf = [0u8; 48];
    let cpu_len = if let Some(c) = a.kernel.cores {
        let mut n = format_u64_ascii(c, &mut cpu_buf);
        let suf = b" Cores (x86_64 SASOS)";
        let t = suf.len().min(cpu_buf.len() - n);
        cpu_buf[n..n + t].copy_from_slice(&suf[..t]);
        n += t;
        n
    } else {
        let s = b"x86_64 Microkernel";
        cpu_buf[..s.len()].copy_from_slice(s);
        s.len()
    };
    draw_spec(buf, g, row_y, b"Processor", &cpu_buf[..cpu_len], false);
    row_y += 36;

    // 2. Memory
    let mut mem_buf = [0u8; 64];
    let mem_len = if let Some(lim) = a.kernel.program_limit {
        let mut n = format_u64_ascii(lim / 256, &mut mem_buf);
        push_bytes(&mut mem_buf, &mut n, b" MiB pool");
        if let Some(lent) = a.kernel.program_lent {
            push_bytes(&mut mem_buf, &mut n, b" (");
            n += format_u64_ascii(lent / 256, &mut mem_buf[n..]);
            push_bytes(&mut mem_buf, &mut n, b" MiB in use");
            if let Some(free) = a.kernel.free_frames {
                push_bytes(&mut mem_buf, &mut n, b", ");
                n += format_u64_ascii(free / 256, &mut mem_buf[n..]);
                push_bytes(&mut mem_buf, &mut n, b" MiB free)");
            } else {
                push_bytes(&mut mem_buf, &mut n, b")");
            }
        }
        n
    } else {
        let s = b"Shared protection pool";
        mem_buf[..s.len()].copy_from_slice(s);
        s.len()
    };
    draw_spec(buf, g, row_y, b"Memory", &mem_buf[..mem_len], true);
    row_y += 36;

    // 3. Protection Domains & Kernel Heap
    let mut dom_buf = [0u8; 64];
    let mut dn = format_u64_ascii(a.kernel.domains as u64, &mut dom_buf);
    push_bytes(&mut dom_buf, &mut dn, b" active domains");
    if let Some(kh) = a.kernel.kernel_heap {
        push_bytes(&mut dom_buf, &mut dn, b"  \xE2\x80\xA2  Heap ");
        dn += format_u64_ascii(kh / 1024, &mut dom_buf[dn..]);
        push_bytes(&mut dom_buf, &mut dn, b" KiB");
    }
    draw_spec(buf, g, row_y, b"Protection Domains", &dom_buf[..dn], true);
    row_y += 36;

    // 4. Filesystem Health
    let fs_slice = if a.fs_health_len > 0 {
        &a.fs_health[..a.fs_health_len]
    } else {
        b"Verified via Files"
    };
    draw_spec(buf, g, row_y, b"Filesystem Health", fs_slice, true);
    row_y += 36;

    // 5. Slot A/B Version & Image SHA-256
    let mut ver_buf = [0u8; 72];
    let mut vn = 0usize;
    push_bytes(&mut ver_buf, &mut vn, a.slot_badge());
    if a.version_len > 0 {
        push_bytes(&mut ver_buf, &mut vn, b" v");
        push_bytes(&mut ver_buf, &mut vn, &a.version[..a.version_len]);
    }
    if a.image_hash_len > 0 {
        push_bytes(&mut ver_buf, &mut vn, b"  \xE2\x80\xA2  ");
        let show_len = if a.image_hash[..a.image_hash_len].starts_with(b"hashing") {
            a.image_hash_len
        } else {
            a.image_hash_len.min(16)
        };
        push_bytes(&mut ver_buf, &mut vn, &a.image_hash[..show_len]);
    }
    draw_spec(buf, g, row_y, b"System Version", &ver_buf[..vn], true);
    row_y += 36;

    // 6. Uptime
    let mut up_buf = [0u8; 40];
    let mut un = format_u64_ascii(a.kernel.uptime_s / 3600, &mut up_buf);
    push_bytes(&mut up_buf, &mut un, b" h ");
    un += format_u64_ascii((a.kernel.uptime_s / 60) % 60, &mut up_buf[un..]);
    push_bytes(&mut up_buf, &mut un, b" min");
    draw_spec(buf, g, row_y, b"Uptime", &up_buf[..un], true);
    y += spec_h + 12;
    y - start_y
}

fn push_bytes(dst: &mut [u8], pos: &mut usize, src: &[u8]) {
    let take = src.len().min(dst.len().saturating_sub(*pos));
    dst[*pos..*pos + take].copy_from_slice(&src[..take]);
    *pos += take;
}

#[allow(clippy::too_many_arguments)]
fn render_search_results(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    top: i32,
    bot: i32,
) -> i32 {
    let start_y = y;
    let (rows, count) = m.rows();
    if count == 0 {
        draw_noir_card(buf, w, h, x, y, cw, 74, 10, pal);
        draw_sans_bold(buf, w, h, g, x + 16, y + 14, cw - 32, 14, b"No matching settings", pal.text);
        draw_sans_sm(buf, w, h, g, x + 16, y + 38, cw - 32, b"Try searching 'theme', 'volume', 'delay', 'zone', or press Esc to clear.", pal.text_dim);
        return 86;
    }
    for (idx, row) in rows[..count].iter().enumerate() {
        let rh = 42;
        if y + rh >= top && y <= bot {
            render_model_row_card(buf, w, h, g, gui, m, pal, x, y, cw, idx, *row);
        }
        y += rh + 6;
    }
    y - start_y
}

#[allow(clippy::too_many_arguments)]
fn render_system_page(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    mut y: i32,
    cw: i32,
    top: i32,
    bot: i32,
) -> i32 {
    let start_y = y;
    let (rows, count) = m.rows();
    for (idx, row) in rows[..count].iter().enumerate() {
        let rh = 42;
        if y + rh >= top && y <= bot {
            render_model_row_card(buf, w, h, g, gui, m, pal, x, y, cw, idx, *row);
        }
        y += rh + 6;
    }

    let info_slice: &[u8] = if m.info_len > 0 {
        &m.info[..m.info_len]
    } else if m.extra_len > 0 {
        &m.extra[..m.extra_len]
    } else {
        b""
    };
    if !info_slice.is_empty() {
        let line_count = info_slice.split(|&b| b == b'\n').filter(|l| !l.is_empty()).count() as i32;
        let card_h = (28 + line_count * 18).max(52);
        draw_noir_card(buf, w, h, x, y, cw, card_h, 10, pal);
        let mut ly = y + 10;
        for line in info_slice.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            if ly + 16 > y + card_h - 4 { break; }
            draw_sans_sm(buf, w, h, g, x + 14, ly, cw - 28, line, pal.text_dim);
            ly += 18;
        }
        y += card_h + 10;
    }
    y - start_y
}

#[allow(clippy::too_many_arguments)]
fn render_model_row_card(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    m: &Model,
    pal: &CandyPalette,
    x: i32,
    y: i32,
    cw: i32,
    idx: usize,
    row: model::Row,
) {
    let k: &Key = &KEYS[row.key];
    let selected = m.row == idx;
    draw_noir_card(buf, w, h, x, y, cw, 40, 8, pal);
    if selected {
        fill_rounded_rect(buf, w, h, x + 1, y + 1, cw - 2, 38, 7, pal.selection);
        fill_rounded_rect(buf, w, h, x + 2, y + 6, 3, 28, 2, pal.accent);
    }
    let label = match (k.kind, row.item) {
        (Kind::Set(names), Some(item)) => names.get(item as usize).copied().unwrap_or(k.label),
        _ => k.label,
    };
    draw_sans_sm(buf, w, h, g, x + 14, y + 5, 110, model::page_title(k.section()).as_bytes(), pal.accent);
    draw_sans(buf, w, h, g, x + 14, y + 19, (cw - 170).max(80), label.as_bytes(), pal.text);
    gui.push_hit(x, y, cw - 130, 40, UiAction::SelectRow(idx));

    let val = m.values.value(k.id);
    match (k.kind, row.item) {
        (Kind::Bool, _) => {
            let act = UiAction::StepRow(idx, true);
            draw_noir_toggle(buf, w, h, x + cw - 56, y + 9, 42, 22, val != 0, gui.btn_state(act), pal);
            gui.push_hit(x + cw - 62, y + 4, 54, 32, act);
        }
        (Kind::Set(_), Some(item)) => {
            let on = (val & (1 << item)) != 0;
            let act = UiAction::StepRow(idx, !on);
            draw_noir_toggle(buf, w, h, x + cw - 56, y + 9, 42, 22, on, gui.btn_state(act), pal);
            gui.push_hit(x + cw - 62, y + 4, 54, 32, act);
        }
        (Kind::Color, _) => {
            let act = UiAction::StepRow(idx, true);
            draw_candy_swatch(buf, w, h, x + cw - 40, y + 9, 22, (val as u32) & 0x00FF_FFFF, selected, false, pal);
            gui.push_hit(x + cw - 46, y + 4, 36, 32, act);
        }
        _ => {
            let dec = UiAction::StepRow(idx, false);
            let inc = UiAction::StepRow(idx, true);
            draw_candy_button(buf, w, h, x + cw - 126, y + 9, 24, 22, 6, ButtonStyle::Normal, gui.btn_state(dec), pal);
            draw_sans_bold(buf, w, h, g, x + cw - 118, y + 11, 14, 12, b"<", pal.text);
            gui.push_hit(x + cw - 126, y + 7, 24, 26, dec);

            let mut vbuf = [0u8; 16];
            let vlen = format_short_value(k.kind, val, row.item, &mut vbuf);
            let vw = g.measure(0, 12, &vbuf[..vlen]).min(60);
            draw_sans(buf, w, h, g, x + cw - 98 + (60 - vw) / 2, y + 11, 60, &vbuf[..vlen], pal.accent);

            draw_candy_button(buf, w, h, x + cw - 36, y + 9, 24, 22, 6, ButtonStyle::Normal, gui.btn_state(inc), pal);
            draw_sans_bold(buf, w, h, g, x + cw - 28, y + 11, 14, 12, b">", pal.text);
            gui.push_hit(x + cw - 36, y + 7, 24, 26, inc);
        }
    }
}

/// The Wink sheet: the Leeloo Multipass card (Passport navy, a double gold frame,
/// square-Kufic bands) around the live code on ivory, what the phone is doing, the
/// countdown to a fresh code, and Close / Done.
fn render_wink_sheet(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette) {
    use leeloo_wink::qr_art::{self, GOLD, INK, NAVY, PAPER};
    use crate::wink::Shown;
    let Some(sheet) = gui.wink.as_ref() else { return };
    let (wi, hi) = (w as i32, h as i32);
    // Dim what is behind.
    for p in buf.iter_mut().take(w * h) { *p = (*p >> 1) & 0x007F_7F7F; }
    let qr_px = ((hi - 290).min(wi - 120).min(330).max(160)) as usize;
    let (cw, ch) = (qr_px as i32 + 96, qr_px as i32 + 262);
    let (cx, cy) = ((wi - cw) / 2, (hi - ch) / 2);
    fill_rounded_rect(buf, w, h, cx, cy, cw, ch, 16, NAVY);
    // Double gold frame.
    for (inset, r) in [(8, 11), (12, 8)] {
        let c = if inset == 8 { GOLD } else { (GOLD >> 1) & 0x7F7F7F | 0x00_10_18_28 };
        fill_rounded_rect(buf, w, h, cx + inset, cy + inset, cw - 2 * inset, ch - 2 * inset, r, c);
        fill_rounded_rect(buf, w, h, cx + inset + 1, cy + inset + 1, cw - 2 * inset - 2, ch - 2 * inset - 2, r - 1, NAVY);
    }
    // Square-Kufic bands, top and (mirrored) bottom.
    let cell = 4;
    let cells = ((cw - 120) / cell) as usize;
    let bx = cx + (cw - cells as i32 * cell) / 2;
    for (x, y) in qr_art::kufic_band(cells) {
        fill_solid(buf, w, h, bx + x as i32 * cell, cy + 24 + y as i32 * cell, cell, cell, GOLD);
        fill_solid(buf, w, h, bx + x as i32 * cell, cy + ch - 24 - (y as i32 + 1) * cell, cell, cell, GOLD);
    }
    let centre = |g: &mut Glyphs, text: &[u8], size: i32| (cx + cw / 2 - g.measure(1, size, text) / 2);
    let title: &[u8] = b"L E E L O O   M U L T I P A S S";
    let tx = centre(g, title, 11);
    draw_sans_bold(buf, w, h, g, tx, cy + 46, cw - 40, 11, title, GOLD);
    let wink: &[u8] = b"W I N K";
    let wx = centre(g, wink, 10);
    draw_sans_sm(buf, w, h, g, wx, cy + 68, 80, wink, GOLD);
    let ww = g.measure(1, 10, wink);
    fill_solid(buf, w, h, wx - 70, cy + 75, 56, 1, GOLD);
    fill_solid(buf, w, h, wx + ww + 14, cy + 75, 56, 1, GOLD);
    // The code on ivory in a gold frame.
    let (qx, qy) = (cx + (cw - qr_px as i32) / 2, cy + 98);
    fill_rounded_rect(buf, w, h, qx - 8, qy - 8, qr_px as i32 + 16, qr_px as i32 + 16, 6, GOLD);
    fill_rounded_rect(buf, w, h, qx - 7, qy - 7, qr_px as i32 + 14, qr_px as i32 + 14, 5, 0x000D_1626);
    let done = matches!(sheet.shown, Shown::Added(_));
    qr_art::paint(&sheet.code, qr_px, false, |x, y, p| {
        let (px, py) = (qx + x as i32, qy + y as i32);
        if px < 0 || py < 0 || px >= wi || py >= hi { return }
        let k = p.ink as u32;
        let mix = |a: u32, b: u32, sh: u32| (((a >> sh & 255) * (255 - k) + (b >> sh & 255) * k) / 255) << sh;
        let mut c = mix(PAPER, INK, 16) | mix(PAPER, INK, 8) | mix(PAPER, INK, 0);
        // Once the phone is in, the code fades: it has done its job.
        if !matches!(sheet.shown, Shown::Code) { c = ((c >> 2) & 0x003F_3F3F) + 0x0060_5E58; }
        buf[py as usize * w + px as usize] = c;
    });
    if !matches!(sheet.shown, Shown::Code) {
        // A plain badge over the faded code says where things are.
        let (bw, bh) = (qr_px as i32 - 40, 44);
        let (bxx, byy) = (qx + 20, qy + qr_px as i32 / 2 - bh / 2);
        fill_rounded_rect(buf, w, h, bxx, byy, bw, bh, 10, NAVY);
        fill_rounded_rect(buf, w, h, bxx + 1, byy + 1, bw - 2, bh - 2, 9, 0x0017_2438);
        let msg: &[u8] = match sheet.shown {
            Shown::Connecting => b"Connecting to your phone...",
            Shown::Approve => b"Approve on your phone",
            Shown::Added(_) => b"Your phone is added",
            Shown::Failed(_) => b"That didn't work",
            Shown::Code => b"",
        };
        let mx = qx + qr_px as i32 / 2 - g.measure(1, 13, msg) / 2;
        draw_sans_bold(buf, w, h, g, mx, byy + 15, bw - 20, 13, msg, if done { 0x0098_E2B4 } else { 0x00F3_EAD2 });
    }
    let help: &[u8] = match sheet.shown {
        Shown::Code => b"Open your phone's camera and point it at the code.",
        Shown::Connecting => b"Keep your phone close: Bluetooth is how it proves it is here.",
        Shown::Approve => b"Use Face ID, your fingerprint or your phone's PIN.",
        Shown::Added(_) => b"Sign in with it on the lock screen.",
        Shown::Failed(_) => b"Close this and press Add Phone... to try again.",
    };
    let hx = centre(g, help, 12).max(cx + 20);
    draw_sans_sm(buf, w, h, g, hx, qy + qr_px as i32 + 18, cw - 40, help, 0x00CF_D6E2);
    if matches!(sheet.shown, Shown::Code) {
        let mut t = *b"A new code in 0:00";
        let left = sheet.left.min(599);
        t[14] = b'0' + (left / 60) as u8;
        t[16] = b'0' + (left % 60 / 10) as u8;
        t[17] = b'0' + (left % 10) as u8;
        let tx = centre(g, &t, 11);
        draw_sans_sm(buf, w, h, g, tx, qy + qr_px as i32 + 40, cw - 40, &t, GOLD);
    }
    // Why it failed, in the person's words (the log has the detail).
    if let Shown::Failed(why) = sheet.shown {
        let why = why.as_bytes();
        let wx = centre(g, why, 11);
        draw_sans_sm(buf, w, h, g, wx, qy + qr_px as i32 + 40, cw - 40, why, 0x00F0_A0A8);
    }
    // Close (Done once the phone is in), inside the card above the lower band, so it
    // never sits on the page's own buttons.
    let act = UiAction::WinkClose;
    let label: &[u8] = if done { b"Done" } else { b"Close" };
    let (bw, bh) = (96, 28);
    let (bx2, by2) = (cx + cw / 2 - bw / 2, qy + qr_px as i32 + 66);
    draw_candy_button(buf, w, h, bx2, by2, bw, bh, 8, if done { ButtonStyle::Primary } else { ButtonStyle::Normal }, gui.btn_state(act), pal);
    let lx = bx2 + bw / 2 - g.measure(1, 12, label) / 2;
    draw_sans_bold(buf, w, h, g, lx, by2 + 8, bw - 10, 12, label, if done { pal.text_on_accent } else { pal.text });
    gui.push_hit(bx2, by2, bw, bh, act);
}

fn render_password_modal(
    buf: &mut [u32],
    w: usize,
    h: usize,
    g: &mut Glyphs,
    gui: &mut GuiState,
    entry: &model::Entry,
    m: &Model,
    pal: &CandyPalette,
) {
    let mw = (w as i32 - 80).clamp(280, 420);
    let mh = 180;
    let mx = (w as i32 - mw) / 2;
    let my = (h as i32 - mh) / 2;
    fill_rounded_rect(buf, w, h, mx - 2, my - 2, mw + 4, mh + 4, 14, pal.accent);
    draw_noir_card(buf, w, h, mx, my, mw, mh, 12, pal);
    draw_sidebar_badge(buf, w, h, g, mx + 18, my + 16, pal.accent, Icon::Privacy);
    draw_sans_bold(buf, w, h, g, mx + 48, my + 18, mw - 66, 15, b"Change Lock Password", pal.text);
    let prompt: &[u8] = if entry.confirming { b"Confirm your new lock password:" } else { b"Enter a new lock password:" };
    draw_sans_sm(buf, w, h, g, mx + 18, my + 50, mw - 36, prompt, pal.text_dim);

    draw_noir_well(buf, w, h, mx + 18, my + 74, mw - 36, 32, 8, pal.accent, pal);
    let mut stars = [b'*'; 32];
    let slen = entry.len.min(stars.len());
    if slen > 0 {
        draw_mono(buf, w, h, g, mx + 28, my + 82, mw - 56, &stars[..slen], pal.text);
    } else {
        stars[0] = b'_';
        draw_mono(buf, w, h, g, mx + 28, my + 82, mw - 56, &stars[..1], pal.text_dim);
    }

    if m.status_len > 0 {
        draw_sans_sm(buf, w, h, g, mx + 18, my + 114, mw - 36, &m.status[..m.status_len], pal.accent);
    } else {
        draw_sans_sm(buf, w, h, g, mx + 18, my + 114, mw - 36, b"Press Enter to continue, or Esc to cancel.", pal.text_dim);
    }

    let cancel_act = UiAction::CancelPassword;
    draw_candy_button(buf, w, h, mx + mw - 98, my + mh - 38, 80, 26, 7, ButtonStyle::Normal, gui.btn_state(cancel_act), pal);
    draw_sans_sm(buf, w, h, g, mx + mw - 78, my + mh - 32, 60, b"Cancel", pal.text);
    gui.push_hit(mx + mw - 98, my + mh - 38, 80, 26, cancel_act);
}

/// The setup assistant (`setup::Setup`): a side rail of steps (check marks on
/// answered ones) beside the current step, whose missing input is drawn
/// highlighted. Buttons: Set Up Later on the left; Back and Continue on the right.
/// Language & Region: the setting rows, then how dates, times and numbers look in
/// the chosen formats, and what the language needs (script, direction, input).
#[allow(clippy::too_many_arguments)]
fn render_language(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, m: &Model, pal: &CandyPalette, x: i32, y: i32, cw: i32, top: i32, bottom: i32) -> i32 {
    let mut used = panes::render_groups(buf, w, h, g, gui, m, pal, x, y, cw, panes::LANGUAGE, top, bottom);
    let lang = sex_config::LANGUAGES.get(m.values.value(id::LANGUAGE).max(0) as usize).and_then(|t| sex_l10n::language(t));
    let formats = match m.values.value(id::FORMATS) {
        f if f > 0 => sex_config::FORMATS.get(f as usize).and_then(|t| sex_l10n::language(t)),
        _ => lang,
    };
    let (Some(lang), Some(fmt)) = (lang, formats) else { return used };
    let c = &fmt.conventions;
    // A fixed moment so the samples read the same every time: 5 Dec 2026, 14:05.
    let date = sex_l10n::format::date(c, 2026, 12, 5);
    let time = sex_l10n::format::time(c, 14, 5);
    let number = sex_l10n::format::number(c, 1_234_567.89, 2);
    let rows: [(alloc::borrow::Cow<'static, str>, alloc::string::String); 4] = [
        (crate::l10n::ui("Date"), date),
        (crate::l10n::ui("Time"), time),
        (crate::l10n::ui("Number"), number),
        (crate::l10n::ui("Week starts on"), alloc::string::String::from(weekday_name(c.first_weekday))),
    ];
    let card_y = y + used + 4;
    let title_h = 26;
    draw_sans_bold(buf, w, h, g, x + 4, card_y, cw, 13, crate::l10n::ui("Samples").as_bytes(), pal.text_dim);
    let ch = rows.len() as i32 * 40;
    draw_noir_card(buf, w, h, x, card_y + title_h, cw, ch, 12, pal);
    for (i, (k, v)) in rows.iter().enumerate() {
        let ry = card_y + title_h + i as i32 * 40;
        if i > 0 { fill_solid(buf, w, h, x + 16, ry, cw - 32, 1, pal.hairline); }
        draw_sans(buf, w, h, g, x + 16, ry + 12, cw / 2, k.as_bytes(), pal.text);
        let vw = g.measure(0, 13, v.as_bytes()).min(cw / 2 - 16);
        draw_sans(buf, w, h, g, x + cw - 16 - vw, ry + 12, cw / 2 - 16, v.as_bytes(), pal.text_dim);
    }
    used += 4 + title_h + ch + 18;
    // What the language needs from the system, so nothing missing is a surprise.
    let mut notes: [&str; 3] = [""; 3];
    let mut n = 0;
    if lang.direction == sex_l10n::Direction::Rtl { notes[n] = "Written right to left."; n += 1; }
    let input = match lang.input {
        sex_l10n::Input::Pinyin => "Types with Pinyin input (Super+Ctrl+Space).",
        sex_l10n::Input::Zhuyin => "Zhuyin input is coming; Pinyin works today.",
        sex_l10n::Input::Japanese => "Japanese input (romaji to kana and kanji) is coming.",
        sex_l10n::Input::Hangul => "Types Korean with the Korean (2-set) keyboard: syllables build as you type.",
        sex_l10n::Input::Vietnamese => "Types Vietnamese with the Vietnamese (Telex) keyboard: aa, ow, dd and the tone keys s f r x j.",
        _ => "",
    };
    if !input.is_empty() { notes[n] = input; n += 1; }
    if lang.review == sex_l10n::Review::MachineDraft { notes[n] = "This translation is a machine draft until a native speaker reviews it."; n += 1; }
    for note in &notes[..n] {
        draw_sans_sm(buf, w, h, g, x + 4, y + used, cw - 8, note.as_bytes(), pal.text_dim);
        used += 22;
    }
    used + 12
}

fn weekday_name(d: sex_l10n::Weekday) -> &'static str {
    match d { sex_l10n::Weekday::Monday => "Monday", sex_l10n::Weekday::Saturday => "Saturday", _ => "Sunday" }
}

/// Follows `locale.language` live: Han characters take the new language's shapes
/// from this frame on (and Tatami's catalogue words, as they are translated).
fn follow_language(value: i32) {
    static mut SHOWN: i32 = -1;
    // SAFETY: Tatami draws from one task.
    unsafe {
        if SHOWN == value { return; }
        SHOWN = value;
    }
    if let Some(tag) = sex_config::LANGUAGES.get(value.max(0) as usize) { sex_app::fonts::set_language(tag); }
    crate::l10n::set_ui(value.max(0) as usize);
}

/// A keyboard layout's name (`sex_keymap`), for lists.
fn keymap_title(name: &str) -> &'static str {
    sex_keymap::layouts::by_name(name).map_or("?", |i| sex_keymap::layouts::ALL[i].title)
}

pub fn render_setup_gui(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, s: &Setup, status: &[u8]) {
    if w < 200 || h < 200 || buf.len() < w * h {
        return;
    }
    gui.clear_hits();
    let pal = noir_palette(Mode::Dark, 0x00F4_3F5E);
    // The assistant speaks the language picked on its first step from the next frame.
    let lang = s.speaks();
    let tr = |id: &str| crate::l10n::t(lang, id);
    // Right-to-left languages read the assistant from the right: rail on the right,
    // text right-aligned, Continue on the left (see `Glyphs::end_mirror`).
    let rtl = sex_l10n::LANGUAGES.get(lang).is_some_and(|l| l.direction == sex_l10n::Direction::Rtl);
    if rtl { g.begin_mirror(); }
    let check = if rtl { panes::draw_check_flipped } else { panes::draw_check };
    let (wi, hi) = (w as i32, h as i32);
    fill_solid(buf, w, h, 0, 0, wi, hi, pal.bg);

    let cw = (wi - 48).clamp(300, 860);
    let ch = (hi - 48).clamp(300, 560);
    let cx = (wi - cw) / 2;
    let cy = (hi - ch) / 2;
    draw_noir_card(buf, w, h, cx, cy, cw, ch, 16, &pal);

    // Side rail: the brand and every step.
    let rail = cw >= 600;
    let rail_w = if rail { 210 } else { 0 };
    if rail {
        fill_rounded_rect(buf, w, h, cx + 1, cy + 1, rail_w, ch - 2, 15, pal.panel);
        fill_solid(buf, w, h, cx + rail_w - 14, cy + 1, 14, ch - 2, pal.panel);
        fill_solid(buf, w, h, cx + rail_w, cy + 1, 1, ch - 2, pal.hairline);
        draw_sexos_lips(buf, w, h, cx + rail_w / 2, cy + 44, 64, false);
        let t = tr("setup-assistant");
        let tw = g.measure(1, 14, t.as_bytes()).min(rail_w - 16);
        draw_sans_bold(buf, w, h, g, cx + (rail_w - tw) / 2, cy + 74, rail_w - 16, 14, t.as_bytes(), pal.text);
        let mut ry = cy + 112;
        let cur = s.index();
        for (i, (_, name)) in setup::STEPS.iter().enumerate() {
            let here = i == cur;
            let reach = i < cur || s.done[i];
            let act = UiAction::SetupGoto(i);
            if here {
                fill_rounded_rect(buf, w, h, cx + 12, ry, rail_w - 24, 36, 9, pal.selection);
            } else if reach && gui.hovered == Some(act) {
                fill_rounded_rect(buf, w, h, cx + 12, ry, rail_w - 24, 36, 9, pal.control_hover);
            }
            let (dx, dy) = (cx + 24, ry + 8);
            let done = s.done[i] && !here;
            let dot = if here { pal.accent } else if done { mix_rgb(pal.accent, pal.panel, 160) } else { pal.control };
            fill_rounded_rect(buf, w, h, dx, dy, 20, 20, 10, dot);
            if done {
                check(buf, w, h, dx + 3, dy + 2, pal.text);
            } else {
                let n = [b'1' + i as u8];
                draw_sans_sm(buf, w, h, g, dx + 6, dy + 3, 12, &n, pal.text);
            }
            draw_sans(buf, w, h, g, cx + 54, ry + 9, rail_w - 66, tr(name).as_bytes(), if here { pal.text } else if reach { pal.text } else { pal.text_dim });
            if reach && !here { gui.push_hit(cx + 12, ry, rail_w - 24, 36, act); }
            ry += 42;
        }
    }

    // The step itself.
    let px = cx + rail_w + 32;
    let pw = cw - rail_w - 64;
    let (title, sub) = match s.step {
        Step::Language => ("setup-welcome", if s.problem == setup::Needs::Language { "setup-needs-language" } else { "setup-pick-language" }),
        Step::Layout => ("setup-keyboard-title", "setup-keyboard-sub"),
        Step::Zone => ("setup-zone-title", "setup-zone-sub"),
        Step::Account => ("setup-account-title", "setup-account-sub"),
        Step::Windows => ("setup-step-windows", "setup-windows-sub"),
        Step::Idle => ("setup-step-idle", "setup-idle-sub"),
        Step::Done => ("setup-done-title", "setup-done-sub"),
    };
    if !rail {
        let n = [b'1' + s.index().min(setup::STEPS.len() - 1) as u8];
        draw_sans_sm(buf, w, h, g, px, cy + 18, 120, if s.step == Step::Done { b"\xE2\x9C\x93" } else { &n }, pal.accent);
    }
    draw_sans_bold(buf, w, h, g, px, cy + 36, pw, 20, tr(title).as_bytes(), pal.text);
    let sub_ink = if s.problem == setup::Needs::Language { pal.danger } else { pal.text_dim };
    draw_sans(buf, w, h, g, px, cy + 68, pw, tr(sub).as_bytes(), sub_ink);
    let body_top = cy + 102;
    let by = cy + ch - 52;
    let body_h = by - 44 - body_top;
    let problem = s.problem;
    let bad = pal.danger;
    let mut ry = body_top;
    match s.step {
        Step::Language => {
            // Every language by its own name, its English name under it. Nothing is
            // picked for the person: English carries a "Suggested" chip until then.
            let n = sex_l10n::LANGUAGES.len();
            let cols = if pw >= 420 { 2 } else { 1 };
            let rows = (n + cols - 1) / cols;
            let row_h = (body_h / rows as i32).clamp(26, 40);
            let gap = 8;
            let col_w = (pw - gap * (cols as i32 - 1)) / cols as i32;
            let ring = s.problem == setup::Needs::Language;
            for (i, l) in sex_l10n::LANGUAGES.iter().enumerate() {
                let (c, r) = (i / rows, i % rows);
                let (x, y) = (px + c as i32 * (col_w + gap), ry + r as i32 * row_h);
                let sel = s.language == Some(i);
                let act = UiAction::SetupPick(i);
                let fill = if sel { pal.selection } else if gui.hovered == Some(act) { pal.control_hover } else { pal.well };
                fill_rounded_rect(buf, w, h, x, y, col_w, row_h - 4, 7, fill);
                if ring && i == s.suggested { draw_noir_well(buf, w, h, x, y, col_w, row_h - 4, 7, pal.danger, &pal); fill_rounded_rect(buf, w, h, x + 1, y + 1, col_w - 2, row_h - 6, 6, fill); }
                let ty = y + (row_h - 4 - 16) / 2;
                let nw = g.measure(0, 13, l.native.as_bytes());
                draw_sans(buf, w, h, g, x + 12, ty, col_w - 60, l.native.as_bytes(), pal.text);
                let room = col_w - 60 - nw - 8;
                if l.english != l.native && row_h >= 30 && g.measure(0, 11, l.english.as_bytes()) <= room {
                    draw_sans_sm(buf, w, h, g, x + 20 + nw, ty + 1, room, l.english.as_bytes(), pal.text_dim);
                }
                if s.language.is_none() && i == s.suggested {
                    let chip = tr("language-suggested");
                    let tw = g.measure(0, 11, chip.as_bytes());
                    let chip_x = x + col_w - tw - 24;
                    fill_rounded_rect(buf, w, h, chip_x, ty, tw + 14, 16, 8, mix_rgb(pal.accent, pal.well, 90));
                    draw_sans_sm(buf, w, h, g, chip_x + 7, ty + 1, tw + 4, chip.as_bytes(), pal.text);
                }
                if sel { check(buf, w, h, x + col_w - 26, ty, pal.accent); }
                gui.push_hit(x, y, col_w, row_h - 4, act);
            }
        }
        Step::Layout => {
            // Every layout, the picked language's suggestions first, in two columns.
            let mut order = [0usize; 32];
            let mut n = 0;
            for pass in [true, false] {
                for i in 0..LAYOUTS.len().min(32) {
                    if s.suggests_layout(i) == pass && n < order.len() { order[n] = i; n += 1; }
                }
            }
            let cols = if pw >= 420 { 2 } else { 1 };
            let rows = (n + cols - 1) / cols;
            let row_h = (body_h / rows.max(1) as i32).clamp(26, 42);
            let gap = 8;
            let col_w = (pw - gap * (cols as i32 - 1)) / cols as i32;
            let us = tr("setup-layout-us");
            let chip = tr("language-suggested");
            for (k, &i) in order[..n].iter().enumerate() {
                let (c, r) = (k / rows, k % rows);
                let (x, y) = (px + c as i32 * (col_w + gap), ry + r as i32 * row_h);
                let sel = i == s.layout;
                let act = UiAction::SetupPick(i);
                let fill = if sel { pal.selection } else if gui.hovered == Some(act) { pal.control_hover } else { pal.well };
                fill_rounded_rect(buf, w, h, x, y, col_w, row_h - 6, 8, fill);
                let ty = y + (row_h - 6 - 16) / 2;
                let name = if LAYOUTS[i] == "us" { us.as_str() } else { keymap_title(LAYOUTS[i]) };
                draw_sans(buf, w, h, g, x + 14, ty, col_w - 48, name.as_bytes(), pal.text);
                if s.suggests_layout(i) && !sel {
                    let tw = g.measure(0, 11, chip.as_bytes());
                    let chip_x = x + col_w - tw - 24;
                    fill_rounded_rect(buf, w, h, chip_x, ty, tw + 14, 16, 8, mix_rgb(pal.accent, pal.well, 90));
                    draw_sans_sm(buf, w, h, g, chip_x + 7, ty + 1, tw + 4, chip.as_bytes(), pal.text);
                }
                if sel { check(buf, w, h, x + col_w - 28, ty, pal.accent); }
                gui.push_hit(x, y, col_w, row_h - 6, act);
            }
        }
        Step::Zone => {
            let ring = if problem == setup::Needs::Zone { bad } else { pal.accent };
            draw_noir_well(buf, w, h, px, ry, pw, 32, 9, ring, &pal);
            if s.filter_len > 0 {
                draw_sans(buf, w, h, g, px + 12, ry + 8, pw - 24, &s.filter[..s.filter_len], pal.text);
                let cw2 = g.measure(0, 13, &s.filter[..s.filter_len]);
                fill_solid(buf, w, h, px + 13 + cw2, ry + 8, 2, 16, pal.accent);
            } else {
                fill_solid(buf, w, h, px + 12, ry + 8, 2, 16, pal.accent);
                draw_sans(buf, w, h, g, px + 18, ry + 8, pw - 30, tr("setup-zone-search").as_bytes(), pal.text_dim);
            }
            ry += 42;
            let mut list = [0usize; 64];
            let mut n = 0;
            for z in s.zones().take(64) { list[n] = z; n += 1; }
            if n == 0 {
                draw_sans(buf, w, h, g, px + 4, ry + 6, pw - 8, tr("setup-zone-none").as_bytes(), bad);
            }
            let rows = ((body_h - 42) / 30).clamp(3, 10) as usize;
            let at_sel = list[..n].iter().position(|z| *z == s.zone).unwrap_or(0);
            let first = at_sel.saturating_sub(rows / 2).min(n.saturating_sub(rows));
            let suggested = s.suggested_zone();
            for &z in &list[first..(first + rows).min(n)] {
                let sel = z == s.zone;
                let act = UiAction::SetupPick(z);
                let fill = if sel { pal.selection } else if gui.hovered == Some(act) { pal.control_hover } else { pal.well };
                fill_rounded_rect(buf, w, h, px, ry, pw, 26, 6, fill);
                draw_sans_sm(buf, w, h, g, px + 12, ry + 6, pw - 120, ZONES[z].as_bytes(), if sel { pal.text } else { pal.text_dim });
                if z == suggested {
                    let chip = tr("language-suggested");
                    let tw = g.measure(0, 11, chip.as_bytes());
                    let chip_x = px + pw - tw - 50;
                    fill_rounded_rect(buf, w, h, chip_x, ry + 5, tw + 14, 16, 8, mix_rgb(pal.accent, pal.well, 90));
                    draw_sans_sm(buf, w, h, g, chip_x + 7, ry + 6, tw + 4, chip.as_bytes(), pal.text);
                }
                if sel { check(buf, w, h, px + pw - 26, ry + 6, pal.accent); }
                gui.push_hit(px, ry, pw, 26, act);
                ry += 30;
            }
        }
        Step::Account => {
            // Your name, as the lock screen and Users & Accounts show it.
            let name_focus = s.field == setup::Field::Name;
            let empty = s.name_len == 0;
            draw_sans_sm(buf, w, h, g, px + 2, ry, pw, tr(if empty { "setup-name-missing" } else { "setup-name" }).as_bytes(), if empty { pal.accent } else { pal.text_dim });
            draw_noir_well(buf, w, h, px, ry + 20, pw, 34, 9, if name_focus || empty { pal.accent } else { pal.hairline }, &pal);
            if empty && !name_focus {
                draw_sans(buf, w, h, g, px + 14, ry + 29, pw - 28, tr("setup-name-placeholder").as_bytes(), pal.text_dim);
            } else {
                draw_sans(buf, w, h, g, px + 14, ry + 29, pw - 28, s.name(), pal.text);
            }
            if name_focus {
                let tw = g.measure(0, 13, s.name()).min(pw - 30);
                fill_solid(buf, w, h, px + 15 + tw, ry + 29, 2, 16, pal.accent);
            }
            gui.push_hit(px, ry + 20, pw, 34, UiAction::SetupFocus(0));
            ry += 66;
            let boxes: [(setup::Field, &str, usize); 2] = [
                (setup::Field::Password, "setup-password", s.password_len),
                (setup::Field::Confirm, "setup-confirm", s.confirm_len),
            ];
            let half = (pw - 16) / 2;
            for (k, (f, label, len)) in boxes.iter().enumerate() {
                let bx = px + k as i32 * (half + 16);
                let focused = s.field == *f;
                let wrong = *f == setup::Field::Confirm && matches!(problem, setup::Needs::Confirm | setup::Needs::Mismatch);
                let wants = *f == setup::Field::Confirm && s.needs() == setup::Needs::Confirm;
                draw_sans_sm(buf, w, h, g, bx + 2, ry, half, tr(label).as_bytes(), if wrong { bad } else { pal.text_dim });
                let ring = if wrong { bad } else if focused || wants { pal.accent } else { pal.hairline };
                draw_noir_well(buf, w, h, bx, ry + 20, half, 34, 9, ring, &pal);
                let dots = (*len).min(24) as i32;
                for d in 0..dots { fill_rounded_rect(buf, w, h, bx + 14 + d * 12, ry + 33, 8, 8, 4, pal.text); }
                if focused { fill_solid(buf, w, h, bx + 14 + dots * 12, ry + 29, 2, 16, pal.accent); }
                gui.push_hit(bx, ry + 20, half, 34, UiAction::SetupFocus(k as u8 + 1));
            }
            ry += 66;
            let (hint, col) = match (problem, s.needs()) {
                (setup::Needs::Mismatch, _) => ("setup-password-mismatch", bad),
                (setup::Needs::Confirm, _) => ("setup-password-confirm-needed", bad),
                (_, setup::Needs::Confirm) => ("setup-password-confirm-now", pal.accent),
                _ if s.password_len == 0 => ("setup-password-none", pal.text_dim),
                _ => ("setup-password-match", pal.text_dim),
            };
            draw_sans_sm(buf, w, h, g, px + 2, ry, pw, tr(hint).as_bytes(), col);
            ry += 30;
            // Leeloo Multipass: the phone sign-in slot.
            let card_h = 104.min(by - 52 - ry).max(60);
            draw_noir_well(buf, w, h, px, ry, pw, card_h, 12, pal.hairline, &pal);
            let q = (card_h - 24).min(72);
            let (qx, qy) = (px + 14, ry + (card_h - q) / 2);
            fill_rounded_rect(buf, w, h, qx, qy, q, q, 8, pal.control);
            let f = q / 3;
            for (fx, fy) in [(qx + 6, qy + 6), (qx + q - 6 - f, qy + 6), (qx + 6, qy + q - 6 - f)] {
                fill_rounded_rect(buf, w, h, fx, fy, f, f, 3, pal.text_dim);
                fill_rounded_rect(buf, w, h, fx + 3, fy + 3, f - 6, f - 6, 2, pal.control);
            }
            let tx = qx + q + 16;
            // "Add Phone..." (Wink): the phone's passkey then signs in on the lock screen.
            let bw = 128;
            let text_w = pw - q - 40 - if gui.account.phone { 0 } else { bw + 12 };
            draw_sans_bold(buf, w, h, g, tx, ry + 14, text_w, 14, tr("setup-phone-title").as_bytes(), pal.text);
            let (line, more) = if gui.account.phone { ("setup-phone-added", "setup-phone-another") } else { ("setup-phone-scan", "setup-phone-optional") };
            draw_sans_sm(buf, w, h, g, tx, ry + 38, text_w, tr(line).as_bytes(), pal.text_dim);
            draw_sans_sm(buf, w, h, g, tx, ry + 58, text_w, tr(more).as_bytes(), pal.text_dim);
            if gui.account.phone {
                panes::draw_check(buf, w, h, px + pw - 30, ry + 16, pal.mint);
            } else {
                let act = UiAction::WinkAddPhone;
                let (bx, byy) = (px + pw - bw - 14, ry + (card_h - 28) / 2);
                draw_candy_button(buf, w, h, bx, byy, bw, 28, 7, ButtonStyle::Primary, gui.btn_state(act), &pal);
                let lbl = tr("setup-phone-add");
                let lw = g.measure(1, 11, lbl.as_bytes()).min(bw - 8);
                draw_sans_bold(buf, w, h, g, bx + bw / 2 - lw / 2, byy + 8, bw - 8, 11, lbl.as_bytes(), pal.text_on_accent);
                gui.push_hit(bx, byy, bw, 28, act);
            }
        }
        Step::Windows => {
            for (i, (title, about)) in setup::ARRANGE.iter().enumerate() {
                let sel = i == s.arrange;
                let act = UiAction::SetupPick(i);
                let fill = if sel { pal.selection } else if gui.hovered == Some(act) { pal.control_hover } else { pal.well };
                let card_h = 76;
                fill_rounded_rect(buf, w, h, px, ry, pw, card_h, 10, fill);
                // A small picture of the arrangement: tiles, or overlapping windows.
                let (ix, iy, iw, ih) = (px + 14, ry + 14, 72, 48);
                fill_rounded_rect(buf, w, h, ix, iy, iw, ih, 6, pal.control);
                let ink = if sel { pal.accent } else { pal.text_dim };
                if i == 0 {
                    fill_rounded_rect(buf, w, h, ix + 4, iy + 4, 32, ih - 8, 3, ink);
                    fill_rounded_rect(buf, w, h, ix + 40, iy + 4, 28, (ih - 12) / 2, 3, ink);
                    fill_rounded_rect(buf, w, h, ix + 40, iy + 8 + (ih - 12) / 2, 28, (ih - 12) / 2, 3, ink);
                } else {
                    fill_rounded_rect(buf, w, h, ix + 6, iy + 6, 38, 26, 3, pal.text_dim);
                    fill_rounded_rect(buf, w, h, ix + 26, iy + 16, 40, 26, 3, ink);
                }
                let tx = ix + iw + 16;
                draw_sans_bold(buf, w, h, g, tx, ry + 18, pw - (tx - px) - 40, 14, tr(title).as_bytes(), pal.text);
                draw_sans_sm(buf, w, h, g, tx, ry + 44, pw - (tx - px) - 40, tr(about).as_bytes(), if sel { pal.text } else { pal.text_dim });
                if sel { check(buf, w, h, px + pw - 28, ry + 18, pal.accent); }
                gui.push_hit(px, ry, pw, card_h, act);
                ry += card_h + 10;
            }
        }
        Step::Idle => {
            for (i, (label, ..)) in setup::IDLE.iter().enumerate() {
                let sel = i == s.idle;
                let act = UiAction::SetupPick(i);
                let fill = if sel { pal.selection } else if gui.hovered == Some(act) { pal.control_hover } else { pal.well };
                fill_rounded_rect(buf, w, h, px, ry, pw, 40, 8, fill);
                draw_sans_sm(buf, w, h, g, px + 14, ry + 13, pw - 48, tr(label).as_bytes(), if sel { pal.text } else { pal.text_dim });
                if sel { check(buf, w, h, px + pw - 28, ry + 13, pal.accent); }
                gui.push_hit(px, ry, pw, 40, act);
                ry += 46;
            }
        }
        Step::Done => {
            let zone = ZONES.get(s.zone).copied().unwrap_or("UTC");
            let language = sex_l10n::LANGUAGES.get(lang).map_or("English", |l| l.native);
            let password = tr(if s.has_password { "setup-done-password-set" } else { "setup-done-password-none" });
            let rows: [(alloc::string::String, &str); 3] = [
                (tr("setup-done-language"), language),
                (tr("setup-done-zone"), zone),
                (tr("setup-done-password"), password.as_str()),
            ];
            for (k, v) in rows {
                let (k, v) = (k.as_bytes(), v.as_bytes());
                fill_rounded_rect(buf, w, h, px, ry, pw, 34, 8, pal.well);
                draw_sans(buf, w, h, g, px + 14, ry + 9, pw / 2, k, pal.text_dim);
                let vw = g.measure(0, 13, v).min(pw / 2);
                draw_sans(buf, w, h, g, px + pw - 14 - vw, ry + 9, pw / 2, v, pal.text);
                ry += 40;
            }
            draw_sans(buf, w, h, g, px, ry + 10, pw, tr("setup-done-opening").as_bytes(), pal.text_dim);
        }
    }

    if !status.is_empty() {
        draw_sans_sm(buf, w, h, g, px, by - 26, pw, status, pal.accent);
    }
    let button = |buf: &mut [u32], g: &mut Glyphs, gui: &mut GuiState, x: i32, bw: i32, label: &[u8], style: ButtonStyle, act: UiAction| {
        draw_candy_button(buf, w, h, x, by, bw, 32, 9, style, gui.btn_state(act), &pal);
        let tw = g.measure(0, 13, label).min(bw - 12);
        draw_sans(buf, w, h, g, x + (bw - tw) / 2, by + 8, bw - 12, label, button_text_color(style, &pal));
        gui.push_hit(x, by, bw, 32, act);
    };
    if s.step != Step::Done {
        let (finish, without, plain) = (tr("setup-finish-button"), tr("setup-continue-no-password"), tr("setup-continue"));
        let mut next: &[u8] = match s.step {
            Step::Idle => finish.as_bytes(),
            Step::Account if s.password_len == 0 => without.as_bytes(),
            _ => plain.as_bytes(),
        };
        let back_label = tr("setup-back");
        let back_bw = (g.measure(0, 13, back_label.as_bytes()) + 32).max(88);
        let back_w = if s.step != Step::Language { back_bw + 8 } else { 0 };
        let later_label = tr("setup-later");
        let later_w = (g.measure(0, 13, later_label.as_bytes()) + 24).max(120);
        let mut nw = (g.measure(0, 13, next) + 36).max(112);
        // Narrow windows: the short label first, then Set Up Later above the row,
        // so no two buttons ever overlap.
        if later_w + 8 + back_w + nw > pw && s.step == Step::Account {
            next = plain.as_bytes();
            nw = (g.measure(0, 13, next) + 36).max(112);
        }
        let later_y = if later_w + 8 + back_w + nw > pw { by - 40 } else { by };
        draw_candy_button(buf, w, h, px, later_y, later_w, 32, 9, ButtonStyle::Normal, gui.btn_state(UiAction::SetupSkip), &pal);
        let lw = g.measure(0, 13, later_label.as_bytes()).min(later_w - 12);
        draw_sans(buf, w, h, g, px + (later_w - lw) / 2, later_y + 8, later_w - 12, later_label.as_bytes(), button_text_color(ButtonStyle::Normal, &pal));
        gui.push_hit(px, later_y, later_w, 32, UiAction::SetupSkip);
        let blocked = matches!(s.needs(), setup::Needs::Zone | setup::Needs::Language);
        button(buf, g, gui, px + pw - nw, nw, next, if blocked { ButtonStyle::Disabled } else { ButtonStyle::Primary }, UiAction::SetupNext);
        if s.step != Step::Language {
            button(buf, g, gui, px + pw - nw - 8 - back_bw, back_bw, back_label.as_bytes(), ButtonStyle::Normal, UiAction::SetupBack);
        }
    }
    if rtl {
        g.end_mirror(buf, w, h, 0, wi);
        for hit in gui.hits[..gui.hit_count].iter_mut().flatten() { hit.x = wi - hit.x - hit.w; }
    }
    // "Add Phone..." from the account step: the same Wink sheet as Users & Accounts.
    if gui.wink.is_some() {
        gui.clear_hits();
        render_wink_sheet(buf, w, h, g, gui, &pal);
    }
}

/// "Finish setting up" banner over the panes while `setup.later` is on.
pub const SETUP_BANNER_H: i32 = 64;
fn render_setup_banner(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, pal: &CandyPalette, x: i32, y: i32, cw: i32, top: i32, bottom: i32) {
    let bh = SETUP_BANNER_H - 12;
    if y + bh <= top || y >= bottom { return; }
    fill_rounded_rect(buf, w, h, x, y, cw, bh, 12, mix_rgb(pal.accent, pal.card, 60));
    draw_sans_bold(buf, w, h, g, x + 16, y + 9, cw - 180, 14, b"Finish setting up SexOS", pal.text);
    draw_sans_sm(buf, w, h, g, x + 16, y + 29, cw - 180, b"Time zone, account and screen lock are still waiting.", pal.text_dim);
    let bw = 132;
    let act = UiAction::ResumeSetup;
    draw_candy_button(buf, w, h, x + cw - bw - 12, y + 11, bw, 30, 8, ButtonStyle::Primary, gui.btn_state(act), pal);
    let label = b"Continue Setup";
    let tw = g.measure(0, 13, label).min(bw - 12);
    draw_sans(buf, w, h, g, x + cw - bw - 12 + (bw - tw) / 2, y + 18, bw - 12, label, button_text_color(ButtonStyle::Primary, pal));
    gui.push_hit(x + cw - bw - 12, y + 11, bw, 30, act);
}

fn format_i32_ascii(mut v: i32, out: &mut [u8]) -> usize {
    let mut n = 0usize;
    if v < 0 && n < out.len() {
        out[n] = b'-';
        n += 1;
        v = v.saturating_neg();
    }
    let mut tmp = [0u8; 12];
    let mut k = 0;
    loop {
        tmp[k] = b'0' + (v % 10) as u8;
        k += 1;
        v /= 10;
        if v == 0 { break; }
    }
    while k > 0 && n < out.len() {
        k -= 1;
        out[n] = tmp[k];
        n += 1;
    }
    n
}

fn format_short_value(kind: Kind, value: i32, item: Option<u8>, out: &mut [u8; 16]) -> usize {
    match kind {
        Kind::Choice(names) => {
            let s = names.get(value as usize).copied().unwrap_or("?").as_bytes();
            let n = s.len().min(out.len());
            out[..n].copy_from_slice(&s[..n]);
            n
        }
        Kind::Set(_) => {
            let on = item.is_some_and(|i| (value & (1 << i)) != 0);
            let s: &[u8] = if on { b"Yes" } else { b"No" };
            out[..s.len()].copy_from_slice(s);
            s.len()
        }
        _ => format_i32_ascii(value, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noir_palette_uses_locked_colors_and_accent_tints() {
        let mut cfg = Config::new();
        let gui = GuiState::new();
        let p = gui.palette(&cfg);
        assert_eq!(p.panel, NOIR_SIDEBAR);
        assert_eq!(p.bg, NOIR_CANVAS);
        assert_eq!(p.card, NOIR_CARD);
        assert_eq!(p.specular, NOIR_TOP_SPECULAR);
        assert_eq!(p.accent, 0x00F4_3F5E);

        cfg.set(id::ACCENT, 0x0038_BDF8).unwrap();
        let cyan = gui.palette(&cfg);
        assert_eq!(cyan.accent, 0x0038_BDF8);
    }

    #[test]
    fn every_picture_swatch_is_clickable_at_its_centre() {
        let m = Model::new(Config::new());
        let mut g = Glyphs::new();
        for (w, h, exists) in [(920usize, 640usize, true), (1280, 800, true), (920, 640, false), (1920, 1080, true)] {
            let mut gui = GuiState::new();
            gui.account.loaded = true;
            gui.account.exists = exists;
            if exists { gui.account.name[..7].copy_from_slice(b"Andreas"); gui.account.name_len = 7; }
            gui.view = SidebarView::Accounts;
            let mut buf = vec![0u32; w * h];
            render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
            assert!(gui.hit_count < MAX_HITS, "hit list full at {w}x{h}");
            let swatches: Vec<HitRect> = gui.hits[..gui.hit_count].iter().flatten().copied()
                .filter(|r| matches!(r.action, UiAction::SetAvatarColour(_) | UiAction::SetAvatarLips(_))).collect();
            assert_eq!(swatches.len(), AVATAR_COLOURS.len() + 2, "{w}x{h}");
            for r in swatches {
                let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
                assert_eq!(gui.hit_at(cx, cy), Some(r.action), "{w}x{h} {:?} at {cx},{cy}", r.action);
            }
        }
    }

    #[test]
    fn appearance_and_every_pane_render_with_hitboxes() {
        let cfg = Config::new();
        let m = Model::new(cfg);
        let mut gui = GuiState::new();
        let mut g = Glyphs::new();
        let mut buf = vec![0u32; 920 * 640];

        gui.view = SidebarView::Appearance;
        render_gui(&mut buf, 920, 640, &mut g, &mut gui, &m);
        for item in &SIDEBAR_ITEMS {
            let has = gui.hits[..gui.hit_count]
                .iter()
                .flatten()
                .any(|h| h.action == UiAction::SelectView(item.view));
            assert!(has, "missing sidebar hitbox for {}", item.label);
        }
        for &(_name, rgb) in &ACCENT_TINTS {
            let has = gui.hits[..gui.hit_count]
                .iter()
                .flatten()
                .any(|h| h.action == UiAction::SetAccent(rgb));
            assert!(has, "missing accent tint hitbox {rgb:#x}");
        }
        assert!(gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == UiAction::FocusSearch));

        // Render every pane plus search, password modal, and setup assistant cleanly.
        for item in &SIDEBAR_ITEMS {
            gui.view = item.view;
            gui.scroll_y = 0;
            render_gui(&mut buf, 920, 640, &mut g, &mut gui, &m);
            assert!(gui.hit_count >= SIDEBAR_ITEMS.len());
        }
        let mut s = Setup::new();
        for _ in 0..4 {
            render_setup_gui(&mut buf, 920, 640, &mut g, &mut gui, &s, b"");
            s.next();
        }
        render_setup_gui(&mut buf, 920, 640, &mut g, &mut gui, &s, b"Done");
    }

    #[test]
    fn install_gui_locks_esp_msr_tiny_and_registers_actions() {
        let cfg = Config::new();
        let m = Model::new(cfg);
        let mut gui = GuiState::new();
        gui.view = SidebarView::Install;
        let raw = concat!(
            "DISK 1000215216\n",
            "PART 1 esp 2048 532480 0 EFI system partition\n",
            "PART 2 msr 534528 32768 0 Microsoft reserved\n",
            "PART 3 win 567296 209715200 1 Windows\n",
            "PART 6 lin 419997696 131072 0 Tiny Boot\n",
            "FREE 420128768 50000000\n",
        );
        gui.install.parse_raw(raw.as_bytes());
        assert!(!gui.install.select_part(0));
        assert!(!gui.install.select_part(1));
        assert!(!gui.install.select_part(3));
        assert!(gui.install.select_part(2));

        let mut g = Glyphs::new();
        let mut buf = vec![0u32; 920 * 640];
        render_gui(&mut buf, 920, 640, &mut g, &mut gui, &m);
        let has = |act: UiAction| gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == act);
        assert!(!has(UiAction::SelectInstallPart(0)));
        assert!(!has(UiAction::SelectInstallPart(1)));
        assert!(!has(UiAction::SelectInstallPart(3)));
        assert!(has(UiAction::SelectInstallPart(2)));
        assert!(has(UiAction::InstallPlan));
        assert!(has(UiAction::InstallExecute));
    }

    #[test]
    fn about_hero_renders_facts_and_lips() {
        let cfg = Config::new();
        let m = Model::new(cfg);
        let mut gui = GuiState::new();
        gui.view = SidebarView::Updates;
        gui.updates.local_version = Some(12);
        gui.updates.update_result = UpdateCheckResult::Available {
            remote_version: 14,
            bytes: 36 * 1024 * 1024,
            local_version: 12,
        };
        gui.updates.config.set_repo(b"alice/sexosdotfiles");
        gui.updates.config.set_token(b"ghp_test_secret");
        gui.updates.set_dotfiles_status(b"Synced 2 file(s) from alice/sexosdotfiles");
        gui.updates.dotfiles_synced = true;

        let mut g = Glyphs::new();
        let mut buf = vec![0u32; 900 * 600];
        render_gui(&mut buf, 900, 600, &mut g, &mut gui, &m);

        let has = |act: UiAction| gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == act);
        assert!(has(UiAction::FocusUpdatesField(UpdatesField::FeedUrl)), "missing Feed URL input hitbox");
        assert!(has(UiAction::FocusUpdatesField(UpdatesField::DotfilesRepo)), "missing Repo input hitbox");
        assert!(has(UiAction::FocusUpdatesField(UpdatesField::DotfilesBranch)), "missing Branch input hitbox");
        assert!(has(UiAction::FocusUpdatesField(UpdatesField::DotfilesToken)), "missing Token input hitbox");
        assert!(has(UiAction::CheckSystemUpdate), "missing Check for Updates hitbox");
        assert!(has(UiAction::InstallSystemUpdate), "missing Graft Update hitbox");
        assert!(has(UiAction::RefreshUpdates), "missing Refresh Slot hitbox");
        assert!(has(UiAction::SaveDotfilesConfig), "missing Save Config hitbox");
        assert!(has(UiAction::SyncDotfiles), "missing Sync Dotfiles Now hitbox");
        assert!(has(UiAction::ToggleDotfilesAutoSync), "missing Auto-sync toggle hitbox");
        assert_eq!(updates::SYSTEM_REPO, "xirtus/sexos");
        assert_eq!(DOTFILES_PLACEHOLDER, "owner/sexosdotfiles");
    }

    #[test]
    fn wifi_gui_renders_status_known_networks_scan_and_join_form() {
        let cfg = Config::new();
        let m = Model::new(cfg);
        let mut gui = GuiState::new();
        gui.view = SidebarView::Wifi;

        // Parse multi-network /data/wifi.conf format shared with Spindle.
        gui.wifi.parse_wifi_conf(b"ssid=HomeNet\tpass=test-pass-123\nssid=CafeSpot\tpass=\n");
        assert_eq!(gui.wifi.known_count, 2);
        assert_eq!(gui.wifi.known[0].ssid_bytes(), b"HomeNet");
        assert_eq!(gui.wifi.known[1].ssid_bytes(), b"CafeSpot");

        // Upsert moves/adds to MRU top and roundtrips cleanly.
        assert!(gui.wifi.upsert_known(b"Lab 5G", b"lab-pass-456"));
        assert_eq!(gui.wifi.known_count, 3);
        assert_eq!(gui.wifi.known[0].ssid_bytes(), b"Lab 5G");
        let mut ser = [0u8; WIFI_CONF_MAX];
        let slen = gui.wifi.serialize_wifi_conf(&mut ser);
        assert_eq!(
            &ser[..slen],
            b"ssid=Lab 5G\tpass=lab-pass-456\nssid=HomeNet\tpass=test-pass-123\nssid=CafeSpot\tpass=\n"
        );

        // Simulate connected state + scanned network.
        gui.wifi.connected = true;
        gui.wifi.set_active_ssid(b"Lab 5G");
        gui.wifi.set_ip(b"192.0.2.15");
        gui.wifi.signal_rssi = -52;
        gui.wifi.scanned[0] = WifiScanEntry {
            scan_idx: 0,
            ssid: {
                let mut s = [0u8; 32];
                s[..6].copy_from_slice(b"Lab 5G");
                s
            },
            ssid_len: 6,
            rssi: -52,
            channel: 36,
            security: 2,
        };
        gui.wifi.scan_count = 1;

        let mut g = Glyphs::new();
        let mut buf = vec![0u32; 900 * 600];
        render_gui(&mut buf, 900, 600, &mut g, &mut gui, &m);

        let has = |act: UiAction| gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == act);
        assert!(has(UiAction::WifiScan), "missing Scan Wi-Fi hitbox");
        assert!(has(UiAction::WifiRefresh), "missing Refresh hitbox");
        assert!(has(UiAction::WifiConnectKnown(0)), "missing Connect known hitbox");
        assert!(has(UiAction::WifiForgetKnown(0)), "missing Forget known hitbox");
        assert!(has(UiAction::WifiSelectScan(0)), "missing Scanned network hitbox");
        assert!(has(UiAction::WifiFocusSsid), "missing SSID input hitbox");
        assert!(has(UiAction::WifiFocusPass), "missing Password input hitbox");
        assert!(has(UiAction::WifiJoinSubmit), "missing Save & Join hitbox");

        // Forget removes entry cleanly.
        assert!(gui.wifi.forget_known(1));
        assert_eq!(gui.wifi.known_count, 2);
        assert_eq!(gui.wifi.known[1].ssid_bytes(), b"CafeSpot");
    }
}

#[cfg(test)]
mod snapshots {
    use super::*;
    fn dump(name: &str, buf: &[u32], w: usize, h: usize) {
        let Ok(dir) = std::env::var("TATAMI_SNAP_DIR") else { return };
        let mut out = format!("P6\n{} {}\n255\n", w, h).into_bytes();
        for p in buf { out.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]); }
        std::fs::write(format!("{}/{}.ppm", dir, name), out).unwrap();
    }
    #[test]
    fn hebrew_setup_reads_from_the_right() {
        let (w, h) = (1280usize, 800usize);
        let mut g = Glyphs::new();
        let mut gui = GuiState::new();
        let mut buf = vec![0u32; w * h];
        let at = |gui: &GuiState, act: UiAction| gui.hits[..gui.hit_count].iter().flatten().find(|r| r.action == act).map(|r| r.x + r.w / 2);
        let mut s = Setup::new();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        let (next_ltr, later_ltr) = (at(&gui, UiAction::SetupNext).unwrap(), at(&gui, UiAction::SetupSkip).unwrap());
        assert!(next_ltr > later_ltr, "English: Continue on the right");
        s.pick(sex_l10n::LANGUAGES.iter().position(|l| l.tag == "he").unwrap());
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        let (next, later) = (at(&gui, UiAction::SetupNext).unwrap(), at(&gui, UiAction::SetupSkip).unwrap());
        assert!(next < later, "Hebrew: Continue on the left");
        assert_eq!(next, w as i32 - next_ltr, "hit regions follow the mirrored layout");
        assert!(!g.mirroring(), "the next frame draws normally");
    }

    #[test]
    fn every_language_draws_its_own_letters() {
        let mut g = Glyphs::new();
        let (w, h) = (720usize, 30 + 22 * sex_l10n::LANGUAGES.len());
        let mut buf = vec![0x0010_1216u32; w * h];
        let qmark = g.measure(0, 13, b"?");
        for (i, l) in sex_l10n::LANGUAGES.iter().enumerate() {
            let s = sex_l10n::Strings::system(l.tag);
            let line = alloc::format!("{}  {}  {}", l.native, s.get("language-title"), s.get("app-loom"));
            draw_sans(&mut buf, w, h, &mut g, 12, 12 + 22 * i as i32, w as i32 - 24, line.as_bytes(), 0x00F0_F0F0);
            // No character falls back to "?": every script has a face.
            let width = g.measure(0, 13, line.as_bytes());
            let qs = line.chars().filter(|c| !c.is_whitespace()).count() as i32 * qmark;
            assert!(width != qs, "{}: drawn as question marks", l.tag);
        }
        dump("languages", &buf, w, h);
    }

    #[test]
    fn tatami_speaks_the_chosen_language() {
        let (w, h) = (1280usize, 900usize);
        let mut g = Glyphs::new();
        for tag in ["de", "ja", "ko", "ru"] {
            let mut m = Model::new(Config::new());
            let i = sex_l10n::LANGUAGES.iter().position(|l| l.tag == tag).unwrap();
            m.values.set(id::LANGUAGE, i as i32).unwrap();
            let mut gui = GuiState::new();
            gui.view = SidebarView::Language;
            let mut buf = vec![0u32; w * h];
            render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
            for label in ["Language & Region", "Samples", "Date"] {
                let id = crate::l10n::ui_id(label);
                if sex_l10n::Strings::system(tag).has_local(&id) {
                    assert_ne!(crate::l10n::ui(label), label, "{tag}: {label} stayed English");
                }
            }
            assert_ne!(crate::l10n::ui("Language & Region"), "Language & Region", "{tag}");
            dump(&format!("tatami-language-{tag}"), &buf, w, h);
        }
        crate::l10n::set_ui(crate::l10n::ENGLISH);
    }

    #[test]
    fn setup_buttons_never_overlap() {
        let mut g = Glyphs::new();
        let mut gui = GuiState::new();
        for w in (300..1300).step_by(25) {
            let h = 560;
            let mut buf = vec![0u32; w * h];
            let mut s = Setup::new();
            for _ in 0..4 {
                render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
                let hits: Vec<_> = gui.hits[..gui.hit_count].iter().flatten()
                    .filter(|x| matches!(x.action, UiAction::SetupSkip | UiAction::SetupBack | UiAction::SetupNext)).copied().collect();
                for (i, a) in hits.iter().enumerate() {
                    for b in &hits[i + 1..] {
                        let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                        assert!(apart, "w={w} step={:?}: {:?} overlaps {:?}", s.step, a.action, b.action);
                    }
                }
                let _ = s.next();
            }
        }
    }

    #[test]
    fn languages_page_offers_every_pack_and_ticks_grafted_ones() {
        let m = Model::new(Config::new());
        let mut g = Glyphs::new();
        let mut gui = GuiState::new();
        gui.view = SidebarView::Languages;
        gui.languages.loaded = true;
        let ko = sex_langpacks::languages().position(|l| l.locale == "ko").unwrap();
        gui.languages.grafted[ko] = true;
        gui.languages.set_status(b"Korean grafted. Apps check it from the next document you open.", false);
        gui.languages.suggested = sex_langpacks::suggested_for_zone("Europe/London");
        let (w, h) = (1280, 900);
        let mut buf = vec![0u32; w * h];
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        dump("languages", &buf, w, h);
        let has = |gui: &GuiState, a: UiAction| gui.hits[..gui.hit_count].iter().flatten().any(|r| r.action == a);
        // Spanish (a pack) toggles; English (built in) and Japanese (no list) do not.
        let es = sex_langpacks::languages().position(|l| l.locale == "es").unwrap();
        let ja = sex_langpacks::languages().position(|l| l.locale == "ja").unwrap();
        assert!(has(&gui, UiAction::ToggleLanguage(es as u8)));
        assert!(!has(&gui, UiAction::ToggleLanguage(0)));
        assert!(!has(&gui, UiAction::ToggleLanguage(ja as u8)));
        let ime_seen = (0..60).any(|step| { gui.scroll_y = step * 120; render_gui(&mut buf, w, h, &mut g, &mut gui, &m); has(&gui, UiAction::OpenInputMethod(ja as u8)) });
        assert!(ime_seen, "Japanese opens its input method");
        gui.scroll_y = 0;
        // Every row is reachable by scrolling, and the hit table never overflows.
        let mut seen = std::collections::BTreeSet::new();
        for step in 0..60 {
            gui.scroll_y = step * 120;
            render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
            for r in gui.hits[..gui.hit_count].iter().flatten() {
                if let UiAction::ToggleLanguage(n) = r.action { seen.insert(n); }
            }
            if step == 4 { dump("languages-scrolled", &buf, w, h); }
        }
        let packs = sex_langpacks::languages().filter(|l| matches!(l.source, sex_langpacks::Source::Pack(_))).count();
        assert_eq!(seen.len(), packs);
        // Every suggestion names a zone Settings offers.
        for z in sex_config::ZONES.iter() {
            if let Some(l) = sex_langpacks::suggested_for_zone(z) { assert!(sex_langpacks::find(l).is_some(), "{z}"); }
        }
        // Suggested is a mark, never a graft.
        let gb = sex_langpacks::languages().position(|l| l.locale == "en-gb").unwrap();
        assert!(!gui.languages.grafted[gb]);
    }

    #[test]
    fn keychain_card_has_every_field_and_prune_and_never_draws_the_key() {
        let m = Model::new(Config::new());
        let mut g = Glyphs::new();
        let mut gui = GuiState::new();
        gui.account.loaded = true;
        gui.view = SidebarView::Accounts;
        gui.keychain.available = true;
        gui.keychain.count = 1;
        gui.keychain.rows[0].name.set(b"nexusmods.com");
        gui.keychain.rows[0].kind.set(b"api_key");
        gui.keychain.rows[0].sites.set(b"api.nexusmods.com");
        let (w, h) = (1280, 2400);
        let mut buf = vec![0u32; w * h];
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        let has = |gui: &GuiState, a: UiAction| gui.hits[..gui.hit_count].iter().flatten().any(|r| r.action == a);
        for f in [KeyField::Name, KeyField::Sites, KeyField::Apps, KeyField::Value] { assert!(has(&gui, UiAction::KeychainFocus(f)), "{f:?}"); }
        assert!(has(&gui, UiAction::KeychainPrune(0)));
        assert!(has(&gui, UiAction::KeychainKind));
        // Add is offered only once the form holds a whole entry.
        assert!(!has(&gui, UiAction::KeychainAdd));
        let k = &mut gui.keychain;
        k.focus = Some(KeyField::Name); for c in b"bad name!" { k.type_char(*c); }
        assert_eq!(k.name.bytes(), b"badname");
        k.focus = Some(KeyField::Sites); for c in b"*.com" { k.type_char(*c); }
        k.focus = Some(KeyField::Value); for c in b"v\x07al" { k.type_char(*c); }
        assert_eq!(k.value.bytes(), b"val");
        assert!(!k.ready(), "*.com is too broad");
        k.sites.set(b"api.example.com, *.example.org");
        assert!(k.ready());
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        assert!(has(&gui, UiAction::KeychainAdd));
        gui.keychain.clear_form();
        assert_eq!(gui.keychain.value.b, [0u8; 512]);
    }

    #[test]
    fn backup_dates_and_typed_phrases() {
        let mut t = [0u8; 24];
        let n = civil_text(1_795_000_000, &mut t);
        assert_eq!(&t[..n], b"2026-11-18 11:06 UTC");
        let (w, known, total) = restore_words(b"legal winner  zzz thank");
        assert_eq!((known, total), (3, 4));
        assert_eq!(leeloo_trousseau::word(w[1]), "winner");
    }
    /// Host timing of full Tatami page renders in English (run with --release --ignored).
    #[test]
    #[ignore]
    fn bench_english_pages() {
        let (w, h) = (1280, 800);
        let m = Model::new(Config::new());
        let mut gui = GuiState::new();
        let mut g = Glyphs::new();
        let mut buf = vec![0u32; w * h];
        for item in SIDEBAR_ITEMS.iter() { gui.view = item.view; render_gui(&mut buf, w, h, &mut g, &mut gui, &m); }
        let rounds = 30;
        let t = std::time::Instant::now();
        for _ in 0..rounds {
            for item in SIDEBAR_ITEMS.iter() { gui.view = item.view; gui.scroll_y = 0; render_gui(&mut buf, w, h, &mut g, &mut gui, &m); }
        }
        let n = rounds * SIDEBAR_ITEMS.len();
        std::println!("BENCH frames={} us_per_frame={:.1}", n, t.elapsed().as_secs_f64() * 1e6 / n as f64);
    }

    #[test]
    fn snapshot_every_page() {
        let (w, h) = (1280, 800);
        let m = Model::new(Config::new());
        let mut gui = GuiState::new();
        let mut g = Glyphs::new();
        let mut buf = vec![0u32; w * h];
        for (i, item) in SIDEBAR_ITEMS.iter().enumerate() {
            gui.view = item.view;
            gui.scroll_y = 0;
            render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
            dump(&format!("page{:02}", i), &buf, w, h);
        }
        // Users & Accounts with an account that has a name, a picture and a password.
        gui.account.exists = true;
        gui.account.loaded = true;
        gui.account.name[..7].copy_from_slice(b"Andreas");
        gui.account.name_len = 7;
        gui.account.picture = Picture { colour: 1, lips: true };
        gui.account.password_set = true;
        gui.view = SidebarView::Accounts;
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        dump("accounts-named", &buf, w, h);
        gui.account.backup = Some(sex_config::trousseau::State { key: true, confirmed: false, sealed: 1_795_000_000 });
        gui.account.phrase = Some(core::array::from_fn(|i| (i as u16) * 85));
        for c in b"legal winner thank year wave" { gui.account.restore_char(*c); }
        gui.account.backup_note = b"Saved on this computer (trousseau.ltr). Leeloo Passport is not reachable.";
        gui.account.backup_note_bad = true;
        gui.scroll_y = 0;
        let tall = 1400;
        let mut big = vec![0u32; w * tall];
        render_gui(&mut big, w, tall, &mut g, &mut gui, &m);
        dump("accounts-backup", &big, w, tall);
        gui.keychain.available = true;
        gui.keychain.count = 2;
        for (row, (n, k, sites, apps)) in gui.keychain.rows.iter_mut().zip([("nexusmods.com", "api_key", "api.nexusmods.com", "sexport"), ("GITHUB_TOKEN", "token", "github.com, *.github.com", "sexport, vegavis")]) {
            row.name.set(n.as_bytes()); row.kind.set(k.as_bytes()); row.sites.set(sites.as_bytes()); row.apps.set(apps.as_bytes());
        }
        gui.keychain.uses[0].set(b"2026-12-04 14:02 UTC   sexport used nexusmods.com");
        gui.keychain.uses_n = 1;
        gui.keychain.focus = Some(KeyField::Value);
        for c in b"thunder.example" { gui.keychain.focus = Some(KeyField::Name); gui.keychain.type_char(*c); }
        for c in b"api.example.com" { gui.keychain.focus = Some(KeyField::Sites); gui.keychain.type_char(*c); }
        for c in b"sexport" { gui.keychain.focus = Some(KeyField::Apps); gui.keychain.type_char(*c); }
        for c in b"s3cr3t-key" { gui.keychain.focus = Some(KeyField::Value); gui.keychain.type_char(*c); }
        gui.keychain.note = b"Added. Only the apps and sites listed can use it.";
        let taller = 2000;
        let mut big = vec![0u32; w * taller];
        render_gui(&mut big, w, taller, &mut g, &mut gui, &m);
        dump("accounts-keychain", &big, w, taller);
        gui.keychain = KeychainState::new();
        gui.account = AccountState::new();
        gui.view = SidebarView::Apps;
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        gui.open_menu(id::OPEN_PAGE, 0);
        render_gui(&mut buf, w, h, &mut g, &mut gui, &m);
        dump("menu", &buf, w, h);
        gui.menu = None;
        let mut s = Setup::new();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup0-language", &buf, w, h);
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup0-language-missing", &buf, w, h);
        for tag in ["ja", "he", "ka", "uk"] {
            let mut t = Setup::new();
            t.pick(sex_l10n::LANGUAGES.iter().position(|l| l.tag == tag).unwrap());
            render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &t, b"");
            dump(&format!("setup0-language-{tag}"), &buf, w, h);
            t.next();
            render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &t, b"");
            dump(&format!("setup1-keyboard-{tag}"), &buf, w, h);
        }
        s.pick(sex_l10n::LANGUAGES.iter().position(|l| l.tag == "de").unwrap());
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup1-welcome", &buf, w, h);
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup2-zone", &buf, w, h);
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup3-account-empty", &buf, w, h);
        for c in b"Andreas" { s.typed(*c); }
        s.enter();
        for c in b"secret" { s.typed(*c); }
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup3-account", &buf, w, h);
        for c in b"secrex" { s.typed(*c); }
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup3-mismatch", &buf, w, h);
        for c in b"secret" { s.typed(*c); }
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup4-idle", &buf, w, h);
        s.next();
        render_setup_gui(&mut buf, w, h, &mut g, &mut gui, &s, b"");
        dump("setup5-done", &buf, w, h);
        let mut cfg = Config::new();
        let _ = cfg.set(id::SETUP_LATER, 1);
        let later = Model::new(cfg);
        gui.view = SidebarView::Appearance;
        render_gui(&mut buf, w, h, &mut g, &mut gui, &later);
        assert!(gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == UiAction::ResumeSetup));
        dump("setup-later-banner", &buf, w, h);
        // A short window: the sidebar still fits every pane.
        let (sw, sh) = (900, 520);
        gui.view = SidebarView::Trackpad;
        render_gui(&mut buf[..sw * sh], sw, sh, &mut g, &mut gui, &m);
        dump("short", &buf[..sw * sh], sw, sh);
    }
}
