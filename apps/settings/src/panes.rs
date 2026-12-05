// SPDX-License-Identifier: GPL-3.0-only
//! Tatami's settings panes, macOS System Settings style: grouped cards of rows, each
//! row one real `sex-config` key with the control its kind calls for (switch,
//! draggable slider with captions, segmented picker or pop-up menu). Every control
//! saves through Files at once; nothing here is a picture of a setting.

use super::*;

/// The control a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ctl {
    /// A switch (`Kind::Bool`).
    Toggle,
    /// A draggable slider (`Kind::Int`) with captions at its ends.
    Slider(&'static str, &'static str, Fmt),
    /// A segmented picker (`Kind::Choice`) with these labels.
    Seg(&'static [&'static str]),
    /// A pop-up menu of the choice's names (`Kind::Choice`).
    Menu,
    /// One switch per item of a set (`Kind::Set`).
    Set,
}

/// How a slider's value reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Plain,
    Percent,
    Ms,
    PerSecond,
    /// Minutes, 0 is "Never".
    Minutes,
    /// Tenths of the shipped value, shown as a multiplier.
    Tenths,
    /// 0 is "Off".
    Level,
    /// Quarters, 4 is "Off".
    Zoom,
}

#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub key: u16,
    /// Empty: the key's own label.
    pub title: &'static str,
    pub sub: &'static str,
    pub ctl: Ctl,
}

#[derive(Clone, Copy, Debug)]
pub struct Group {
    pub title: &'static str,
    /// A line under the group, or empty.
    pub note: &'static str,
    pub rows: &'static [Row],
}

const fn row(key: u16, title: &'static str, sub: &'static str, ctl: Ctl) -> Row { Row { key, title, sub, ctl } }

/// Canonical curated system theme names exposed in Appearance.
pub const SYSTEM_THEME_NAMES: [&str; 5] = [
    "Noir",
    "Alabaster",
    "Nord",
    "Tokyo Night",
    "Rose Pine",
];

/// Canonical trackpad controls exposed in Trackpad & Mouse.
pub const TRACKPAD_FEATURES: [&str; 5] = [
    "Natural scrolling",
    "Inertial glide",
    "3-finger Space swipe",
    "Palm rejection",
    "Pointer speed",
];

pub const TRACKPAD: &[Group] = &[
    Group { title: "Trackpad", note: "Palm rejection stays active while typing on the built-in keyboard.", rows: &[
        row(id::TRACKPAD_SPEED, "Pointer speed", "How far the pointer moves for a slow stroke", Ctl::Slider("Slow", "Fast", Fmt::Tenths)),
        row(id::TRACKPAD_ACCEL, "Inertial glide & acceleration", "Quick strokes glide further; off moves at one speed", Ctl::Slider("Off", "More", Fmt::Level)),
        row(id::TAP_TO_CLICK, "Tap to click", "Tap with one finger to click, two fingers to right-click", Ctl::Toggle),
    ] },
    Group { title: "Scroll & Spaces", note: "", rows: &[
        row(id::NATURAL_SCROLL, "Natural scrolling", "Content follows your fingers", Ctl::Toggle),
        row(id::SCROLL_SPEED, "Scrolling speed", "Two-finger scrolling with inertial glide", Ctl::Slider("Slow", "Fast", Fmt::Tenths)),
        row(id::GESTURES, "3-finger Space swipe & gestures", "Swipe with three fingers between Spaces, pinch to zoom", Ctl::Toggle),
    ] },
    Group { title: "Mouse", note: "USB and Bluetooth mice.", rows: &[
        row(id::MOUSE_SPEED, "Tracking speed", "", Ctl::Slider("Slow", "Fast", Fmt::Tenths)),
    ] },
];

pub const BLUETOOTH: &[Group] = &[
    Group { title: "", note: "Pair headsets, keyboards and mice from the Bluetooth menu in the SilkBar.", rows: &[
        row(id::BLUETOOTH, "Bluetooth", "Turn the radio on or off", Ctl::Toggle),
    ] },
];

pub const SOUND: &[Group] = &[
    Group { title: "Output", note: "", rows: &[
        row(id::VOLUME, "Output volume", "", Ctl::Slider("", "", Fmt::Percent)),
    ] },
];

pub const DISPLAY: &[Group] = &[
    Group { title: "Display", note: "", rows: &[
        row(id::SCALE, "Scale", "Size of text and windows", Ctl::Seg(&["Automatic", "100%", "200%", "300%"])),
    ] },
    Group { title: "Night Light", note: "", rows: &[
        row(id::NIGHT_LIGHT, "Warmth", "Warmer colours are easier on the eyes at night", Ctl::Slider("Off", "Warm", Fmt::Level)),
    ] },
];

pub const DESKTOP: &[Group] = &[
    Group { title: "Wallpaper & Widgets", note: "", rows: &[
        row(id::WALLPAPER, "Wallpaper", "", Ctl::Menu),
        row(id::WIDGETS, "Desktop widgets", "Clock, weather and system widgets", Ctl::Toggle),
        row(id::WEATHER, "Weather widget", "Asks Open-Meteo about your clock's city", Ctl::Toggle),
    ] },
    Group { title: "Hot Corners", note: "Move the pointer into a corner to start its action.", rows: &[
        row(id::CORNER_TOP_LEFT, "Top left", "", Ctl::Menu),
        row(id::CORNER_TOP_RIGHT, "Top right", "", Ctl::Menu),
        row(id::CORNER_BOTTOM_LEFT, "Bottom left", "", Ctl::Menu),
        row(id::CORNER_BOTTOM_RIGHT, "Bottom right", "", Ctl::Menu),
    ] },
];

pub const KEYBOARD: &[Group] = &[
    Group { title: "Keyboard", note: "", rows: &[
        row(id::LAYOUT, "Layout", "", Ctl::Menu),
        row(id::REPEAT_RATE, "Key repeat rate", "", Ctl::Slider("Slow", "Fast", Fmt::PerSecond)),
        row(id::REPEAT_DELAY, "Delay until repeat", "", Ctl::Slider("Short", "Long", Fmt::Ms)),
        row(id::CAPS_AS_CTRL, "Caps Lock is Ctrl", "", Ctl::Toggle),
    ] },
    Group { title: "Text Input", note: "", rows: &[
        row(id::AUTOCORRECT, "Correct spelling automatically", "On Space, in Jot, Spindle and search fields", Ctl::Toggle),
        row(id::SPELLCHECK, "Check spelling as you type", "", Ctl::Toggle),
        row(id::INLINE_PREDICT, "Show inline predictive text", "", Ctl::Toggle),
    ] },
    Group { title: "Shortcuts", note: "Super and this key. Default keeps the key in brackets.", rows: &[
        row(id::SHORTCUT_LAUNCHER, "", "", Ctl::Menu),
        row(id::SHORTCUT_TERMINAL, "", "", Ctl::Menu),
        row(id::SHORTCUT_OVERVIEW, "", "", Ctl::Menu),
        row(id::SHORTCUT_NOTIFICATIONS, "", "", Ctl::Menu),
        row(id::SHORTCUT_LOCK, "", "", Ctl::Menu),
        row(id::SHORTCUT_CLOSE, "", "", Ctl::Menu),
    ] },
];

pub const LANGUAGE: &[Group] = &[
    Group { title: "", note: "Changes apply right away, without a reboot. Translations marked as drafts are being checked by native speakers.", rows: &[
        row(id::LANGUAGE, "Language", "Menus, messages and apps", Ctl::Menu),
        row(id::FORMATS, "Formats", "How dates, times and numbers are written", Ctl::Menu),
    ] },
    Group { title: "Keyboard", note: "", rows: &[
        row(id::LAYOUT, "Keyboard layout", "Super+Ctrl+Space switches layouts", Ctl::Menu),
    ] },
];

/// What the grafted system starts with (Storage, above Graft Now). The installer
/// copies these into the new system; its setup assistant asks the rest.
pub const GRAFT: &[Group] = &[
    Group { title: "The Grafted System Starts With", note: "", rows: &[
        row(id::LANGUAGE, "Language", "Menus, messages and apps", Ctl::Menu),
        row(id::LAYOUT, "Keyboard layout", "", Ctl::Menu),
        row(id::ZONE, "Time zone", "", Ctl::Menu),
    ] },
];

pub const POWER: &[Group] = &[
    Group { title: "Lock Screen", note: "", rows: &[
        row(id::LOCK_ON_IDLE, "Lock when idle", "", Ctl::Toggle),
        row(id::LOCK_AFTER, "Lock after", "", Ctl::Slider("", "", Fmt::Minutes)),
    ] },
    Group { title: "Energy", note: "", rows: &[
        row(id::DIM_AFTER, "Dim the screen after", "", Ctl::Slider("", "", Fmt::Minutes)),
        row(id::BLANK_AFTER, "Turn the screen off after", "", Ctl::Slider("", "", Fmt::Minutes)),
    ] },
];

pub const DATE_TIME: &[Group] = &[
    Group { title: "", note: "", rows: &[
        row(id::NTP, "Set time automatically", "From the network, over SexNet", Ctl::Toggle),
        row(id::ZONE, "Time zone", "", Ctl::Menu),
        row(id::HOUR24, "24-hour time", "", Ctl::Toggle),
    ] },
];

pub const ACCESSIBILITY: &[Group] = &[
    Group { title: "Vision", note: "", rows: &[
        row(id::MAGNIFIER_ZOOM, "Zoom", "", Ctl::Slider("Off", "8x", Fmt::Zoom)),
        row(id::COLOUR_FILTER, "Colour filter", "", Ctl::Menu),
        row(id::REDUCE_TRANSPARENCY, "Reduce transparency", "", Ctl::Toggle),
        row(id::SCREEN_READER, "Screen reader", "Whisper reads what is under focus", Ctl::Toggle),
    ] },
    Group { title: "Keyboard", note: "", rows: &[
        row(id::STICKY_KEYS, "Sticky keys", "Press modifier keys one at a time", Ctl::Toggle),
        row(id::SLOW_KEYS, "Slow keys", "Hold a key a moment before it counts", Ctl::Toggle),
        row(id::BOUNCE_KEYS, "Bounce keys", "Ignore quick repeated presses", Ctl::Toggle),
    ] },
];

pub const APPS: &[Group] = &[
    Group { title: "Default Apps", note: "", rows: &[
        row(id::OPEN_PAGE, "Web browser", "", Ctl::Menu),
        row(id::OPEN_PDF, "PDF documents", "", Ctl::Menu),
        row(id::OPEN_IMAGE, "Images", "", Ctl::Menu),
        row(id::OPEN_VIDEO, "Videos", "", Ctl::Menu),
        row(id::OPEN_AUDIO, "Music & audio", "", Ctl::Menu),
    ] },
    Group { title: "Open at Login", note: "", rows: &[row(id::STARTUP, "", "", Ctl::Set)] },
    Group { title: "Hide Notifications From", note: "", rows: &[row(id::NOTIFY_HIDDEN, "", "", Ctl::Set)] },
];

/// The panes that are only grouped key rows, by view.
pub fn groups(view: SidebarView) -> Option<&'static [Group]> {
    Some(match view {
        SidebarView::Trackpad => TRACKPAD,
        SidebarView::Bluetooth => BLUETOOTH,
        SidebarView::Sound => SOUND,
        SidebarView::Display => DISPLAY,
        SidebarView::Desktop => DESKTOP,
        SidebarView::Keyboard => KEYBOARD,
        SidebarView::Power => POWER,
        SidebarView::DateTime => DATE_TIME,
        SidebarView::Accessibility => ACCESSIBILITY,
        SidebarView::Apps => APPS,
        _ => return None,
    })
}

/// Every key a pane shows (search jumps to its pane).
pub fn pane_of(key: u16) -> Option<SidebarView> {
    for item in SIDEBAR_ITEMS.iter() {
        if let Some(gs) = groups(item.view) {
            if gs.iter().any(|g| g.rows.iter().any(|r| r.key == key)) { return Some(item.view); }
        }
    }
    if LANGUAGE.iter().any(|g| g.rows.iter().any(|r| r.key == key)) { return Some(SidebarView::Language); }
    None
}

const ROW_H: i32 = 44;
const ROW_SUB_H: i32 = 54;

fn row_height(r: &Row) -> i32 {
    match r.ctl {
        Ctl::Set => {
            let n = sex_config::key(r.key).map_or(0, |k| if let Kind::Set(names) = k.kind { names.len() } else { 0 });
            n as i32 * 36
        }
        _ if !r.sub.is_empty() => ROW_SUB_H,
        _ => ROW_H,
    }
}

/// A value as the slider's badge reads it.
pub fn format_value(fmt: Fmt, v: i32, out: &mut [u8; 24]) -> usize {
    let mut n = 0;
    let mut put = |s: &[u8], n: &mut usize| { let k = s.len().min(out.len() - *n); out[*n..*n + k].copy_from_slice(&s[..k]); *n += k; };
    let mut num = [0u8; 16];
    match fmt {
        Fmt::Minutes if v == 0 => put(b"Never", &mut n),
        Fmt::Level if v == 0 => put(b"Off", &mut n),
        Fmt::Zoom if v <= 4 => put(b"Off", &mut n),
        Fmt::Tenths => {
            let k = format_i32_ascii(v / 10, &mut num);
            put(&num[..k], &mut n);
            put(b".", &mut n);
            let k = format_i32_ascii(v % 10, &mut num);
            put(&num[..k], &mut n);
            put(b"x", &mut n);
        }
        Fmt::Zoom => {
            let k = format_i32_ascii(v / 4, &mut num);
            put(&num[..k], &mut n);
            if v % 4 != 0 { put(match v % 4 { 1 => b".25", 2 => b".5", _ => b".75" }, &mut n); }
            put(b"x", &mut n);
        }
        _ => {
            let k = format_i32_ascii(v, &mut num);
            put(&num[..k], &mut n);
            put(match fmt { Fmt::Percent => b"%", Fmt::Ms => b" ms", Fmt::PerSecond => b"/s", Fmt::Minutes => b" min", _ => b"" }, &mut n);
        }
    }
    n
}

/// The value a slider at pixel `px` stands for.
pub fn slider_value(t: &Track, px: i32) -> i32 {
    let knob = 18;
    let usable = (t.w - knob).max(1) as i64;
    let at = (px - t.x - knob / 2).clamp(0, usable as i32) as i64;
    let span = (t.max - t.min) as i64;
    (t.min as i64 + (at * span + usable / 2) / usable) as i32
}

/// The value a row shows: the one being dragged, else the saved one.
fn shown(gui: &GuiState, m: &Model, key: u16) -> i32 {
    match gui.drag { Some(d) if d.key == key => gui.drag_value, _ => m.values.value(key) }
}

/// Renders one pane's groups from `y`; returns the height used.
#[allow(clippy::too_many_arguments)]
pub fn render_groups(
    buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, m: &Model, pal: &CandyPalette,
    x: i32, mut y: i32, cw: i32, groups: &[Group], top: i32, bot: i32,
) -> i32 {
    let start = y;
    for grp in groups {
        if !grp.title.is_empty() {
            draw_sans_bold(buf, w, h, g, x + 4, y, cw, 13, crate::l10n::ui(grp.title).as_bytes(), pal.text);
            y += 24;
        }
        let card_h: i32 = grp.rows.iter().map(row_height).sum::<i32>().max(ROW_H);
        if y + card_h >= top - 40 && y <= bot + 40 {
            draw_noir_card(buf, w, h, x, y, cw, card_h, 12, pal);
            let mut ry = y;
            for (i, r) in grp.rows.iter().enumerate() {
                render_row(buf, w, h, g, gui, m, pal, x, ry, cw, r, i > 0);
                ry += row_height(r);
            }
        }
        y += card_h;
        if !grp.note.is_empty() {
            draw_sans_sm(buf, w, h, g, x + 6, y + 8, cw - 12, crate::l10n::ui(grp.note).as_bytes(), pal.text_dim);
            y += 26;
        }
        y += 22;
    }
    y - start
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, m: &Model, pal: &CandyPalette,
    x: i32, y: i32, cw: i32, r: &Row, divider: bool,
) {
    let Some(k) = sex_config::key(r.key) else { return };
    let rh = row_height(r);
    if divider { fill_solid(buf, w, h, x + 16, y, cw - 32, 1, pal.hairline); }
    let title = crate::l10n::ui(if r.title.is_empty() { k.label } else { r.title });
    if !matches!(r.ctl, Ctl::Set) {
        if r.sub.is_empty() {
            draw_sans(buf, w, h, g, x + 16, y + (rh - 16) / 2, (cw / 2).max(120), title.as_bytes(), pal.text);
        } else {
            draw_sans(buf, w, h, g, x + 16, y + 10, (cw / 2).max(120), title.as_bytes(), pal.text);
            draw_sans_sm(buf, w, h, g, x + 16, y + 29, (cw / 2 + 40).max(140), crate::l10n::ui(r.sub).as_bytes(), pal.text_dim);
        }
    }
    let v = shown(gui, m, r.key);
    let right = x + cw - 16;
    match r.ctl {
        Ctl::Toggle => {
            let act = UiAction::ToggleBoolSetting(r.key);
            let ty = y + (rh - 24) / 2;
            draw_noir_toggle(buf, w, h, right - 44, ty, 44, 24, v != 0, gui.btn_state(act), pal);
            gui.push_hit(x, y, cw, rh, act);
        }
        Ctl::Slider(lo, hi, fmt) => {
            let Kind::Int { min, max } = k.kind else { return };
            let mut txt = [0u8; 24];
            let n = format_value(fmt, v, &mut txt);
            let badge_w = 72;
            let tw = g.measure(0, 12, &txt[..n]).min(badge_w);
            draw_sans(buf, w, h, g, right - tw, y + (rh - 16) / 2, badge_w, &txt[..n], pal.text_dim);
            // Fixed caption slots keep every slider in a pane the same length.
            let (lw, hw) = (if lo.is_empty() { 0 } else { 44 }, if hi.is_empty() { 0 } else { 44 });
            let sx1 = right - badge_w - 14 - hw;
            let sx0 = (x + cw / 2).min(sx1 - 120) + lw;
            let sy = y + (rh - 22) / 2;
            if lw > 0 { let t = g.measure(0, 11, lo.as_bytes()).min(lw - 8); draw_sans_sm(buf, w, h, g, sx0 - 8 - t, sy + 4, lw, lo.as_bytes(), pal.text_dim); }
            if hw > 0 { draw_sans_sm(buf, w, h, g, sx1 + 8, sy + 4, hw, hi.as_bytes(), pal.text_dim); }
            let act = UiAction::Slider(r.key);
            let hov = gui.hovered == Some(act) || matches!(gui.drag, Some(d) if d.key == r.key);
            draw_noir_slider(buf, w, h, sx0, sy, sx1 - sx0, v, min, max, hov, pal);
            gui.push_track(Track { key: r.key, x: sx0, w: sx1 - sx0, min, max });
            gui.push_hit(sx0 - 8, y + 4, sx1 - sx0 + 16, rh - 8, act);
        }
        Ctl::Seg(labels) => {
            let sw = (cw / 2).min(80 * labels.len() as i32 + 8).max(160);
            let mut bytes: [&[u8]; 6] = [b""; 6];
            let n = labels.len().min(6);
            for (b, l) in bytes.iter_mut().zip(labels) { *b = l.as_bytes(); }
            draw_segmented(buf, w, h, g, gui, pal, right - sw, y + (rh - 28) / 2, sw, &bytes[..n], v.max(0) as usize, |i| UiAction::SetSettingValue(r.key, i as i32));
        }
        Ctl::Menu => {
            let Kind::Choice(names) = k.kind else { return };
            let name = names.get(v.max(0) as usize).copied().unwrap_or("?");
            let mw = 180.min(cw / 2);
            let (mx, my) = (right - mw, y + (rh - 28) / 2);
            let act = UiAction::OpenMenu(r.key);
            let open = matches!(gui.menu, Some(mm) if mm.key == r.key);
            let st = if open { ButtonState::Pressed } else { gui.btn_state(act) };
            draw_candy_button(buf, w, h, mx, my, mw, 28, 7, ButtonStyle::Normal, st, pal);
            draw_sans(buf, w, h, g, mx + 12, my + 6, mw - 36, choice_label(r.key, name).as_bytes(), pal.text);
            draw_chevrons(buf, w, h, mx + mw - 20, my + 8, pal.text_dim);
            gui.push_hit(mx, my, mw, 28, act);
            gui.push_anchor(r.key, mx, my + 30, mw);
        }
        Ctl::Set => {
            let Kind::Set(names) = k.kind else { return };
            for (i, name) in names.iter().enumerate() {
                let iy = y + i as i32 * 36;
                if i > 0 { fill_solid(buf, w, h, x + 16, iy, cw - 32, 1, pal.hairline); }
                draw_sans(buf, w, h, g, x + 16, iy + 10, cw - 100, pretty(name).as_bytes(), pal.text);
                let on = v & (1 << i) != 0;
                let act = UiAction::ToggleSetBit(r.key, i as u8);
                draw_noir_toggle(buf, w, h, right - 40, iy + 8, 40, 22, on, gui.btn_state(act), pal);
                gui.push_hit(x, iy, cw, 36, act);
            }
        }
    }
}

/// What a choice is called on screen: languages by their own names, keyboard layouts
/// by their titles, everything else [`pretty`].
pub fn choice_label(key: u16, name: &str) -> PrettyName {
    let same;
    let shown = match key {
        id::LANGUAGE | id::FORMATS => match sex_l10n::language(name) {
            Some(l) => l.native,
            None if name == "same" => { same = crate::l10n::word("language-formats-follow", "Same as the language"); &*same }
            None => name,
        },
        id::LAYOUT => sex_keymap::layouts::by_name(name).map_or(name, |i| sex_keymap::layouts::ALL[i].title),
        _ => return pretty(name),
    };
    let mut p = PrettyName { buf: [0; 48], len: 0 };
    // Whole characters only: a cut name never ends in half a letter.
    let mut end = shown.len().min(48);
    while !shown.is_char_boundary(end) { end -= 1; }
    p.buf[..end].copy_from_slice(&shown.as_bytes()[..end]);
    p.len = end;
    p
}

/// Program store names and choice names, capitalised for people (`kaleidoscope` → `Kaleidoscope`).
pub fn pretty(name: &str) -> PrettyName {
    let mut p = PrettyName { buf: [0; 48], len: 0 };
    for (i, b) in name.bytes().take(48).enumerate() {
        p.buf[i] = if i == 0 { b.to_ascii_uppercase() } else if b == b'_' { b' ' } else { b };
        p.len = i + 1;
    }
    p
}

pub struct PrettyName { buf: [u8; 48], len: usize }
impl PrettyName {
    pub fn as_bytes(&self) -> &[u8] { &self.buf[..self.len] }
}

/// The up/down chevrons on a pop-up button.
fn draw_chevrons(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, color: u32) {
    for i in 0..4 {
        fill_solid(buf, w, h, x + 3 - i, y + i, 1 + i * 2, 1, color);
        fill_solid(buf, w, h, x + 3 - i, y + 11 - i, 1 + i * 2, 1, color);
    }
}

/// A small check mark (the chosen menu item).
pub fn draw_check(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, color: u32) {
    for i in 0..4 { fill_solid(buf, w, h, x + i, y + 5 + i, 2, 2, color); }
    for i in 0..7 { fill_solid(buf, w, h, x + 4 + i, y + 8 - i, 2, 2, color); }
}

/// [`draw_check`] drawn back to front, for frames that are mirrored afterwards
/// (right-to-left): a check mark reads the same way in every language.
pub fn draw_check_flipped(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, color: u32) {
    for i in 0..4 { fill_solid(buf, w, h, x + 11 - i, y + 5 + i, 2, 2, color); }
    for i in 0..7 { fill_solid(buf, w, h, x + 7 - i, y + 8 - i, 2, 2, color); }
}

/// The open pop-up menu, over everything else.
pub fn render_menu(buf: &mut [u32], w: usize, h: usize, g: &mut Glyphs, gui: &mut GuiState, m: &Model, pal: &CandyPalette) {
    let Some(menu) = gui.menu else { return };
    let Some(k) = sex_config::key(menu.key) else { return };
    let Kind::Choice(names) = k.kind else { return };
    let item_h = 28;
    let (wi, hi) = (w as i32, h as i32);
    let fit = ((hi - 24) / item_h).max(3) as usize;
    let visible = names.len().min(fit).min(14);
    let mh = visible as i32 * item_h + 8;
    let mw = menu.w.max(180);
    let mx = menu.x.min(wi - mw - 8).max(SIDEBAR_W + 8);
    let my = if menu.y + mh > hi - 8 { (hi - 8 - mh).max(8) } else { menu.y };
    let max_scroll = names.len().saturating_sub(visible);
    gui.menu_scroll = gui.menu_scroll.min(max_scroll);
    // Shadow, rim, body.
    fill_rounded_rect(buf, w, h, mx - 2, my + 2, mw + 4, mh + 4, 12, mix_rgb(pal.bg, 0, 160));
    fill_rounded_rect(buf, w, h, mx, my, mw, mh, 10, pal.specular);
    fill_rounded_rect(buf, w, h, mx + 1, my + 1, mw - 2, mh - 2, 9, pal.panel);
    let cur = m.values.value(menu.key).max(0) as usize;
    for vi in 0..visible {
        let i = vi + gui.menu_scroll;
        let iy = my + 4 + vi as i32 * item_h;
        let act = UiAction::SetSettingValue(menu.key, i as i32);
        if gui.hovered == Some(act) { fill_rounded_rect(buf, w, h, mx + 4, iy, mw - 8, item_h, 6, pal.accent); }
        let ink = if gui.hovered == Some(act) { pal.text_on_accent } else { pal.text };
        if i == cur { draw_check(buf, w, h, mx + 12, iy + 9, ink); }
        draw_sans(buf, w, h, g, mx + 30, iy + 6, mw - 40, choice_label(menu.key, names[i]).as_bytes(), ink);
        gui.push_hit(mx + 4, iy, mw - 8, item_h, act);
    }
    if max_scroll > 0 {
        // A thin scroll bar: where the visible items sit in the list.
        let bar_h = (mh - 12) * visible as i32 / names.len() as i32;
        let bar_y = my + 6 + (mh - 12 - bar_h) * gui.menu_scroll as i32 / max_scroll as i32;
        fill_rounded_rect(buf, w, h, mx + mw - 6, bar_y, 3, bar_h.max(12), 1, pal.text_dim);
    }
    gui.menu_rect = Some(HitRect { x: mx, y: my, w: mw, h: mh, action: UiAction::CloseMenu });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(gui: &mut GuiState, m: &Model, view: SidebarView) -> Vec<u32> {
        let (w, h) = (1100, 760);
        let mut buf = vec![0u32; w * h];
        let mut g = Glyphs::new();
        gui.view = view;
        render_gui(&mut buf, w, h, &mut g, gui, m);
        buf
    }

    #[test]
    fn every_pane_key_is_in_the_schema_with_a_fitting_control() {
        for item in SIDEBAR_ITEMS.iter() {
            for grp in groups(item.view).unwrap_or(&[]) {
                for r in grp.rows {
                    let k = sex_config::key(r.key).unwrap_or_else(|| panic!("no key {}", r.key));
                    let fits = match (r.ctl, k.kind) {
                        (Ctl::Toggle, Kind::Bool) | (Ctl::Slider(..), Kind::Int { .. }) | (Ctl::Menu, Kind::Choice(_)) | (Ctl::Set, Kind::Set(_)) => true,
                        (Ctl::Seg(labels), Kind::Choice(names)) => labels.len() == names.len(),
                        (Ctl::Seg(labels), Kind::Int { min, max }) => labels.len() as i32 == max - min + 1,
                        _ => false,
                    };
                    assert!(fits, "{} has the wrong control", k.name);
                }
            }
        }
        // The pointer keys live on Trackpad & Mouse.
        for k in [id::TRACKPAD_SPEED, id::TRACKPAD_ACCEL, id::SCROLL_SPEED, id::NATURAL_SCROLL, id::TAP_TO_CLICK, id::GESTURES, id::MOUSE_SPEED] {
            assert_eq!(pane_of(k), Some(SidebarView::Trackpad));
        }
        assert_eq!(SidebarView::from_section("pointer", 4), SidebarView::Trackpad);
        assert_eq!(SidebarView::from_section("time", 6), SidebarView::DateTime);
    }

    #[test]
    fn sliders_drag_end_to_end_and_menus_open_with_every_choice() {
        let m = Model::new(Config::new());
        let mut gui = GuiState::new();
        frame(&mut gui, &m, SidebarView::Trackpad);
        let t = gui.track(id::TRACKPAD_SPEED).expect("speed slider");
        assert_eq!(slider_value(&t, t.x - 50), 1);
        assert_eq!(slider_value(&t, t.x + t.w + 50), 20);
        let mid = slider_value(&t, t.x + t.w / 2);
        assert!((9..=12).contains(&mid), "{mid}");
        // The press lands on the slider's own hit box.
        assert_eq!(gui.hit_at(t.x + t.w / 2, gui.hits[..gui.hit_count].iter().flatten().find(|h| h.action == UiAction::Slider(id::TRACKPAD_SPEED)).unwrap().y + 10), Some(UiAction::Slider(id::TRACKPAD_SPEED)));

        frame(&mut gui, &m, SidebarView::DateTime);
        gui.open_menu(id::ZONE, 0);
        assert!(gui.menu.is_some());
        frame(&mut gui, &m, SidebarView::DateTime);
        let r = gui.menu_rect.expect("menu drawn");
        let first = gui.hit_at(r.x + 20, r.y + 10);
        assert_eq!(first, Some(UiAction::SetSettingValue(id::ZONE, 0)));
        assert!(gui.in_menu(r.x + 1, r.y + 1) && !gui.in_menu(r.x - 2, r.y));
        // Scrolled to the end, the last zone is offered.
        gui.menu_scroll = usize::MAX;
        frame(&mut gui, &m, SidebarView::DateTime);
        let last = sex_config::ZONES.len() as i32 - 1;
        assert!(gui.hits[..gui.hit_count].iter().flatten().any(|h| h.action == UiAction::SetSettingValue(id::ZONE, last)));
    }

    #[test]
    fn values_read_like_settings() {
        let mut b = [0u8; 24];
        let mut f = |fmt, v| { let n = format_value(fmt, v, &mut b); String::from_utf8(b[..n].to_vec()).unwrap() };
        assert_eq!(f(Fmt::Tenths, 14), "1.4x");
        assert_eq!(f(Fmt::Minutes, 0), "Never");
        assert_eq!(f(Fmt::Minutes, 15), "15 min");
        assert_eq!(f(Fmt::Level, 0), "Off");
        assert_eq!(f(Fmt::Zoom, 6), "1.5x");
        assert_eq!(f(Fmt::Percent, 80), "80%");
        assert_eq!(pretty("kaleidoscope").as_bytes(), b"Kaleidoscope");
    }
}
