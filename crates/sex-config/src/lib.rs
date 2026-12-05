// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! sex-config: the typed settings every part of SexOS shares.
//!
//! One schema, [`KEYS`], names every setting: its stable number, its TOML name, its
//! kind, its range and its default. A [`Config`] holds one value per key, always
//! valid: a value outside its key's range is refused, never clamped behind the
//! writer's back. Files keeps the one live `Config` and its text form on disk
//! (`/system/settings.toml`); Settings changes it, the Shell and other servers ask
//! Files for changes with a generation number (see `sex_pdx::config`).
//!
//! Key numbers are append-only: a number is never reused or renumbered, and a
//! choice list only grows at its end, so a number or index written by an older
//! system still means the same thing. The file stores names, not numbers.
//!
//! The text format is a small TOML subset: `[section]` headers, `name = value`
//! lines, `#` comments, and values that are `true`/`false`, integers or
//! double-quoted strings. Unknown names and bad values are skipped and counted, so
//! a file written by a newer system or edited by hand never stops the machine.
#![cfg_attr(not(test), no_std)]

pub mod wire;
pub mod secret;
pub mod account;
pub mod trousseau;
pub mod keychain;

/// What values a key takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bool,
    /// An integer in `min..=max`.
    Int { min: i32, max: i32 },
    /// An index into a list of names; the file holds the name.
    Choice(&'static [&'static str]),
    /// `0xRRGGBB`; the file holds `"#rrggbb"`.
    Color,
    /// Some of a list of names (at most 31), one bit each by place; the file holds
    /// `["name", ...]`. Names a newer system added are skipped when read.
    Set(&'static [&'static str]),
}

/// One setting.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    /// Stable number, used on the wire. Never reused.
    pub id: u16,
    /// `section.name`, used in the file.
    pub name: &'static str,
    /// Words for people (Settings shows them).
    pub label: &'static str,
    pub kind: Kind,
    pub default: i32,
}

impl Key {
    pub fn section(&self) -> &'static str { self.name.rsplit_once('.').map_or("", |(s, _)| s) }
    pub fn short(&self) -> &'static str { self.name.rsplit_once('.').map_or(self.name, |(_, n)| n) }
    /// True when `value` is one this key can hold.
    pub fn accepts(&self, value: i32) -> bool {
        match self.kind {
            Kind::Bool => value == 0 || value == 1,
            Kind::Int { min, max } => (min..=max).contains(&value),
            Kind::Choice(names) => value >= 0 && (value as usize) < names.len(),
            Kind::Color => (0..=0xFF_FFFF).contains(&value),
            Kind::Set(names) => value >= 0 && (value as i64) < 1i64 << names.len(),
        }
    }
}

/// Wallpapers, in `sex_pdx::desktop_look::WALLPAPERS` order.
pub const WALLPAPERS: &[&str] = &["sexos", "dusk", "forest", "ocean", "slate", "midnight"];
/// Keyboard layouts, by `sex_keymap` name (stored by name, so append only).
pub const LAYOUTS: &[&str] = &[
    "us", "us-intl", "gb", "de", "fr", "es", "it", "pt", "se", "fi", "no", "dk", "us-dvorak", "us-colemak", "zh-pinyin", "ru",
    "ua", "pl", "tr", "gr", "il", "ge", "ko-2set", "vi-telex",
];
/// Languages SexOS speaks, as BCP 47 tags: the same list, in the same order, as
/// `sex_l10n::TAGS` (its tests check). Append only.
pub const LANGUAGES: &[&str] = &[
    "en", "es", "pt-BR", "fr", "de", "it", "sh-Latn", "sh-Cyrl", "ru", "ka", "el", "he", "pl", "tr", "ja", "vi", "zh-Hans-CN", "zh-Hant-TW", "ko", "uk",
];
/// The keyboard each language types with, in [`LANGUAGES`] order: the first of the
/// language's keyboards (`sex_l10n::Language::keyboards`) that [`LAYOUTS`] has. The Shell
/// puts it in the Super+Ctrl+Space cycle right after the person's own layout.
pub const LANGUAGE_KEYBOARDS: &[&str] = &[
    "us", "es", "pt", "fr", "de", "it", "us", "us", "ru", "ge", "gr", "il", "pl", "tr", "us", "vi-telex", "zh-pinyin", "us", "ko-2set", "ua",
];
/// `locale.formats`: "same" (follow the language) then every language. Append only.
pub const FORMATS: &[&str] = &[
    "same", "en", "es", "pt-BR", "fr", "de", "it", "sh-Latn", "sh-Cyrl", "ru", "ka", "el", "he", "pl", "tr", "ja", "vi", "zh-Hans-CN", "zh-Hant-TW", "ko", "uk",
];
/// Time zones by IANA name. Append-only; `sex-time` holds their rules.
pub const ZONES: &[&str] = &[
    "UTC",
    "Europe/London", "Europe/Dublin", "Europe/Lisbon", "Europe/Paris", "Europe/Berlin",
    "Europe/Madrid", "Europe/Rome", "Europe/Amsterdam", "Europe/Stockholm", "Europe/Oslo",
    "Europe/Copenhagen", "Europe/Helsinki", "Europe/Warsaw", "Europe/Prague", "Europe/Vienna",
    "Europe/Zurich", "Europe/Athens", "Europe/Istanbul", "Europe/Kyiv", "Europe/Moscow",
    "America/New_York", "America/Chicago", "America/Denver", "America/Phoenix",
    "America/Los_Angeles", "America/Anchorage", "Pacific/Honolulu", "America/Toronto",
    "America/Vancouver", "America/Mexico_City", "America/Sao_Paulo", "America/Buenos_Aires",
    "America/Bogota", "America/Santiago",
    "Asia/Tokyo", "Asia/Seoul", "Asia/Shanghai", "Asia/Hong_Kong", "Asia/Taipei",
    "Asia/Singapore", "Asia/Kolkata", "Asia/Dubai", "Asia/Bangkok", "Asia/Jakarta",
    "Asia/Manila", "Asia/Karachi", "Asia/Tehran", "Asia/Jerusalem",
    "Africa/Cairo", "Africa/Johannesburg", "Africa/Lagos", "Africa/Nairobi",
    "Australia/Sydney", "Australia/Melbourne", "Australia/Brisbane", "Australia/Perth",
    "Australia/Adelaide", "Pacific/Auckland",
    // The usual zones of the languages SexOS speaks (sex-l10n).
    "Europe/Belgrade", "Asia/Tbilisi", "Asia/Ho_Chi_Minh",
];

/// Stable key numbers.
pub mod id {
    pub const ACCENT: u16 = 1;
    pub const WALLPAPER: u16 = 2;
    pub const NIGHT_LIGHT: u16 = 3;
    pub const ANIMATIONS: u16 = 4;
    pub const SCALE: u16 = 5;
    pub const LAYOUT: u16 = 6;
    pub const REPEAT_DELAY: u16 = 7;
    pub const REPEAT_RATE: u16 = 8;
    pub const CAPS_AS_CTRL: u16 = 9;
    pub const VOLUME: u16 = 10;
    pub const ZONE: u16 = 11;
    pub const NTP: u16 = 12;
    pub const HOUR24: u16 = 13;
    pub const DIM_AFTER: u16 = 14;
    pub const LOCK_AFTER: u16 = 15;
    pub const BLANK_AFTER: u16 = 16;
    pub const LOCK_ON_IDLE: u16 = 17;
    pub const SETUP_DONE: u16 = 18;
    pub const OPEN_PDF: u16 = 19;
    pub const OPEN_IMAGE: u16 = 20;
    pub const OPEN_VIDEO: u16 = 21;
    pub const OPEN_AUDIO: u16 = 22;
    pub const OPEN_PAGE: u16 = 23;
    pub const THEME: u16 = 24;
    pub const CORNER_TOP_LEFT: u16 = 25;
    pub const CORNER_TOP_RIGHT: u16 = 26;
    pub const CORNER_BOTTOM_LEFT: u16 = 27;
    pub const CORNER_BOTTOM_RIGHT: u16 = 28;
    pub const FIRST_RUN_NETWORK: u16 = 29;
    pub const FIRST_RUN_MICROPHONE: u16 = 30;
    pub const WIDGETS: u16 = 31;
    pub const WEATHER: u16 = 32;
    pub const STARTUP: u16 = 33;
    pub const SHORTCUT_LAUNCHER: u16 = 34;
    pub const SHORTCUT_TERMINAL: u16 = 35;
    pub const SHORTCUT_OVERVIEW: u16 = 36;
    pub const SHORTCUT_NOTIFICATIONS: u16 = 37;
    pub const SHORTCUT_LOCK: u16 = 38;
    pub const SHORTCUT_CLOSE: u16 = 39;
    pub const NOTIFY_HIDDEN: u16 = 40;
    pub const MAGNIFIER_ZOOM: u16 = 41;
    pub const COLOUR_FILTER: u16 = 42;
    pub const STICKY_KEYS: u16 = 43;
    pub const SLOW_KEYS: u16 = 44;
    pub const BOUNCE_KEYS: u16 = 45;
    pub const SCREEN_READER: u16 = 46;
    pub const REDUCE_TRANSPARENCY: u16 = 47;
    pub const CLOSE_KEEP: u16 = 48;
    pub const CLOSE_QUIT: u16 = 49;
    pub const AUTOCORRECT: u16 = 50;
    pub const SPELLCHECK: u16 = 51;
    pub const INLINE_PREDICT: u16 = 52;
    pub const BLUETOOTH: u16 = 53;
    pub const TRACKPAD_SPEED: u16 = 54;
    pub const TRACKPAD_ACCEL: u16 = 55;
    pub const SCROLL_SPEED: u16 = 56;
    pub const NATURAL_SCROLL: u16 = 57;
    pub const TAP_TO_CLICK: u16 = 58;
    pub const GESTURES: u16 = 59;
    pub const MOUSE_SPEED: u16 = 60;
    /// Setup was put off ("Set Up Later"): Tatami shows a "Finish setting up" banner.
    pub const SETUP_LATER: u16 = 61;
    /// The language of menus, messages and apps (a `sex_l10n` tag; see [`super::LANGUAGES`]).
    pub const LANGUAGE: u16 = 62;
    /// How dates, times and numbers are written: "same" as the language, or another
    /// language's conventions (English menus with German dates).
    pub const FORMATS: u16 = 63;
    /// How windows are arranged: tiled automatically (Hyprland-style) or placed freely.
    pub const ARRANGE: u16 = 64;
    /// The tiling layout a workspace uses for its windows.
    pub const TILE_LAYOUT: u16 = 65;
}

/// Programs (program store names) the Shell may start at login and whose
/// notifications the person may hide: one bit each in `startup.programs` and
/// `notifications.hidden`. Append-only, at most 31.
pub const PROGRAMS: &[&str] = &[
    "jot", "loom", "mesh", "abacus", "gaze", "qupid", "vellum", "date", "quil", "gossip", "chastity",
    "tether", "tailor", "swingers", "tatami", "sexshop", "kaleidoscope", "flash", "aftercare",
];
/// The place of a program store name in [`PROGRAMS`].
pub fn program_index(name: &[u8]) -> Option<usize> { PROGRAMS.iter().position(|p| p.as_bytes() == name) }

/// The key a Shell shortcut (Super and the key) takes: its own key, none, or one of
/// these. The Shell's `shortcuts.rs` maps the names to key codes. Append-only.
pub const SHORTCUT_KEYS: &[&str] = &[
    "default", "none", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
    "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "enter", "escape",
];

/// What a hot corner does (the Shell's `hot_corners::ACTIONS`). Append-only.
pub const CORNER_ACTIONS: &[&str] = &["none", "overview", "launcher", "notifications", "lock"];

/// Themes, in `sex_theme::Mode` setting order. Append-only.
/// `desktop.arrange`: tile every window, or leave windows where they are put.
pub const ARRANGE: &[&str] = &["automatic", "free"];
/// `desktop.tile_layout`, in `wm::Tiling::chosen` order. Append only.
pub const TILE_LAYOUTS: &[&str] = &["dwindle", "master", "grid"];
pub const THEMES: &[&str] = &["Light", "Dark", "High contrast"];

/// The answer a program's first-run question gets without asking (`sex_pdx::package`
/// grants): ask the person, no, or yes. Files applies it to a run; nothing is recorded,
/// so going back to "ask" asks again. Append-only.
pub const FIRST_RUN: &[&str] = &["ask", "no", "yes"];

/// Colour filters, in `sex_pdx::access_view` order. Append-only.
pub const COLOUR_FILTERS: &[&str] = &["Off", "High contrast", "Inverted", "Grayscale", "Red-green aid", "Blue-yellow aid"];

/// Programs that open each kind of file, the default first. Append-only.
pub const PDF_PROGRAMS: &[&str] = &["vellum", "kaleidoscope"];
pub const IMAGE_PROGRAMS: &[&str] = &["gaze", "kaleidoscope"];
pub const VIDEO_PROGRAMS: &[&str] = &["qupid"];
pub const AUDIO_PROGRAMS: &[&str] = &["qupid"];
pub const PAGE_PROGRAMS: &[&str] = &["kaleidoscope"];

/// The `open.*` setting for a file name, by its extension.
pub fn kind_of(name: &[u8]) -> Option<u16> {
    let dot = name.iter().rposition(|b| *b == b'.')?;
    let ext = &name[dot + 1..];
    let is = |list: &[&str]| list.iter().any(|e| e.as_bytes().eq_ignore_ascii_case(ext));
    Some(if is(&["pdf"]) { id::OPEN_PDF }
        else if is(&["png", "jpg", "jpeg", "gif", "webp", "bmp"]) { id::OPEN_IMAGE }
        else if is(&["mp4", "mkv", "webm", "mov", "avi", "m4v"]) { id::OPEN_VIDEO }
        else if is(&["mp3", "ogg", "opus", "flac", "wav", "m4a", "aac"]) { id::OPEN_AUDIO }
        else if is(&["html", "htm", "svg"]) { id::OPEN_PAGE }
        else { return None })
}

impl Config {
    /// The program the person chose for this file name, if its kind has one.
    pub fn program_for(&self, name: &[u8]) -> Option<&'static str> {
        let k = key(kind_of(name)?)?;
        match k.kind { Kind::Choice(names) => names.get(self.value(k.id) as usize).copied(), _ => None }
    }
    /// The name of choice `id`'s value (`locale.language` gives "de"), None for other kinds.
    pub fn choice(&self, id: u16) -> Option<&'static str> {
        match key(id)?.kind { Kind::Choice(names) => names.get(self.value(id) as usize).copied(), _ => None }
    }
    /// The language tag of menus and messages (`locale.language`).
    pub fn language(&self) -> &'static str { self.choice(id::LANGUAGE).unwrap_or("en") }
    /// The language whose conventions write dates, times and numbers: `locale.formats`,
    /// or the language itself when that is "same".
    pub fn formats_language(&self) -> &'static str {
        match self.choice(id::FORMATS) { Some("same") | None => self.language(), Some(t) => t }
    }
    /// True when the set `id` holds item `index` (false for any other kind of key).
    pub fn holds(&self, id: u16, index: usize) -> bool {
        matches!(key(id).map(|k| k.kind), Some(Kind::Set(_))) && index < 31 && self.value(id) >> index & 1 == 1
    }
}

const fn int(min: i32, max: i32) -> Kind { Kind::Int { min, max } }

/// Every setting, in the order Settings and the file show them. Keys of one
/// section stay together. Idle times default to never: first-start setup offers
/// times, so a machine nobody set up (or a test run) never dims on its own.
pub const KEYS: &[Key] = &[
    Key { id: id::ACCENT, name: "appearance.accent", label: "Accent colour", kind: Kind::Color, default: 0xD6336C },
    Key { id: id::ANIMATIONS, name: "appearance.animations", label: "Animations", kind: Kind::Bool, default: 1 },
    Key { id: id::THEME, name: "appearance.theme", label: "Theme", kind: Kind::Choice(THEMES), default: 0 },
    Key { id: id::WALLPAPER, name: "desktop.wallpaper", label: "Wallpaper", kind: Kind::Choice(WALLPAPERS), default: 0 },
    Key { id: id::NIGHT_LIGHT, name: "desktop.night_light", label: "Night light (0 off to 3 warmest)", kind: int(0, 3), default: 0 },
    // Was `desktop.corner_top_left` (default overview) until 2026-11-29: renamed so a file
    // written then, which holds "overview", falls back to the new default, none (the
    // SilkBar logo sits in that corner; reaching for it opened the overview on the x17).
    Key { id: id::CORNER_TOP_LEFT, name: "desktop.corner_logo", label: "Top-left corner", kind: Kind::Choice(CORNER_ACTIONS), default: 0 },
    Key { id: id::CORNER_TOP_RIGHT, name: "desktop.corner_top_right", label: "Top-right corner", kind: Kind::Choice(CORNER_ACTIONS), default: 0 },
    Key { id: id::CORNER_BOTTOM_LEFT, name: "desktop.corner_bottom_left", label: "Bottom-left corner", kind: Kind::Choice(CORNER_ACTIONS), default: 0 },
    Key { id: id::CORNER_BOTTOM_RIGHT, name: "desktop.corner_bottom_right", label: "Bottom-right corner", kind: Kind::Choice(CORNER_ACTIONS), default: 0 },
    Key { id: id::WIDGETS, name: "desktop.widgets", label: "Clock, weather and system widgets on the desktop", kind: Kind::Bool, default: 0 },
    Key { id: id::WEATHER, name: "desktop.weather", label: "Weather widget (asks Open-Meteo about your clock's city)", kind: Kind::Bool, default: 1 },
    Key { id: id::ARRANGE, name: "desktop.arrange", label: "Arrange windows", kind: Kind::Choice(ARRANGE), default: 0 },
    Key { id: id::TILE_LAYOUT, name: "desktop.tile_layout", label: "Tiling layout", kind: Kind::Choice(TILE_LAYOUTS), default: 0 },
    Key { id: id::SCALE, name: "display.scale", label: "Scale (0 automatic)", kind: int(0, 3), default: 0 },
    Key { id: id::LAYOUT, name: "keyboard.layout", label: "Keyboard layout", kind: Kind::Choice(LAYOUTS), default: 0 },
    Key { id: id::REPEAT_DELAY, name: "keyboard.repeat_delay_ms", label: "Repeat delay (ms)", kind: int(150, 1000), default: 400 },
    Key { id: id::REPEAT_RATE, name: "keyboard.repeat_rate", label: "Repeat rate (per second)", kind: int(2, 60), default: 25 },
    Key { id: id::CAPS_AS_CTRL, name: "keyboard.caps_as_ctrl", label: "Caps Lock is Ctrl", kind: Kind::Bool, default: 0 },
    Key { id: id::AUTOCORRECT, name: "keyboard.autocorrect", label: "Auto-correct spelling on Space", kind: Kind::Bool, default: 1 },
    Key { id: id::SPELLCHECK, name: "keyboard.spellcheck", label: "Check spelling as you type", kind: Kind::Bool, default: 1 },
    Key { id: id::INLINE_PREDICT, name: "keyboard.inline_predict", label: "Inline text prediction", kind: Kind::Bool, default: 1 },
    // Pointer: tenths of the shipped speed (10 as shipped); see `sex_pdx::pointer_settings`.
    Key { id: id::TRACKPAD_SPEED, name: "pointer.trackpad_speed", label: "Trackpad tracking speed", kind: int(1, 20), default: 10 },
    Key { id: id::TRACKPAD_ACCEL, name: "pointer.trackpad_accel", label: "Trackpad acceleration (0 off)", kind: int(0, 10), default: 5 },
    Key { id: id::SCROLL_SPEED, name: "pointer.scroll_speed", label: "Two-finger scrolling speed", kind: int(1, 20), default: 10 },
    Key { id: id::NATURAL_SCROLL, name: "pointer.natural_scroll", label: "Natural scrolling (content follows fingers)", kind: Kind::Bool, default: 1 },
    Key { id: id::TAP_TO_CLICK, name: "pointer.tap_to_click", label: "Tap to click", kind: Kind::Bool, default: 1 },
    Key { id: id::GESTURES, name: "pointer.gestures", label: "Three-finger swipes and pinch to zoom", kind: Kind::Bool, default: 1 },
    Key { id: id::MOUSE_SPEED, name: "pointer.mouse_speed", label: "Mouse tracking speed", kind: int(1, 20), default: 10 },
    Key { id: id::VOLUME, name: "sound.volume", label: "Volume (%)", kind: int(0, 100), default: 100 },
    Key { id: id::ZONE, name: "time.zone", label: "Time zone", kind: Kind::Choice(ZONES), default: 0 },
    Key { id: id::NTP, name: "time.network_time", label: "Set time from the network", kind: Kind::Bool, default: 1 },
    Key { id: id::HOUR24, name: "time.hour24", label: "24-hour clock", kind: Kind::Bool, default: 1 },
    Key { id: id::DIM_AFTER, name: "session.dim_after_min", label: "Dim after (minutes, 0 never)", kind: int(0, 120), default: 0 },
    Key { id: id::LOCK_AFTER, name: "session.lock_after_min", label: "Lock after (minutes, 0 never)", kind: int(0, 240), default: 0 },
    Key { id: id::BLANK_AFTER, name: "session.blank_after_min", label: "Screen off after (minutes, 0 never)", kind: int(0, 240), default: 0 },
    Key { id: id::LOCK_ON_IDLE, name: "session.lock_on_idle", label: "Lock when idle", kind: Kind::Bool, default: 1 },
    Key { id: id::CLOSE_KEEP, name: "session.close_keep", label: "Keep running in SilkBar mask", kind: int(0, i32::MAX), default: 0 },
    Key { id: id::CLOSE_QUIT, name: "session.close_quit", label: "Quit app on close mask", kind: int(0, i32::MAX), default: 0 },
    Key { id: id::MAGNIFIER_ZOOM, name: "accessibility.magnifier_zoom", label: "Magnifier zoom in quarters (4 off, 8 is 2x)", kind: int(4, 32), default: 4 },
    Key { id: id::COLOUR_FILTER, name: "accessibility.colour_filter", label: "Colour filter", kind: Kind::Choice(COLOUR_FILTERS), default: 0 },
    Key { id: id::STICKY_KEYS, name: "accessibility.sticky_keys", label: "Sticky keys", kind: Kind::Bool, default: 0 },
    Key { id: id::SLOW_KEYS, name: "accessibility.slow_keys", label: "Slow keys", kind: Kind::Bool, default: 0 },
    Key { id: id::BOUNCE_KEYS, name: "accessibility.bounce_keys", label: "Bounce keys", kind: Kind::Bool, default: 0 },
    Key { id: id::SCREEN_READER, name: "accessibility.screen_reader", label: "Screen reader (Whisper)", kind: Kind::Bool, default: 0 },
    Key { id: id::REDUCE_TRANSPARENCY, name: "accessibility.reduce_transparency", label: "Reduce transparency (opaque menus and panels)", kind: Kind::Bool, default: 0 },
    Key { id: id::SETUP_DONE, name: "setup.done", label: "First-start setup finished", kind: Kind::Bool, default: 0 },
    Key { id: id::SETUP_LATER, name: "setup.later", label: "Setup left to finish later", kind: Kind::Bool, default: 0 },
    Key { id: id::OPEN_PDF, name: "open.pdf", label: "Open PDF documents with", kind: Kind::Choice(PDF_PROGRAMS), default: 0 },
    Key { id: id::OPEN_IMAGE, name: "open.image", label: "Open pictures with", kind: Kind::Choice(IMAGE_PROGRAMS), default: 0 },
    Key { id: id::OPEN_VIDEO, name: "open.video", label: "Open videos with", kind: Kind::Choice(VIDEO_PROGRAMS), default: 0 },
    Key { id: id::OPEN_AUDIO, name: "open.audio", label: "Open music with", kind: Kind::Choice(AUDIO_PROGRAMS), default: 0 },
    Key { id: id::OPEN_PAGE, name: "open.page", label: "Open web pages with", kind: Kind::Choice(PAGE_PROGRAMS), default: 0 },
    Key { id: id::STARTUP, name: "startup.programs", label: "Start at login", kind: Kind::Set(PROGRAMS), default: 0 },
    Key { id: id::SHORTCUT_LAUNCHER, name: "shortcuts.launcher", label: "Launcher (Super+D)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::SHORTCUT_TERMINAL, name: "shortcuts.terminal", label: "Terminal (Super+Enter)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::SHORTCUT_OVERVIEW, name: "shortcuts.overview", label: "Overview (Super+W)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::SHORTCUT_NOTIFICATIONS, name: "shortcuts.notifications", label: "Notification history (Super+N)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::SHORTCUT_LOCK, name: "shortcuts.lock", label: "Lock the screen (Super+Esc)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::SHORTCUT_CLOSE, name: "shortcuts.close", label: "Close the window (Super+Q)", kind: Kind::Choice(SHORTCUT_KEYS), default: 0 },
    Key { id: id::NOTIFY_HIDDEN, name: "notifications.hidden", label: "Hide notifications", kind: Kind::Set(PROGRAMS), default: 0 },
    Key { id: id::FIRST_RUN_NETWORK, name: "privacy.network_first_run", label: "New programs asking for the network", kind: Kind::Choice(FIRST_RUN), default: 0 },
    Key { id: id::FIRST_RUN_MICROPHONE, name: "privacy.microphone_first_run", label: "New programs asking for the microphone", kind: Kind::Choice(FIRST_RUN), default: 0 },
    Key { id: id::BLUETOOTH, name: "bluetooth.on", label: "Bluetooth", kind: Kind::Bool, default: 1 },
    Key { id: id::LANGUAGE, name: "locale.language", label: "Language", kind: Kind::Choice(LANGUAGES), default: 0 },
    Key { id: id::FORMATS, name: "locale.formats", label: "Date, time and number formats", kind: Kind::Choice(FORMATS), default: 0 },
];
pub const COUNT: usize = KEYS.len();

/// The key with number `id`.
pub fn key(id: u16) -> Option<&'static Key> { KEYS.iter().find(|k| k.id == id) }
fn slot(id: u16) -> Option<usize> { KEYS.iter().position(|k| k.id == id) }
/// The key named `section.name`.
pub fn named(name: &str) -> Option<&'static Key> { KEYS.iter().find(|k| k.name == name) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetError { UnknownKey, OutOfRange }

/// One value per key, plus a generation that grows with every change.
#[derive(Clone, Debug)]
pub struct Config {
    values: [i32; COUNT],
    /// The generation at which each key last changed (0: never since start).
    changed: [u64; COUNT],
    generation: u64,
}

impl Default for Config { fn default() -> Self { Self::new() } }

/// What reading a file found besides the values it took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report { pub taken: u16, pub unknown: u16, pub invalid: u16 }

impl Config {
    pub const fn new() -> Self {
        let mut values = [0; COUNT];
        let mut i = 0;
        while i < COUNT { values[i] = KEYS[i].default; i += 1; }
        Config { values, changed: [0; COUNT], generation: 0 }
    }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn get(&self, id: u16) -> Option<i32> { slot(id).map(|i| self.values[i]) }
    /// The value, or the key's default for an unknown number (never panics).
    pub fn value(&self, id: u16) -> i32 { self.get(id).or(key(id).map(|k| k.default)).unwrap_or(0) }
    pub fn flag(&self, id: u16) -> bool { self.value(id) != 0 }
    /// Sets one value. `Ok(true)` when it changed (and the generation grew).
    pub fn set(&mut self, id: u16, value: i32) -> Result<bool, SetError> {
        let i = slot(id).ok_or(SetError::UnknownKey)?;
        if !KEYS[i].accepts(value) { return Err(SetError::OutOfRange); }
        if self.values[i] == value { return Ok(false); }
        self.values[i] = value;
        self.generation += 1;
        self.changed[i] = self.generation;
        Ok(true)
    }
    /// The first key, in schema order after `after` (an id, 0 for the start), that
    /// changed after generation `since`. Watchers walk the changes with this.
    pub fn changed_since(&self, since: u64, after: u16) -> Option<(u16, i32)> {
        let start = if after == 0 { 0 } else { slot(after)? + 1 };
        (start..COUNT).find(|&i| self.changed[i] > since).map(|i| (KEYS[i].id, self.values[i]))
    }

    /// Reads settings text over the current values. Lines it cannot use are counted
    /// and skipped. Each value taken counts as a change.
    pub fn read(&mut self, text: &[u8]) -> Report {
        let mut report = Report::default();
        let mut section: &[u8] = b"";
        for raw in text.split(|b| *b == b'\n') {
            let line = trim(strip_comment(raw));
            if line.is_empty() { continue; }
            if line[0] == b'[' {
                section = if line.last() == Some(&b']') { trim(&line[1..line.len() - 1]) } else { b"" };
                continue;
            }
            let Some(eq) = line.iter().position(|b| *b == b'=') else { report.invalid += 1; continue };
            let (name, value) = (trim(&line[..eq]), trim(&line[eq + 1..]));
            let Some(k) = KEYS.iter().find(|k| k.section().as_bytes() == section && k.short().as_bytes() == name) else {
                report.unknown += 1;
                continue;
            };
            match parse_value(k, value).map(|v| self.set(k.id, v)) {
                Some(Ok(_)) => report.taken += 1,
                _ => report.invalid += 1,
            }
        }
        report
    }

    /// Writes the settings as text. Returns the bytes written, or None when `out` is
    /// too small (nothing useful is left in it then).
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = Writer { out, at: 0 };
        w.put(b"# SexOS settings. The Settings program writes this file.\n")?;
        w.put(b"# Unknown names and values out of range are skipped when it is read.\n")?;
        let mut section = "";
        for (i, k) in KEYS.iter().enumerate() {
            if k.section() != section {
                section = k.section();
                w.put(b"\n[")?; w.put(section.as_bytes())?; w.put(b"]\n")?;
            }
            w.put(k.short().as_bytes())?;
            w.put(b" = ")?;
            let v = self.values[i];
            match k.kind {
                Kind::Bool => w.put(if v != 0 { b"true" } else { b"false" })?,
                Kind::Int { .. } => w.int(v)?,
                Kind::Choice(names) => { w.put(b"\"")?; w.put(names[v as usize].as_bytes())?; w.put(b"\"")?; }
                Kind::Color => {
                    w.put(b"\"#")?;
                    for shift in [20, 16, 12, 8, 4, 0] { w.put(&[b"0123456789abcdef"[(v >> shift & 0xF) as usize]])?; }
                    w.put(b"\"")?;
                }
                Kind::Set(names) => {
                    w.put(b"[")?;
                    for (i, name) in names.iter().enumerate().filter(|(i, _)| v >> i & 1 == 1) {
                        if v & ((1 << i) - 1) != 0 { w.put(b", ")?; }
                        w.put(b"\"")?; w.put(name.as_bytes())?; w.put(b"\"")?;
                    }
                    w.put(b"]")?;
                }
            }
            w.put(b"\n")?;
        }
        Some(w.at)
    }
}

/// The value text means for key `k`, if it is one the key can hold.
pub fn parse_value(k: &Key, text: &[u8]) -> Option<i32> {
    let v = match k.kind {
        Kind::Bool => match text { b"true" => 1, b"false" => 0, _ => return None },
        Kind::Int { .. } => parse_int(text)?,
        Kind::Choice(names) => {
            let s = unquote(text)?;
            names.iter().position(|n| n.as_bytes().eq_ignore_ascii_case(s))? as i32
        }
        Kind::Color => {
            let s = unquote(text)?;
            let hex = s.strip_prefix(b"#")?;
            if hex.len() != 6 { return None; }
            let mut v = 0i32;
            for b in hex { v = v << 4 | (*b as char).to_digit(16)? as i32; }
            v
        }
        Kind::Set(names) => {
            let inner = trim(text.strip_prefix(b"[")?.strip_suffix(b"]")?);
            let mut v = 0i32;
            for item in inner.split(|b| *b == b',').map(trim).filter(|i| !i.is_empty()) {
                let s = unquote(item)?;
                if let Some(i) = names.iter().position(|n| n.as_bytes().eq_ignore_ascii_case(s)) { v |= 1 << i; }
            }
            v
        }
    };
    k.accepts(v).then_some(v)
}

fn parse_int(text: &[u8]) -> Option<i32> {
    let (neg, digits) = match text.first()? { b'-' => (true, &text[1..]), b'+' => (false, &text[1..]), _ => (false, text) };
    if digits.is_empty() || digits[0] == b'_' { return None; }
    let mut v: i64 = 0;
    for b in digits {
        match b {
            b'0'..=b'9' => v = v * 10 + (b - b'0') as i64,
            b'_' => continue,
            _ => return None,
        }
        if v > i32::MAX as i64 + 1 { return None; }
    }
    i32::try_from(if neg { -v } else { v }).ok()
}
fn unquote(text: &[u8]) -> Option<&[u8]> {
    let inner = text.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    (!inner.contains(&b'"') && !inner.contains(&b'\\')).then_some(inner)
}
/// Drops a `#` comment, unless the `#` is inside a string.
fn strip_comment(line: &[u8]) -> &[u8] {
    let mut quoted = false;
    for (i, b) in line.iter().enumerate() {
        match b { b'"' => quoted = !quoted, b'#' if !quoted => return &line[..i], _ => {} }
    }
    line
}
fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t' | b'\r', rest @ ..] = s { s = rest; }
    while let [rest @ .., b' ' | b'\t' | b'\r'] = s { s = rest; }
    s
}

struct Writer<'a> { out: &'a mut [u8], at: usize }
impl Writer<'_> {
    fn put(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.at.checked_add(bytes.len()).filter(|e| *e <= self.out.len())?;
        self.out[self.at..end].copy_from_slice(bytes);
        self.at = end;
        Some(())
    }
    fn int(&mut self, v: i32) -> Option<()> {
        let mut digits = [0u8; 11];
        let mut n = (v as i64).unsigned_abs();
        let mut i = digits.len();
        loop { i -= 1; digits[i] = b'0' + (n % 10) as u8; n /= 10; if n == 0 { break; } }
        if v < 0 { i -= 1; digits[i] = b'-'; }
        self.put(&digits[i..])
    }
}

/// The largest text `Config::write` makes, with room to spare.
pub const TEXT_MAX: usize = 4096;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_sound() {
        let mut ids: Vec<u16> = KEYS.iter().map(|k| k.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), COUNT, "key numbers are unique");
        for k in KEYS {
            assert!(k.id != 0, "0 means 'from the start' on the wire");
            assert!(k.accepts(k.default), "{} default in range", k.name);
            assert!(k.name.contains('.'), "{} has a section", k.name);
        }
        // Keys of one section stay together, so the file has each section once.
        let mut seen: Vec<&str> = Vec::new();
        for k in KEYS {
            if seen.last() != Some(&k.section()) {
                assert!(!seen.contains(&k.section()), "section {} split", k.section());
                seen.push(k.section());
            }
        }
        assert_eq!(WALLPAPERS.len(), 6);
    }

    #[test]
    fn defaults_round_trip() {
        let c = Config::new();
        let mut buf = [0u8; TEXT_MAX];
        let n = c.write(&mut buf).unwrap();
        let mut d = Config::new();
        let r = d.read(&buf[..n]);
        assert_eq!(r, Report { taken: COUNT as u16, unknown: 0, invalid: 0 });
        for k in KEYS { assert_eq!(d.get(k.id), c.get(k.id)); }
    }

    #[test]
    fn language_and_formats_round_trip_by_name() {
        let mut c = Config::new();
        c.set(id::LANGUAGE, LANGUAGES.iter().position(|l| *l == "zh-Hant-TW").unwrap() as i32).unwrap();
        c.set(id::FORMATS, FORMATS.iter().position(|l| *l == "de").unwrap() as i32).unwrap();
        let mut buf = [0u8; TEXT_MAX];
        let n = c.write(&mut buf).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.contains("language = \"zh-Hant-TW\""), "{text}");
        assert!(text.contains("formats = \"de\""), "{text}");
        assert!(n < TEXT_MAX - 512, "settings text {n} bytes leaves too little room");
        let mut d = Config::new();
        d.read(&buf[..n]);
        assert_eq!(d.choice(id::LANGUAGE), Some("zh-Hant-TW"));
    }

    #[test]
    fn changed_values_round_trip() {
        let mut c = Config::new();
        c.set(id::ACCENT, 0xA0B1C2).unwrap();
        c.set(id::WALLPAPER, 3).unwrap();
        c.set(id::ZONE, ZONES.iter().position(|z| *z == "Europe/Berlin").unwrap() as i32).unwrap();
        c.set(id::REPEAT_DELAY, 250).unwrap();
        c.set(id::HOUR24, 0).unwrap();
        let mut buf = [0u8; TEXT_MAX];
        let n = c.write(&mut buf).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.contains("accent = \"#a0b1c2\""), "{text}");
        assert!(text.contains("wallpaper = \"ocean\""));
        assert!(text.contains("zone = \"Europe/Berlin\""));
        assert!(text.contains("repeat_delay_ms = 250"));
        assert!(text.contains("hour24 = false"));
        let mut d = Config::new();
        d.read(text.as_bytes());
        for k in KEYS { assert_eq!(d.get(k.id), c.get(k.id), "{}", k.name); }
    }

    #[test]
    fn set_refuses_bad_values_and_counts_changes() {
        let mut c = Config::new();
        assert_eq!(c.set(id::NIGHT_LIGHT, 4), Err(SetError::OutOfRange));
        assert_eq!(c.set(id::WALLPAPER, -1), Err(SetError::OutOfRange));
        assert_eq!(c.set(999, 1), Err(SetError::UnknownKey));
        assert_eq!(c.generation(), 0);
        assert_eq!(c.set(id::VOLUME, 100), Ok(false), "same value is no change");
        assert_eq!(c.set(id::VOLUME, 30), Ok(true));
        assert_eq!(c.generation(), 1);
        assert_eq!(c.value(id::VOLUME), 30);
    }

    #[test]
    fn watchers_see_each_change_once() {
        let mut c = Config::new();
        let seen = c.generation();
        c.set(id::WALLPAPER, 1).unwrap();
        c.set(id::SCALE, 2).unwrap();
        c.set(id::WALLPAPER, 2).unwrap();
        let mut got = Vec::new();
        let mut after = 0;
        while let Some((k, v)) = c.changed_since(seen, after) { got.push((k, v)); after = k; }
        // Schema order, latest value, each key once.
        assert_eq!(got, vec![(id::WALLPAPER, 2), (id::SCALE, 2)]);
        let now = c.generation();
        assert_eq!(c.changed_since(now, 0), None);
        c.set(id::NTP, 0).unwrap();
        assert_eq!(c.changed_since(now, 0), Some((id::NTP, 0)));
    }

    #[test]
    fn hand_edited_files_are_forgiving() {
        let text = b"# mine\n[desktop]\nwallpaper = \"Forest\" # comment\nnight_light=9\nmystery = 1\n\n[keyboard]\n  repeat_rate = 3_0\nrepeat_delay_ms = \"x\"\n[future]\nthing = true\nnot a line\n[time]\nzone = \"Asia/Tokyo\"\nhour24 = false\n";
        let mut c = Config::new();
        let r = c.read(text);
        assert_eq!(r, Report { taken: 4, unknown: 2, invalid: 3 });
        assert_eq!(c.value(id::WALLPAPER), 2);
        assert_eq!(c.value(id::NIGHT_LIGHT), 0, "out of range keeps default");
        assert_eq!(c.value(id::REPEAT_RATE), 30);
        assert_eq!(ZONES[c.value(id::ZONE) as usize], "Asia/Tokyo");
        assert!(!c.flag(id::HOUR24));
    }

    #[test]
    fn small_buffer_fails_cleanly() {
        let c = Config::new();
        let mut small = [0u8; 64];
        assert_eq!(c.write(&mut small), None);
    }

    #[test]
    fn files_open_with_the_chosen_program() {
        let mut c = Config::new();
        assert_eq!(c.program_for(b"report.PDF"), Some("vellum"));
        assert_eq!(c.program_for(b"cat.jpeg"), Some("gaze"));
        assert_eq!(c.program_for(b"film.mkv"), Some("qupid"));
        assert_eq!(c.program_for(b"song.flac"), Some("qupid"));
        assert_eq!(c.program_for(b"index.html"), Some("kaleidoscope"));
        assert_eq!(c.program_for(b"notes"), None);
        assert_eq!(c.program_for(b"archive.tar.gz"), None);
        c.set(id::OPEN_PDF, 1).unwrap();
        assert_eq!(c.program_for(b"report.pdf"), Some("kaleidoscope"));
    }

    #[test]
    fn sets_round_trip_and_skip_unknown_names() {
        assert!(PROGRAMS.len() <= 31);
        let mut c = Config::new();
        let mut buf = [0u8; TEXT_MAX];
        let n = c.write(&mut buf).unwrap();
        assert!(core::str::from_utf8(&buf[..n]).unwrap().contains("[startup]\nprograms = []\n"));
        let mesh = program_index(b"mesh").unwrap();
        c.set(id::STARTUP, 1 | 1 << mesh).unwrap();
        c.set(id::NOTIFY_HIDDEN, 1 << program_index(b"abacus").unwrap()).unwrap();
        assert_eq!(c.set(id::STARTUP, 1 << PROGRAMS.len()), Err(SetError::OutOfRange));
        assert_eq!(c.set(id::STARTUP, -1), Err(SetError::OutOfRange));
        assert!(c.holds(id::STARTUP, mesh) && !c.holds(id::STARTUP, 1) && !c.holds(id::VOLUME, 0));
        let n = c.write(&mut buf).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(text.contains("programs = [\"jot\", \"mesh\"]"), "{text}");
        assert!(text.contains("[notifications]\nhidden = [\"abacus\"]"), "{text}");
        let mut d = Config::new();
        assert_eq!(d.read(text.as_bytes()).invalid, 0);
        for k in KEYS { assert_eq!(d.get(k.id), c.get(k.id), "{}", k.name); }
        // A newer system's names are skipped; a broken list is not taken.
        let mut e = Config::new();
        let r = e.read(b"[startup]\nprograms = [ \"Mesh\" , \"future\", ]\n[notifications]\nhidden = [jot]\n");
        assert_eq!(r, Report { taken: 1, unknown: 0, invalid: 1 });
        assert_eq!(e.value(id::STARTUP), 1 << mesh);
        // Everything chosen still fits the file.
        let mut full = Config::new();
        for k in KEYS {
            let v = match k.kind { Kind::Set(names) => (1 << names.len()) - 1, Kind::Choice(names) => (0..names.len()).max_by_key(|&i| names[i].len()).unwrap() as i32, _ => k.default };
            full.set(k.id, v).unwrap();
        }
        assert!(full.write(&mut buf).is_some());
    }

    #[test]
    fn ints_parse_strictly() {
        assert_eq!(parse_int(b"-5"), Some(-5));
        assert_eq!(parse_int(b"2147483647"), Some(i32::MAX));
        assert_eq!(parse_int(b"-2147483648"), Some(i32::MIN));
        assert_eq!(parse_int(b"2147483648"), None);
        assert_eq!(parse_int(b"99999999999999999999"), None);
        assert_eq!(parse_int(b""), None);
        assert_eq!(parse_int(b"1x"), None);
    }
}
