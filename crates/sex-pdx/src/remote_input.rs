// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Tether's hands: keys, text, pointer moves, clicks and scrolls that an agent on
//! another computer sends over the tether, delivered as if a keyboard and a mouse
//! had made them.
//!
//! The path, and who may use it:
//! - Spindle (the console behind Whorl and the `tether` script) asks the Shell with
//!   `silk key / type / click / drag / scroll` (`sex_pdx::silk_ctl`). The Shell
//!   takes these only from the Spindle run that holds its *hands grant*: Spindle
//!   asks for the grant when its tether goes live (Full Control: the person started
//!   the tether, and every line it brings is shown as `remote> ...`) and gives it
//!   back when the tether ends. While the grant is held the Shell keeps a red `TH`
//!   item in the panel; it never takes these requests while the screen is locked,
//!   and locking it (Super+Escape) ends the grant until the person types
//!   `tether input on` again. Every request is logged (`[shell.remote_input.*]`).
//! - The Shell forwards each one to Input (sexinput) as `OP_REMOTE_INPUT`, which
//!   only the Shell may send. Input turns it into the key edges and pointer words
//!   a USB keyboard and tablet would give and queues them behind the real devices'
//!   input in arrival order, so they reach the focused window through the Shell's
//!   normal path: shortcuts, the keyboard layout, focus and the lock screen all
//!   apply exactly as for real keys.
//!
//! Keys are USB HID usages (what a keyboard reports), so `ctrl+t` presses the key
//! where T is on a US keyboard; the active keyboard layout then reads it as usual.
//! Text is typed as US-layout key presses.
//!
//! Self-contained (no other module) so host tests compile it alone.

/// Shell -> Input: one [`Event`] in three words. No reply word.
pub const OP_REMOTE_INPUT: u64 = 0x50F7;

/// Bytes of text in one event.
pub const TEXT_MAX: usize = 16;
/// The tablet scale of absolute pointer positions (as `EV_ABS`): 0..=ABS_MAX.
pub const ABS_MAX: u16 = 32767;

/// USB modifier bits, as a keyboard reports them.
pub const MOD_CTRL: u8 = 0x01;
pub const MOD_SHIFT: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_SUPER: u8 = 0x08;
pub const MOD_ALTGR: u8 = 0x40;

/// Press and release, press only, or release only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase { Tap, Down, Up }

impl Phase {
    pub fn wire(self) -> u8 { match self { Phase::Tap => 0, Phase::Down => 1, Phase::Up => 2 } }
    pub fn decode(v: u64) -> Option<Phase> { match v { 0 => Some(Phase::Tap), 1 => Some(Phase::Down), 2 => Some(Phase::Up), _ => None } }
    pub fn name(self) -> &'static str { match self { Phase::Tap => "tap", Phase::Down => "down", Phase::Up => "up" } }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Up to six usages (one per byte, first in the low byte, 0 = none) with modifiers.
    Keys { usages: u64, mods: u8, phase: Phase },
    /// Printable ASCII, `\n` (Enter) and `\t` (Tab), typed one key at a time.
    Text { len: u8, bytes: [u8; TEXT_MAX] },
    /// The pointer to an absolute position on the tablet scale.
    Abs { x: u16, y: u16 },
    /// Button 1 left, 2 right, 3 middle.
    Button { button: u8, phase: Phase },
    /// Wheel steps, positive up.
    Wheel { steps: i8 },
    /// Let go of every key and button the tether holds.
    Release,
}

const K_KEYS: u64 = 1;
const K_TEXT: u64 = 2;
const K_ABS: u64 = 3;
const K_BUTTON: u64 = 4;
const K_WHEEL: u64 = 5;
const K_RELEASE: u64 = 6;

fn words16(b: &[u8; TEXT_MAX]) -> (u64, u64) {
    let mut a = [0u8; 8];
    let mut c = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    c.copy_from_slice(&b[8..]);
    (u64::from_le_bytes(a), u64::from_le_bytes(c))
}

impl Event {
    pub fn wire(self) -> [u64; 3] {
        match self {
            Event::Keys { usages, mods, phase } => [K_KEYS, usages & 0xFFFF_FFFF_FFFF, mods as u64 | (phase.wire() as u64) << 8],
            Event::Text { len, bytes } => { let (a, b) = words16(&bytes); [K_TEXT | (len as u64) << 8, a, b] }
            Event::Abs { x, y } => [K_ABS, x as u64, y as u64],
            Event::Button { button, phase } => [K_BUTTON, button as u64, phase.wire() as u64],
            Event::Wheel { steps } => [K_WHEEL, steps as u8 as u64, 0],
            Event::Release => [K_RELEASE, 0, 0],
        }
    }

    /// The event, or None for words no event makes.
    pub fn decode(w: [u64; 3]) -> Option<Event> {
        let kind = w[0] & 0xFF;
        if kind != K_TEXT && w[0] >> 8 != 0 { return None; }
        Some(match kind {
            K_KEYS if w[1] >> 48 == 0 && w[2] >> 16 == 0 => Event::Keys { usages: w[1], mods: w[2] as u8, phase: Phase::decode(w[2] >> 8)? },
            K_TEXT => {
                if w[0] >> 16 != 0 { return None; }
                let len = (w[0] >> 8) as u8;
                if len == 0 || len as usize > TEXT_MAX { return None; }
                let mut bytes = [0u8; TEXT_MAX];
                bytes[..8].copy_from_slice(&w[1].to_le_bytes());
                bytes[8..].copy_from_slice(&w[2].to_le_bytes());
                if bytes[..len as usize].iter().any(|&c| ascii_key(c).is_none()) || bytes[len as usize..].iter().any(|&c| c != 0) { return None; }
                Event::Text { len, bytes }
            }
            K_ABS if w[1] <= ABS_MAX as u64 && w[2] <= ABS_MAX as u64 => Event::Abs { x: w[1] as u16, y: w[2] as u16 },
            K_BUTTON if (1..=3).contains(&w[1]) => Event::Button { button: w[1] as u8, phase: Phase::decode(w[2])? },
            K_WHEEL if w[1] <= 0xFF && w[2] == 0 && w[1] != 0 => Event::Wheel { steps: w[1] as u8 as i8 },
            K_RELEASE if w[1] == 0 && w[2] == 0 => Event::Release,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Event::Keys { .. } => "keys",
            Event::Text { .. } => "text",
            Event::Abs { .. } => "point",
            Event::Button { .. } => "button",
            Event::Wheel { .. } => "scroll",
            Event::Release => "release",
        }
    }
}

// ── Words a person (or an agent) writes ─────────────────────────────────────

/// The US-layout key for a character: its usage and whether Shift is held.
pub fn ascii_key(c: u8) -> Option<(u8, bool)> {
    Some(match c {
        b'a'..=b'z' => (0x04 + (c - b'a'), false),
        b'A'..=b'Z' => (0x04 + (c - b'A'), true),
        b'1'..=b'9' => (0x1E + (c - b'1'), false),
        b'0' => (0x27, false),
        b'\n' => (0x28, false),
        b'\t' => (0x2B, false),
        b' ' => (0x2C, false),
        b'-' => (0x2D, false), b'_' => (0x2D, true),
        b'=' => (0x2E, false), b'+' => (0x2E, true),
        b'[' => (0x2F, false), b'{' => (0x2F, true),
        b']' => (0x30, false), b'}' => (0x30, true),
        b'\\' => (0x31, false), b'|' => (0x31, true),
        b';' => (0x33, false), b':' => (0x33, true),
        b'\'' => (0x34, false), b'"' => (0x34, true),
        b'`' => (0x35, false), b'~' => (0x35, true),
        b',' => (0x36, false), b'<' => (0x36, true),
        b'.' => (0x37, false), b'>' => (0x37, true),
        b'/' => (0x38, false), b'?' => (0x38, true),
        b'!' => (0x1E, true), b'@' => (0x1F, true), b'#' => (0x20, true), b'$' => (0x21, true),
        b'%' => (0x22, true), b'^' => (0x23, true), b'&' => (0x24, true), b'*' => (0x25, true),
        b'(' => (0x26, true), b')' => (0x27, true),
        _ => return None,
    })
}

/// Named keys, as `silk key` reads them (case does not matter).
const NAMED: [(&str, u8); 46] = [
    ("enter", 0x28), ("return", 0x28), ("esc", 0x29), ("escape", 0x29), ("backspace", 0x2A),
    ("tab", 0x2B), ("space", 0x2C), ("minus", 0x2D), ("equal", 0x2E), ("plus", 0x2E),
    ("capslock", 0x39), ("print", 0x46), ("printscreen", 0x46), ("insert", 0x49), ("home", 0x4A),
    ("pageup", 0x4B), ("pgup", 0x4B), ("delete", 0x4C), ("del", 0x4C), ("end", 0x4D),
    ("pagedown", 0x4E), ("pgdn", 0x4E), ("right", 0x4F), ("left", 0x50), ("down", 0x51),
    ("up", 0x52), ("menu", 0x65), ("comma", 0x36), ("period", 0x37), ("dot", 0x37), ("slash", 0x38),
    ("semicolon", 0x33), ("quote", 0x34), ("backquote", 0x35), ("grave", 0x35), ("backslash", 0x31),
    ("leftbracket", 0x2F), ("rightbracket", 0x30), ("mute", 0x7F), ("volumeup", 0x80), ("volumedown", 0x81),
    ("kp_enter", 0x58), ("kp_plus", 0x57), ("kp_minus", 0x56), ("kp_multiply", 0x55), ("kp_divide", 0x54),
];

const MODS: [(&str, u8); 13] = [
    ("ctrl", MOD_CTRL), ("control", MOD_CTRL), ("shift", MOD_SHIFT), ("alt", MOD_ALT),
    ("super", MOD_SUPER), ("meta", MOD_SUPER), ("win", MOD_SUPER), ("cmd", MOD_SUPER), ("logo", MOD_SUPER),
    ("altgr", MOD_ALTGR), ("ralt", MOD_ALTGR), ("lctrl", MOD_CTRL), ("lshift", MOD_SHIFT),
];

fn eq_ignore_case(a: &[u8], b: &str) -> bool {
    a.len() == b.len() && a.iter().zip(b.bytes()).all(|(x, y)| x.to_ascii_lowercase() == y)
}

/// One key name: a named key, F1-F12, or a single character (as its US key; a
/// shifted character adds Shift).
fn key_name(w: &[u8]) -> Option<(u8, u8)> {
    if let Some(&(_, u)) = NAMED.iter().find(|(n, _)| eq_ignore_case(w, n)) { return Some((u, 0)); }
    if w.len() >= 2 && (w[0] == b'f' || w[0] == b'F') && w[1..].iter().all(u8::is_ascii_digit) && w.len() <= 3 {
        let n = w[1..].iter().fold(0u32, |n, &d| n * 10 + (d - b'0') as u32);
        return match n { 1..=12 => Some((0x3A + (n as u8 - 1), 0)), _ => None };
    }
    if w.len() == 1 && w[0] != b'\n' && w[0] != b'\t' {
        let c = w[0];
        // A letter names its key; Shift comes only from `shift+`.
        if c.is_ascii_alphabetic() { return Some((0x04 + (c.to_ascii_lowercase() - b'a'), 0)); }
        return ascii_key(c).map(|(u, s)| (u, if s { MOD_SHIFT } else { 0 }));
    }
    None
}

/// A chord such as `ctrl+t`, `ctrl+shift+esc`, `f7`, `super+enter`, or a modifier
/// alone (`super`): its modifiers and key usage (0 for a modifier alone).
pub fn chord(word: &[u8]) -> Result<(u8, u8), &'static str> {
    if word.is_empty() || word.len() > 40 { return Err("key: name a key, as ctrl+t, f7, enter or super"); }
    // `ctrl++` names the plus key.
    let (body, plus) = match word.strip_suffix(b"++") { Some(b) => (b, true), None => (word, false) };
    let mut mods = 0u8;
    let mut key = 0u8;
    let parts = body.split(|c| *c == b'+');
    let count = if plus && body.is_empty() { 0 } else { body.split(|c| *c == b'+').count() };
    for (i, p) in parts.enumerate().take(count) {
        let last = i + 1 == count && !plus;
        if p.is_empty() { return Err("key: a chord is keys joined by +, as ctrl+shift+t"); }
        if let Some(&(_, m)) = MODS.iter().find(|(n, _)| eq_ignore_case(p, n)) { mods |= m; continue; }
        if !last { return Err("key: modifiers (ctrl, shift, alt, super, altgr) come before the key"); }
        let (u, m) = key_name(p).ok_or("key: unknown key name (try enter, esc, tab, f1-f12, up, a, 7)")?;
        key = u;
        mods |= m;
    }
    if plus { key = 0x2E; mods |= MOD_SHIFT; }
    if key == 0 && mods == 0 { return Err("key: name a key, as ctrl+t, f7, enter or super"); }
    Ok((mods, key))
}

/// A mouse button by name or number: 1 left, 2 right, 3 middle.
pub fn button(word: &[u8]) -> Option<u8> {
    match word {
        b"left" | b"1" => Some(1),
        b"right" | b"2" => Some(2),
        b"middle" | b"3" => Some(3),
        _ => None,
    }
}

// ── Input's side: events into key snapshots and pointer steps ───────────────

/// What Input feeds its outboxes, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The keys held after this step: a USB keyboard report.
    Keys { usages: u64, mods: u8 },
    Abs { x: u16, y: u16 },
    Button { button: u8, down: bool },
    Wheel { steps: i8 },
}

/// The tether's keyboard and mouse as planned so far (after every queued step).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Producer { pub usages: u64, pub mods: u8, pub buttons: u8 }

fn held(set: u64, u: u8) -> bool { u != 0 && (0..6).any(|i| (set >> (i * 8)) as u8 == u) }

fn with(set: u64, u: u8) -> Option<u64> {
    if u == 0 || held(set, u) { return Some(set); }
    (0..6).find(|i| (set >> (i * 8)) as u8 == 0).map(|i| set | (u as u64) << (i * 8))
}

fn without(set: u64, u: u8) -> u64 {
    let mut out = 0u64;
    let mut n = 0;
    for i in 0..6 {
        let v = (set >> (i * 8)) as u8;
        if v != 0 && v != u { out |= (v as u64) << (n * 8); n += 1; }
    }
    out
}

impl Producer {
    pub const fn new() -> Self { Self { usages: 0, mods: 0, buttons: 0 } }

    /// The steps for one event, from the state after the steps already planned.
    /// At most 2 * TEXT_MAX + 2 steps; `out` gets them in order.
    pub fn plan(&mut self, ev: Event, mut out: impl FnMut(Step)) {
        match ev {
            Event::Keys { usages, mods, phase } => {
                let mut set = self.usages;
                let usages = usages & 0xFFFF_FFFF_FFFF;
                for i in 0..6 {
                    let u = (usages >> (i * 8)) as u8;
                    if u == 0 { continue; }
                    set = match phase { Phase::Up => without(set, u), _ => with(set, u).unwrap_or(set) };
                }
                let m = match phase { Phase::Up => self.mods & !mods, _ => self.mods | mods };
                match phase {
                    Phase::Tap => {
                        // Modifiers first (as fingers do), then the keys, then all back.
                        if m != self.mods { out(Step::Keys { usages: self.usages, mods: m }); }
                        out(Step::Keys { usages: set, mods: m });
                        out(Step::Keys { usages: self.usages, mods: m });
                        if m != self.mods { out(Step::Keys { usages: self.usages, mods: self.mods }); }
                    }
                    Phase::Down => {
                        if m != self.mods { out(Step::Keys { usages: self.usages, mods: m }); }
                        out(Step::Keys { usages: set, mods: m });
                        self.usages = set; self.mods = m;
                    }
                    Phase::Up => {
                        out(Step::Keys { usages: set, mods: self.mods });
                        if m != self.mods { out(Step::Keys { usages: set, mods: m }); }
                        self.usages = set; self.mods = m;
                    }
                }
            }
            Event::Text { len, bytes } => {
                for &c in &bytes[..(len as usize).min(TEXT_MAX)] {
                    let Some((u, shift)) = ascii_key(c) else { continue };
                    let m = if shift { self.mods | MOD_SHIFT } else { self.mods & !MOD_SHIFT };
                    let Some(set) = with(self.usages, u) else { continue };
                    out(Step::Keys { usages: set, mods: m });
                    out(Step::Keys { usages: self.usages, mods: self.mods });
                }
            }
            Event::Abs { x, y } => out(Step::Abs { x, y }),
            Event::Button { button, phase } => {
                let bit = 1u8 << (button.clamp(1, 3) - 1);
                match phase {
                    Phase::Tap => { out(Step::Button { button, down: true }); out(Step::Button { button, down: false }); self.buttons &= !bit; }
                    Phase::Down => { out(Step::Button { button, down: true }); self.buttons |= bit; }
                    Phase::Up => { out(Step::Button { button, down: false }); self.buttons &= !bit; }
                }
            }
            Event::Wheel { steps } => out(Step::Wheel { steps }),
            Event::Release => {
                if self.usages != 0 || self.mods != 0 { out(Step::Keys { usages: 0, mods: 0 }); }
                for b in 1..=3u8 { if self.buttons & (1 << (b - 1)) != 0 { out(Step::Button { button: b, down: false }); } }
                *self = Producer::new();
            }
        }
    }
}

/// Absolute positions from `from` to `to` (screen pixels) in steps no longer than a
/// fifth of the screen each way, ending at `to`: the Shell drops a single jump that
/// looks like a tablet's bad report (a leap into a corner), and hover effects on the
/// way see the pointer pass. At most 5 points.
pub fn path(from: (i32, i32), to: (i32, i32), screen: (i32, i32)) -> ([(i32, i32); 5], usize) {
    let (w, h) = (screen.0.max(1), screen.1.max(1));
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let sx = ((dx.unsigned_abs() as i32 * 5 + w - 1) / w).max(1);
    let sy = ((dy.unsigned_abs() as i32 * 5 + h - 1) / h).max(1);
    let n = sx.max(sy).clamp(1, 5);
    let mut pts = [(0, 0); 5];
    for i in 1..=n {
        pts[(i - 1) as usize] = (from.0 + dx * i / n, from.1 + dy * i / n);
    }
    (pts, n as usize)
}

/// A screen pixel on the tablet scale.
pub fn to_abs(px: i32, dim: i32) -> u16 {
    if dim <= 1 { return 0; }
    let p = px.clamp(0, dim - 1) as i64;
    ((p * ABS_MAX as i64) / (dim as i64 - 1)) as u16
}
