// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Ruffle: the one right-click (context) menu of SexOS.
//!
//! Every place that offers a menu on a secondary click (the desktop, title bars,
//! Loom's files, text fields, document apps, Spindle, Kaleidoscope, tray items)
//! describes it here and the system shows it, so every menu looks and behaves the
//! same, KDE Plasma/macOS style: rounded frosted glass with a soft shadow, icons,
//! check marks and colour swatches, shortcut hints on the right, separators,
//! section headers, submenus that open to the side, keyboard navigation (arrows,
//! Home/End, Enter, Esc, first letters) and the menu kept on screen: it flips left
//! or up at the screen edge and is never cut off by the window it came from,
//! because Display draws it above every window.
//!
//! Who does what:
//! - A program builds a [`Menu`] (its rows, an anchor in its window's pixel area
//!   and, if it likes, its own accent colour) and sends it with [`calls`] as
//!   `OP_RUFFLE` messages. The Shell takes it only from the focused program right
//!   after the person clicked or pressed a key in it.
//! - The Shell keeps the open menu and its [`Nav`] state, follows the pointer and
//!   the keys, and tells the owner what was chosen (`OP_RUFFLE_EVENT`, [`Event`]).
//!   Its own menus (desktop, title bars) use the same path without the wire.
//! - Display draws it from `OP_RUFFLE_VIEW` (the same pieces, then [`View`]
//!   state words), with the same [`Geometry`], so a click lands on the row drawn.
//!
//! Self-contained (`#![no_std]`-friendly, no heap, no other module) so host tests,
//! the Shell and Display compile it alone.

/// Program -> Shell: a menu to show, or to close (`CLOSE`).
pub const OP_RUFFLE: u64 = 0x306;
/// Shell -> program: what became of a menu ([`Event`]).
pub const OP_RUFFLE_EVENT: u64 = 0x307;
/// Shell -> Display: the menu to draw (pieces) and its state ([`View`]).
pub const OP_RUFFLE_VIEW: u64 = 0x309;

/// Rows in one menu, submenus' rows included.
pub const MAX_ITEMS: usize = 48;
/// Label bytes (UTF-8, cut on a character boundary).
pub const LABEL_BYTES: usize = 48;
/// Shortcut hint bytes (`Ctrl+Shift+V`).
pub const HINT_BYTES: usize = 24;
/// Bytes of text one message carries.
pub const PIECE: usize = 16;
/// Panels open at once: the menu and two levels of submenus.
pub const MAX_DEPTH: usize = 3;
/// `Item::parent` of a row on the menu itself (not in a submenu).
pub const TOP: u8 = 0xFF;
/// No row (hover).
pub const NONE: u8 = 0xFF;

/// Row flags ([`Item::flags`]).
pub const DISABLED: u8 = 1 << 0;
/// A check mark (or, with [`RADIO`], a dot) in the icon column.
pub const CHECKED: u8 = 1 << 1;
pub const RADIO: u8 = 1 << 2;
/// Drawn in the danger colour (Move to Trash, Prune, Close).
pub const DANGER: u8 = 1 << 3;
/// A thin line between groups of rows; not a row one can pick.
pub const SEPARATOR: u8 = 1 << 4;
/// A small grey section title; not a row one can pick.
pub const HEADER: u8 = 1 << 5;
/// Set by [`Menu::finish`] for a row that has rows of its own.
pub const SUBMENU: u8 = 1 << 6;
/// The default action (drawn in the heavier weight, as Open in Finder).
pub const DEFAULT: u8 = 1 << 7;

/// Line icons from the SexOS icon set (`assets/icons/icons.txt`). Append only:
/// the number goes over the wire.
pub mod icon {
    pub const NONE: u8 = 0;
    pub const CUT: u8 = 1;
    pub const COPY: u8 = 2;
    pub const PASTE: u8 = 3;
    pub const UNDO: u8 = 4;
    pub const REDO: u8 = 5;
    pub const TRASH: u8 = 6;
    pub const EDIT: u8 = 7;
    pub const FILE: u8 = 8;
    pub const FILE_TEXT: u8 = 9;
    pub const FOLDER: u8 = 10;
    pub const FOLDER_OPEN: u8 = 11;
    pub const SAVE: u8 = 12;
    pub const SEARCH: u8 = 13;
    pub const REFRESH: u8 = 14;
    pub const INFO: u8 = 15;
    pub const SETTINGS: u8 = 16;
    pub const TERMINAL: u8 = 17;
    pub const LINK: u8 = 18;
    pub const IMAGE: u8 = 19;
    pub const DOWNLOAD: u8 = 20;
    pub const UPLOAD: u8 = 21;
    pub const GLOBE: u8 = 22;
    pub const TAB: u8 = 23;
    pub const SPLIT: u8 = 24;
    pub const PIN: u8 = 25;
    pub const EYE: u8 = 26;
    pub const LOCK: u8 = 27;
    pub const STAR: u8 = 28;
    pub const HEART: u8 = 29;
    pub const PLAY: u8 = 30;
    pub const PAUSE: u8 = 31;
    pub const CLOSE: u8 = 32;
    pub const PLUS: u8 = 33;
    pub const MINUS: u8 = 34;
    pub const CHECK: u8 = 35;
    pub const MORE: u8 = 36;
    pub const LIST: u8 = 37;
    pub const GRID: u8 = 38;
    pub const ARROW_LEFT: u8 = 39;
    pub const ARROW_RIGHT: u8 = 40;
    pub const ARROW_UP: u8 = 41;
    pub const ARROW_DOWN: u8 = 42;
    pub const HOME: u8 = 43;
    pub const USER: u8 = 44;
    pub const BELL: u8 = 45;
    pub const PALETTE: u8 = 46;
    pub const FONT: u8 = 47;
    pub const KEYBOARD: u8 = 48;
    pub const COMMAND: u8 = 49;
    pub const POWER: u8 = 50;
    pub const MENU: u8 = 51;
    pub const SUN: u8 = 52;
    pub const MOON: u8 = 53;
    pub const VOLUME: u8 = 54;
    pub const MUSIC: u8 = 55;
    pub const VIDEO: u8 = 56;
    pub const STOP: u8 = 57;
    pub const QUESTION: u8 = 58;
    pub const WARNING: u8 = 59;
    pub const CHEVRON_RIGHT: u8 = 60;

    /// Icon names in `icons.txt`, by number.
    pub const NAMES: [&str; 61] = [
        "", "cut", "copy", "paste", "undo", "redo", "trash", "edit", "file", "file-text",
        "folder", "folder-open", "save", "search", "refresh", "info", "settings", "terminal", "link", "image",
        "download", "upload", "globe", "tab", "split", "pin", "eye", "lock", "star", "heart",
        "play", "pause", "close", "plus", "minus", "check", "more", "list", "grid", "arrow-left",
        "arrow-right", "arrow-up", "arrow-down", "home", "user", "bell", "palette", "font", "keyboard", "command",
        "power", "menu", "sun", "moon", "volume", "music", "video", "stop", "question", "warning",
        "chevron-right",
    ];

    /// The icon's name, or "" for none or an unknown number.
    pub fn name(i: u8) -> &'static str { NAMES.get(i as usize).copied().unwrap_or("") }

    /// The number of the icon called `name` in `icons.txt`, or [`NONE`] when the
    /// menu set has no such icon (toolkits that name icons by text use this).
    pub fn by_name(name: &str) -> u8 {
        if name.is_empty() { return NONE; }
        NAMES.iter().position(|n| *n == name).map_or(NONE, |i| i as u8)
    }
}

/// Up to `N` bytes of UTF-8 text. Control characters become spaces; a cut never
/// splits a character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Text<const N: usize> {
    bytes: [u8; N],
    len: u8,
}

impl<const N: usize> Text<N> {
    pub const EMPTY: Self = Self { bytes: [0; N], len: 0 };

    pub fn new(s: &str) -> Self {
        let mut t = Self::EMPTY;
        t.set(s.as_bytes());
        t
    }

    /// Takes the longest whole-character prefix of `b` that fits.
    pub fn set(&mut self, b: &[u8]) {
        let mut cut = b.len().min(N);
        while cut > 0 && cut < b.len() && b[cut] & 0xC0 == 0x80 { cut -= 1; }
        let s = match core::str::from_utf8(&b[..cut]) {
            Ok(s) => s,
            Err(e) => core::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or(""),
        };
        self.bytes = [0; N];
        let mut n = 0;
        for c in s.chars() {
            let c = if c.is_control() { ' ' } else { c };
            let mut buf = [0u8; 4];
            let e = c.encode_utf8(&mut buf).as_bytes();
            if n + e.len() > N { break; }
            self.bytes[n..n + e.len()].copy_from_slice(e);
            n += e.len();
        }
        self.len = n as u8;
    }

    pub fn as_bytes(&self) -> &[u8] { &self.bytes[..(self.len as usize).min(N)] }
    pub fn as_str(&self) -> &str { core::str::from_utf8(self.as_bytes()).unwrap_or("") }
    pub fn is_empty(&self) -> bool { self.len == 0 }

    /// Places of the text in on-screen character cells: wide (CJK, Hangul, kana,
    /// emoji) characters count two.
    pub fn cells(&self) -> usize { cells(self.as_str()) }
}

/// Character cells of `s` (see [`Text::cells`]).
pub fn cells(s: &str) -> usize {
    s.chars().map(|c| if (c as u32) >= 0x1100 && wide(c as u32) { 2 } else { 1 }).sum()
}

const fn wide(c: u32) -> bool {
    matches!(c, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1FAFF | 0x20000..=0x3FFFD)
}

/// One row of a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: Text<LABEL_BYTES>,
    /// A shortcut shown on the right (`Ctrl+C`).
    pub hint: Text<HINT_BYTES>,
    /// What the owner hears when this row is chosen.
    pub id: u16,
    /// An [`icon`] number, 0 for none.
    pub icon: u8,
    /// [`DISABLED`] | [`CHECKED`] | ...
    pub flags: u8,
    /// [`TOP`], or the row whose submenu this row is in.
    pub parent: u8,
    /// A colour dot (`0xRRGGBB`) in the icon column when bit 24 is set.
    pub swatch: u32,
}

impl Item {
    pub const EMPTY: Self = Self { label: Text::EMPTY, hint: Text::EMPTY, id: 0, icon: 0, flags: 0, parent: TOP, swatch: 0 };
    pub const fn has(&self, flag: u8) -> bool { self.flags & flag != 0 }
    /// A row one can pick or open (not a separator, header or greyed-out row).
    pub const fn selectable(&self) -> bool { self.flags & (SEPARATOR | HEADER | DISABLED) == 0 }
    pub const fn is_line(&self) -> bool { self.flags & SEPARATOR != 0 }
    /// Something sits in the icon column: an icon, a check mark or a swatch.
    pub const fn marked(&self) -> bool { self.icon != 0 || self.flags & CHECKED != 0 || self.swatch >> 24 != 0 }
}

/// Where the menu opens: a point (`w == h == 0`, a right-click), or a rectangle the
/// menu hangs below (a button, a word with a spelling suggestion). Window pixels
/// on the program wire; screen pixels once the Shell has placed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Anchor {
    pub x: i16,
    pub y: i16,
    pub w: u16,
    pub h: u16,
}

impl Anchor {
    pub const fn point(x: i32, y: i32) -> Self { Self { x: clamp16(x), y: clamp16(y), w: 0, h: 0 } }
    pub const fn rect(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x: clamp16(x), y: clamp16(y), w: if w > 0xFFFF { 0xFFFF } else { w as u16 }, h: if h > 0xFFFF { 0xFFFF } else { h as u16 } }
    }
    pub const fn is_point(&self) -> bool { self.w == 0 && self.h == 0 }
    const fn wire(self) -> u64 { self.x as u16 as u64 | (self.y as u16 as u64) << 16 | (self.w as u64) << 32 | (self.h as u64) << 48 }
    const fn decode(w: u64) -> Self { Self { x: w as u16 as i16, y: (w >> 16) as u16 as i16, w: (w >> 32) as u16, h: (w >> 48) as u16 } }
}

const fn clamp16(v: i32) -> i16 { if v < i16::MIN as i32 { i16::MIN } else if v > i16::MAX as i32 { i16::MAX } else { v as i16 } }

/// A whole menu, with its submenus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Menu {
    pub items: [Item; MAX_ITEMS],
    pub count: u8,
    /// The owner's number for this menu, told back with the answer.
    pub token: u32,
    /// The owner's accent (`0xRRGGBB`) when bit 24 is set; otherwise the desktop's.
    pub accent: u32,
    pub anchor: Anchor,
}

/// A row being added to a [`Menu`]; set its details with the chained calls.
pub struct Row<'a> {
    menu: &'a mut Menu,
    index: u8,
}

impl Row<'_> {
    fn item(&mut self) -> Option<&mut Item> {
        let i = self.index as usize;
        if i < self.menu.count as usize { Some(&mut self.menu.items[i]) } else { None }
    }
    /// The row's place, for [`Menu::child`]; [`NONE`] when the menu was full.
    pub fn index(&self) -> u8 { self.index }
    pub fn hint(mut self, h: &str) -> Self { if let Some(i) = self.item() { i.hint = Text::new(h); } self }
    pub fn icon(mut self, n: u8) -> Self { if let Some(i) = self.item() { i.icon = n; } self }
    pub fn flag(mut self, f: u8, on: bool) -> Self { if let Some(i) = self.item() { if on { i.flags |= f } else { i.flags &= !f } } self }
    pub fn enabled(self, on: bool) -> Self { self.flag(DISABLED, !on) }
    pub fn checked(self, on: bool) -> Self { self.flag(CHECKED, on) }
    /// A radio row: a dot when `on`.
    pub fn radio(self, on: bool) -> Self { self.flag(RADIO, true).flag(CHECKED, on) }
    pub fn danger(self) -> Self { self.flag(DANGER, true) }
    pub fn default(self) -> Self { self.flag(DEFAULT, true) }
    pub fn swatch(mut self, rgb: u32) -> Self { if let Some(i) = self.item() { i.swatch = 1 << 24 | (rgb & 0xFF_FFFF); } self }
}

impl Menu {
    pub const fn new() -> Self { Self { items: [Item::EMPTY; MAX_ITEMS], count: 0, token: 0, accent: 0, anchor: Anchor { x: 0, y: 0, w: 0, h: 0 } } }

    pub fn at(mut self, anchor: Anchor) -> Self { self.anchor = anchor; self }
    pub fn token(mut self, t: u32) -> Self { self.token = t; self }
    /// The owner's own accent colour for the highlight (each app has one).
    pub fn accent(mut self, rgb: u32) -> Self { self.accent = 1 << 24 | (rgb & 0xFF_FFFF); self }

    pub fn items(&self) -> &[Item] { &self.items[..(self.count as usize).min(MAX_ITEMS)] }
    pub fn get(&self, i: u8) -> Option<&Item> { self.items().get(i as usize) }

    fn push(&mut self, parent: u8, id: u16, label: &str, flags: u8) -> Row<'_> {
        let n = self.count as usize;
        if n >= MAX_ITEMS || (parent != TOP && parent as usize >= n) {
            return Row { menu: self, index: NONE };
        }
        self.items[n] = Item { label: Text::new(label), parent, id, flags, ..Item::EMPTY };
        self.count += 1;
        Row { menu: self, index: n as u8 }
    }
    /// A row on the menu itself.
    pub fn item(&mut self, id: u16, label: &str) -> Row<'_> { self.push(TOP, id, label, 0) }
    /// A row in the submenu of row `parent`.
    pub fn child(&mut self, parent: u8, id: u16, label: &str) -> Row<'_> {
        if parent == NONE { return Row { menu: self, index: NONE }; }
        self.push(parent, id, label, 0)
    }
    /// A row that opens a submenu; add its rows with [`Menu::child`] and its index.
    pub fn submenu(&mut self, parent: u8, label: &str) -> Row<'_> { self.push(parent, 0, label, 0) }
    pub fn separator(&mut self, parent: u8) { let _ = self.push(parent, 0, "", SEPARATOR); }
    pub fn header(&mut self, parent: u8, label: &str) { let _ = self.push(parent, 0, label, HEADER); }

    /// Marks the rows that have rows of their own ([`SUBMENU`]). Call before sending.
    pub fn finish(&mut self) {
        for i in 0..self.count as usize { self.items[i].flags &= !SUBMENU; }
        for i in 0..self.count as usize {
            let p = self.items[i].parent;
            if p != TOP && (p as usize) < i { self.items[p as usize].flags |= SUBMENU; }
        }
    }

    /// Depth of row `i`: 0 on the menu itself.
    pub fn depth(&self, i: u8) -> usize {
        let mut d = 0;
        let mut p = self.get(i).map_or(TOP, |it| it.parent);
        while p != TOP && d <= MAX_DEPTH {
            d += 1;
            p = self.get(p).map_or(TOP, |it| it.parent);
        }
        d
    }

    /// True when the menu can be shown: parents come before their rows, are rows
    /// one can open, submenus go no deeper than [`MAX_DEPTH`], and something on the
    /// menu itself can be picked.
    pub fn valid(&self) -> bool {
        if self.count == 0 || self.count as usize > MAX_ITEMS { return false; }
        for (i, it) in self.items().iter().enumerate() {
            if it.parent != TOP {
                let Some(p) = self.get(it.parent) else { return false };
                if it.parent as usize >= i || p.flags & (SEPARATOR | HEADER) != 0 { return false; }
                if self.depth(i as u8) >= MAX_DEPTH { return false; }
            }
        }
        self.items().iter().any(|it| it.parent == TOP && it.selectable())
    }

    /// FNV-1a over everything shown, checked when a menu arrives in pieces.
    pub fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        let mut eat = |b: u8| { h ^= b as u64; h = h.wrapping_mul(0x0100_0000_01b3); };
        eat(self.count);
        for b in self.token.to_le_bytes() { eat(b); }
        for b in self.accent.to_le_bytes() { eat(b); }
        for b in self.anchor.wire().to_le_bytes() { eat(b); }
        for it in self.items() {
            for &b in it.label.as_bytes() { eat(b); }
            eat(0xFE);
            for &b in it.hint.as_bytes() { eat(b); }
            eat(0xFD);
            for b in it.id.to_le_bytes() { eat(b); }
            eat(it.icon);
            eat(it.flags & !SUBMENU);
            eat(it.parent);
            for b in it.swatch.to_le_bytes() { eat(b); }
        }
        h
    }

    /// The first row with this id (Shell menus act on ids).
    pub fn find(&self, id: u16) -> Option<u8> { self.items().iter().position(|it| it.id == id && it.selectable()).map(|i| i as u8) }
}

impl Default for Menu { fn default() -> Self { Self::new() } }

// ── Wire ────────────────────────────────────────────────────────────────────
//
// Three words per message; the phase is the top byte of the first.
// BEGIN  w0 = 1<<56 | count<<48 | token        w1 = anchor   w2 = accent
// ITEM   w0 = 2<<56 | index<<48 | parent<<40 | flags<<32 | icon<<24 | id
//        w1 = swatch
// TEXT   w0 = 3<<56 | index<<48 | field<<40 | offset<<32 | len<<24
//        w1, w2 = up to 16 bytes, little-endian (field 0 label, 1 hint)
// COMMIT w0 = 4<<56 | count<<48 | token        w1 = Menu::hash
// CLOSE  w0 = 5<<56 | token                    (the owner takes its menu back)
// STATE  w0 = 6<<56 | depth<<48 | levels<<24 | hover   w1 = top   (Display only)
// HIDE   w0 = 7<<56                                             (Display only)

pub const BEGIN: u8 = 1;
pub const ITEM: u8 = 2;
pub const TEXT: u8 = 3;
pub const COMMIT: u8 = 4;
pub const CLOSE: u8 = 5;
pub const STATE: u8 = 6;
pub const HIDE: u8 = 7;

const fn phase(p: u8) -> u64 { (p as u64) << 56 }

fn text_calls(index: u8, field: u8, b: &[u8], f: &mut impl FnMut([u64; 3]) -> bool) -> bool {
    let mut off = 0;
    while off < b.len() {
        let n = (b.len() - off).min(PIECE);
        let mut buf = [0u8; PIECE];
        buf[..n].copy_from_slice(&b[off..off + n]);
        let w1 = u64::from_le_bytes(buf[..8].try_into().unwrap_or([0; 8]));
        let w2 = u64::from_le_bytes(buf[8..].try_into().unwrap_or([0; 8]));
        let w0 = phase(TEXT) | (index as u64) << 48 | (field as u64) << 40 | (off as u64) << 32 | (n as u64) << 24;
        if !f([w0, w1, w2]) { return false; }
        off += n;
    }
    true
}

/// Sends `m` as messages through `f` (BEGIN, each row and its text, COMMIT).
/// False as soon as one is refused.
pub fn calls(m: &Menu, mut f: impl FnMut([u64; 3]) -> bool) -> bool {
    if !f([phase(BEGIN) | (m.count as u64) << 48 | m.token as u64, m.anchor.wire(), m.accent as u64]) { return false; }
    for (i, it) in m.items().iter().enumerate() {
        let w0 = phase(ITEM) | (i as u64) << 48 | (it.parent as u64) << 40 | (it.flags as u64) << 32 | (it.icon as u64) << 24 | it.id as u64;
        if !f([w0, it.swatch as u64, 0]) { return false; }
        if !text_calls(i as u8, 0, it.label.as_bytes(), &mut f) { return false; }
        if !text_calls(i as u8, 1, it.hint.as_bytes(), &mut f) { return false; }
    }
    f([phase(COMMIT) | (m.count as u64) << 48 | m.token as u64, m.hash(), 0])
}

/// The message that takes back the menu sent with `token`.
pub const fn close_call(token: u32) -> [u64; 3] { [phase(CLOSE) | token as u64, 0, 0] }

/// What one message did to a [`Receiver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    /// A piece of a menu still coming.
    Piece,
    /// The whole menu arrived and checks out.
    Menu,
    /// The owner took back its menu `token`.
    Close(u32),
    /// A Display state word.
    State(View),
    Hide,
    /// Out of order, out of range or failed its hash: the menu so far is dropped.
    Bad,
}

/// Puts a menu back together from its messages.
#[derive(Clone, Copy, Debug)]
pub struct Receiver {
    pub menu: Menu,
    /// Raw label/hint bytes as they arrive (cleaned on commit).
    label: [[u8; LABEL_BYTES]; MAX_ITEMS],
    label_len: [u8; MAX_ITEMS],
    hint: [[u8; HINT_BYTES]; MAX_ITEMS],
    hint_len: [u8; MAX_ITEMS],
    began: bool,
}

impl Receiver {
    pub const fn new() -> Self {
        Self { menu: Menu::new(), label: [[0; LABEL_BYTES]; MAX_ITEMS], label_len: [0; MAX_ITEMS], hint: [[0; HINT_BYTES]; MAX_ITEMS], hint_len: [0; MAX_ITEMS], began: false }
    }

    fn bad(&mut self) -> Received { self.began = false; Received::Bad }

    pub fn push(&mut self, w: [u64; 3]) -> Received {
        let p = (w[0] >> 56) as u8;
        match p {
            BEGIN => {
                let count = (w[0] >> 48) as u8;
                if count as usize > MAX_ITEMS || count == 0 || (w[0] >> 32) & 0xFFFF != 0 { return self.bad(); }
                self.menu = Menu::new();
                self.menu.count = count;
                self.menu.token = w[0] as u32;
                self.menu.anchor = Anchor::decode(w[1]);
                self.menu.accent = (w[2] as u32) & 0x01FF_FFFF;
                self.label_len = [0; MAX_ITEMS];
                self.hint_len = [0; MAX_ITEMS];
                self.began = true;
                Received::Piece
            }
            ITEM => {
                let i = (w[0] >> 48) as u8 as usize;
                if !self.began || i >= self.menu.count as usize { return self.bad(); }
                let it = &mut self.menu.items[i];
                it.parent = (w[0] >> 40) as u8;
                it.flags = (w[0] >> 32) as u8 & !SUBMENU;
                it.icon = (w[0] >> 24) as u8;
                it.id = w[0] as u16;
                it.swatch = (w[1] as u32) & 0x01FF_FFFF;
                if (w[0] >> 16) & 0xFF != 0 || it.icon as usize >= icon::NAMES.len() { return self.bad(); }
                Received::Piece
            }
            TEXT => {
                let i = (w[0] >> 48) as u8 as usize;
                let field = (w[0] >> 40) as u8;
                let off = (w[0] >> 32) as u8 as usize;
                let n = (w[0] >> 24) as u8 as usize;
                if !self.began || i >= self.menu.count as usize || n == 0 || n > PIECE || w[0] & 0xFF_FFFF != 0 { return self.bad(); }
                let mut buf = [0u8; PIECE];
                buf[..8].copy_from_slice(&w[1].to_le_bytes());
                buf[8..].copy_from_slice(&w[2].to_le_bytes());
                let (dst, len): (&mut [u8], &mut u8) = match field {
                    0 => (&mut self.label[i][..], &mut self.label_len[i]),
                    1 => (&mut self.hint[i][..], &mut self.hint_len[i]),
                    _ => return self.bad(),
                };
                // Pieces come in order, each right after the last.
                if off != *len as usize || off + n > dst.len() { return self.bad(); }
                dst[off..off + n].copy_from_slice(&buf[..n]);
                *len = (off + n) as u8;
                Received::Piece
            }
            COMMIT => {
                if !self.began || (w[0] >> 48) as u8 != self.menu.count || w[0] as u32 != self.menu.token { return self.bad(); }
                for i in 0..self.menu.count as usize {
                    let (ll, hl) = (self.label_len[i] as usize, self.hint_len[i] as usize);
                    self.menu.items[i].label.set(&self.label[i][..ll]);
                    self.menu.items[i].hint.set(&self.hint[i][..hl]);
                }
                if self.menu.hash() != w[1] || !self.menu.valid() { return self.bad(); }
                self.menu.finish();
                self.began = false;
                Received::Menu
            }
            CLOSE => Received::Close(w[0] as u32),
            STATE => match View::decode(w) { Some(v) => Received::State(v), None => Received::Bad },
            HIDE => Received::Hide,
            _ => Received::Bad,
        }
    }
}

impl Default for Receiver { fn default() -> Self { Self::new() } }

/// What became of a program's menu (Shell -> program, `OP_RUFFLE_EVENT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Row `id` was chosen.
    Chosen { token: u32, id: u16 },
    /// The menu closed with nothing chosen (Esc, a click elsewhere, focus moved).
    Dismissed { token: u32 },
    /// Not shown: the window is not focused, nothing was clicked or pressed in it
    /// just before, or the menu was malformed.
    Refused { token: u32 },
}

impl Event {
    pub const fn wire(self) -> [u64; 3] {
        match self {
            Event::Chosen { token, id } => [1 << 56 | token as u64, id as u64, 0],
            Event::Dismissed { token } => [2 << 56 | token as u64, 0, 0],
            Event::Refused { token } => [3 << 56 | token as u64, 0, 0],
        }
    }
    pub const fn decode(w: [u64; 3]) -> Option<Self> {
        let token = w[0] as u32;
        if (w[0] >> 32) & 0xFF_FFFF != 0 { return None; }
        match (w[0] >> 56) as u8 {
            1 if w[1] <= 0xFFFF => Some(Event::Chosen { token, id: w[1] as u16 }),
            2 => Some(Event::Dismissed { token }),
            3 => Some(Event::Refused { token }),
            _ => None,
        }
    }
    pub const fn token(self) -> u32 { match self { Event::Chosen { token, .. } | Event::Dismissed { token } | Event::Refused { token } => token } }
}

// ── Navigation ──────────────────────────────────────────────────────────────

/// Which panels are open and which row of each is lit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Nav {
    /// Panels open (1 = the menu alone).
    pub depth: u8,
    /// The row each panel is the submenu of ([`TOP`] for the menu).
    pub levels: [u8; MAX_DEPTH],
    /// The lit row in each panel ([`NONE`] for none).
    pub hover: [u8; MAX_DEPTH],
}

/// Keys a menu understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
    Escape,
    /// A letter or digit: the next row starting with it.
    Char(u8),
}

/// What a key, a move or a click did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    None,
    /// Something lit or opened: draw again.
    Changed,
    /// Row `index` was chosen; the menu closes.
    Chose(u8),
    /// The menu closes with nothing chosen.
    Closed,
}

impl Nav {
    pub const fn new() -> Self { Self { depth: 1, levels: [TOP; MAX_DEPTH], hover: [NONE; MAX_DEPTH] } }

    /// Opened from the keyboard (Menu key, Shift+F10): the first row is lit.
    pub fn keyboard(m: &Menu) -> Self {
        let mut n = Self::new();
        n.hover[0] = first(m, TOP, true).unwrap_or(NONE);
        n
    }

    fn deepest(&self) -> usize { (self.depth.max(1) as usize - 1).min(MAX_DEPTH - 1) }

    fn open_sub(&mut self, m: &Menu, level: usize, row: u8, light_first: bool) -> bool {
        let Some(it) = m.get(row) else { return false };
        if !it.has(SUBMENU) || !it.selectable() || level + 1 >= MAX_DEPTH { return false; }
        self.depth = (level + 2) as u8;
        self.levels[level + 1] = row;
        self.hover[level + 1] = if light_first { first(m, row, true).unwrap_or(NONE) } else { NONE };
        for l in level + 2..MAX_DEPTH { self.levels[l] = TOP; self.hover[l] = NONE; }
        true
    }

    fn close_to(&mut self, depth: usize) {
        let depth = depth.clamp(1, MAX_DEPTH);
        for l in depth..MAX_DEPTH { self.levels[l] = TOP; self.hover[l] = NONE; }
        self.depth = depth as u8;
    }

    pub fn key(&mut self, m: &Menu, k: Key) -> Outcome {
        let l = self.deepest();
        let parent = self.levels[l];
        let cur = self.hover[l];
        match k {
            Key::Down | Key::Up => {
                let next = step(m, parent, cur, k == Key::Down);
                if next == NONE || next == cur { return Outcome::None; }
                self.hover[l] = next;
                self.close_to(l + 1);
                Outcome::Changed
            }
            Key::Home | Key::End => {
                let at = if k == Key::Home { first(m, parent, true) } else { first(m, parent, false) };
                match at { Some(i) if i != cur => { self.hover[l] = i; self.close_to(l + 1); Outcome::Changed } _ => Outcome::None }
            }
            Key::Right => if cur != NONE && self.open_sub(m, l, cur, true) { Outcome::Changed } else { Outcome::None },
            Key::Left => if l > 0 { self.close_to(l); Outcome::Changed } else { Outcome::None },
            Key::Escape => if l > 0 { self.close_to(l); Outcome::Changed } else { Outcome::Closed },
            Key::Enter => {
                let Some(it) = m.get(cur) else { return Outcome::None };
                if !it.selectable() { return Outcome::None; }
                if it.has(SUBMENU) { return if self.open_sub(m, l, cur, true) { Outcome::Changed } else { Outcome::None }; }
                Outcome::Chose(cur)
            }
            Key::Char(c) => {
                let want = c.to_ascii_lowercase();
                let n = m.count;
                let start = if cur == NONE { 0 } else { cur.wrapping_add(1) };
                for k in 0..n {
                    let i = ((start as u16 + k as u16) % n as u16) as u8;
                    let Some(it) = m.get(i) else { continue };
                    if it.parent != parent || !it.selectable() { continue; }
                    if it.label.as_bytes().first().is_some_and(|b| b.to_ascii_lowercase() == want) {
                        if i == cur { return Outcome::None; }
                        self.hover[l] = i;
                        self.close_to(l + 1);
                        return Outcome::Changed;
                    }
                }
                Outcome::None
            }
        }
    }

    /// The pointer moved to (x, y): light the row under it and open its submenu.
    pub fn pointer(&mut self, m: &Menu, g: &Geometry, x: i32, y: i32) -> Outcome {
        let before = *self;
        match g.hit(m, x, y) {
            Hit::Row { level, index } => {
                let level = level as usize;
                self.hover[level] = if m.get(index).is_some_and(|it| it.selectable()) { index } else { NONE };
                let open_here = self.depth as usize > level + 1 && self.levels[level + 1] == index;
                if !open_here {
                    self.close_to(level + 1);
                    let _ = self.open_sub(m, level, index, false);
                }
            }
            Hit::Panel { level } => {
                // Over a separator or padding: the open submenu stays.
                let level = level as usize;
                if self.depth as usize == level + 1 { self.hover[level] = NONE; }
            }
            Hit::Outside => {
                let l = self.deepest();
                if self.hover[l] != NONE && !m.get(self.hover[l]).is_some_and(|it| it.has(SUBMENU)) { self.hover[l] = NONE; }
            }
        }
        if *self == before { Outcome::None } else { Outcome::Changed }
    }

    /// A press at (x, y).
    pub fn press(&mut self, m: &Menu, g: &Geometry, x: i32, y: i32) -> Outcome {
        match g.hit(m, x, y) {
            Hit::Row { level, index } => {
                let Some(it) = m.get(index) else { return Outcome::None };
                if !it.selectable() { return Outcome::None; }
                if it.has(SUBMENU) {
                    let level = level as usize;
                    self.hover[level] = index;
                    self.close_to(level + 1);
                    return if self.open_sub(m, level, index, false) { Outcome::Changed } else { Outcome::None };
                }
                Outcome::Chose(index)
            }
            Hit::Panel { .. } => Outcome::None,
            Hit::Outside => Outcome::Closed,
        }
    }

    /// A release at (x, y) after pressing to open and dragging onto a row (as on
    /// macOS and KDE): picks a row; elsewhere nothing.
    pub fn release(&mut self, m: &Menu, g: &Geometry, x: i32, y: i32) -> Outcome {
        match g.hit(m, x, y) {
            Hit::Row { index, .. } if m.get(index).is_some_and(|it| it.selectable() && !it.has(SUBMENU)) => Outcome::Chose(index),
            _ => Outcome::None,
        }
    }

    /// The lit row of the deepest panel.
    pub fn lit(&self) -> u8 { self.hover[self.deepest()] }
}

impl Default for Nav { fn default() -> Self { Self::new() } }

/// The first (or last) row one can pick under `parent`.
fn first(m: &Menu, parent: u8, from_top: bool) -> Option<u8> {
    let it = m.items().iter().enumerate().filter(|(_, it)| it.parent == parent && it.selectable());
    if from_top { it.map(|(i, _)| i as u8).next() } else { it.map(|(i, _)| i as u8).last() }
}

/// The next row one can pick under `parent` after (or before) `cur`, wrapping.
fn step(m: &Menu, parent: u8, cur: u8, down: bool) -> u8 {
    let n = m.count as i32;
    if n == 0 { return NONE; }
    let start = if cur == NONE { if down { -1 } else { n } } else { cur as i32 };
    for k in 1..=n {
        let i = if down { (start + k).rem_euclid(n) } else { (start - k).rem_euclid(n) };
        let it = &m.items[i as usize];
        if it.parent == parent && it.selectable() { return i as u8; }
    }
    NONE
}

/// Display's state word (Shell -> Display).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View {
    pub nav: Nav,
    /// Screen rows above this belong to the SilkBar: the menu stays below.
    pub top: u16,
}

impl View {
    pub fn wire(&self) -> [u64; 3] {
        let n = &self.nav;
        let levels = n.levels[0] as u64 | (n.levels[1] as u64) << 8 | (n.levels[2] as u64) << 16;
        let hover = n.hover[0] as u64 | (n.hover[1] as u64) << 8 | (n.hover[2] as u64) << 16;
        [phase(STATE) | (n.depth as u64) << 48 | levels << 24 | hover, self.top as u64, 0]
    }
    pub fn decode(w: [u64; 3]) -> Option<Self> {
        let depth = (w[0] >> 48) as u8;
        if (w[0] >> 56) as u8 != STATE || depth == 0 || depth as usize > MAX_DEPTH || w[1] > 0xFFFF { return None; }
        let b = |v: u64, i: u32| (v >> (8 * i)) as u8;
        let levels = (w[0] >> 24) & 0xFF_FFFF;
        let hover = w[0] & 0xFF_FFFF;
        Some(View { nav: Nav { depth, levels: [b(levels, 0), b(levels, 1), b(levels, 2)], hover: [b(hover, 0), b(hover, 1), b(hover, 2)] }, top: w[1] as u16 })
    }
}

pub const fn hide_call() -> [u64; 3] { [phase(HIDE), 0, 0] }

// ── Geometry ────────────────────────────────────────────────────────────────
//
// Logical pixels, times the scale. Text widths are estimated from character
// cells (Display measures the real text and cuts it with an ellipsis if it
// would run past), so the Shell and Display agree without fonts.

/// (x, y, w, h) in screen pixels.
pub type Rect = (i32, i32, i32, i32);

pub const ROW: i32 = 26;
pub const LINE_ROW: i32 = 9;
pub const HEADER_ROW: i32 = 24;
/// Space above the first and below the last row.
pub const PAD: i32 = 5;
/// Rows' highlight stands this far in from the panel's sides.
pub const INSET: i32 = 5;
pub const RADIUS: i32 = 10;
pub const ROW_RADIUS: i32 = 6;
/// Icon column, check marks and swatches.
pub const ICON: i32 = 16;
pub const ICON_COL: i32 = 30;
/// Left text margin when no row has an icon.
pub const TEXT_LEFT: i32 = 14;
pub const TEXT_RIGHT: i32 = 14;
pub const HINT_GAP: i32 = 28;
pub const ARROW_COL: i32 = 18;
/// Estimated width of one character cell of UI text (13 px Geist).
pub const CELL: i32 = 7;
pub const MIN_W: i32 = 190;
pub const MAX_W: i32 = 440;
/// Distance kept from the screen's edges.
pub const MARGIN: i32 = 6;
/// A submenu overlaps its parent by this much.
pub const OVERLAP: i32 = 4;
/// Soft shadow reach around a panel (drawn by Display, not hit).
pub const SHADOW: i32 = 16;

/// The screen the menu shows on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    pub w: i32,
    pub h: i32,
    /// SilkBar height: menus stay below it.
    pub top: i32,
    pub scale: i32,
}

/// One open panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Panel {
    pub parent: u8,
    pub rect: Rect,
    /// Rows past this y are cut (a menu taller than the screen).
    pub bottom: i32,
    /// Whether rows here keep an icon column.
    pub icons: bool,
}

/// Where each open panel sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub panels: [Option<Panel>; MAX_DEPTH],
    pub scale: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Outside,
    /// Inside panel `level` but on no row (padding, separator, header).
    Panel { level: u8 },
    Row { level: u8, index: u8 },
}

/// Height of row `it` (logical pixels).
pub const fn row_h(it: &Item) -> i32 { if it.flags & SEPARATOR != 0 { LINE_ROW } else if it.flags & HEADER != 0 { HEADER_ROW } else { ROW } }

/// True when row `i` takes a place in its panel: a separator shows only between
/// two other rows, and never twice in a row.
pub fn visible(m: &Menu, i: u8) -> bool {
    let Some(it) = m.get(i) else { return false };
    if !it.is_line() { return true; }
    let p = it.parent;
    let sib = |j: usize| m.items[j].parent == p;
    let before = (0..i as usize).rev().find(|&j| sib(j));
    let after = (i as usize + 1..m.count as usize).any(|j| sib(j) && !m.items[j].is_line());
    match before { Some(j) => !m.items[j].is_line() && after, None => false }
}

/// Size of the panel of `parent`'s rows (screen pixels), and whether it has an
/// icon column.
pub fn panel_size(m: &Menu, parent: u8, scale: i32) -> (i32, i32, bool) {
    let mut h = 2 * PAD;
    let mut label = 0usize;
    let mut hint = 0usize;
    let mut icons = false;
    let mut arrow = false;
    for (i, it) in m.items().iter().enumerate() {
        if it.parent != parent || !visible(m, i as u8) { continue; }
        h += row_h(it);
        label = label.max(it.label.cells());
        hint = hint.max(it.hint.cells());
        icons |= it.marked();
        arrow |= it.has(SUBMENU);
    }
    let left = if icons { ICON_COL } else { TEXT_LEFT };
    let mut w = INSET + left + label as i32 * CELL + TEXT_RIGHT + INSET;
    if hint > 0 { w += HINT_GAP + hint as i32 * CELL; }
    if arrow { w += ARROW_COL; }
    (w.clamp(MIN_W, MAX_W) * scale, h * scale, icons)
}

impl Geometry {
    /// Places the open panels of `nav` on `screen` (anchor in screen pixels).
    pub fn new(m: &Menu, nav: &Nav, screen: Screen) -> Self {
        let s = screen.scale.max(1);
        let mut g = Geometry { panels: [None; MAX_DEPTH], scale: s };
        let margin = MARGIN * s;
        let (lo_x, hi_x) = (margin, (screen.w - margin).max(margin));
        let (lo_y, hi_y) = (screen.top + margin, (screen.h - margin).max(screen.top + margin));
        for level in 0..(nav.depth as usize).min(MAX_DEPTH) {
            let parent = nav.levels[level];
            let (w, h, icons) = panel_size(m, parent, s);
            let w = w.min(hi_x - lo_x);
            let (x, y) = if level == 0 {
                let a = m.anchor;
                let (ax, ay, aw, ah) = (a.x as i32, a.y as i32, a.w as i32, a.h as i32);
                let x = if a.is_point() {
                    // Right of the pointer, or left of it at the right edge.
                    if ax + 1 + w <= hi_x { ax + 1 } else { ax - w - 1 }
                } else if ax + w <= hi_x { ax } else { ax + aw - w };
                let below = if a.is_point() { ay + 1 } else { ay + ah };
                let y = if below + h <= hi_y { below } else if ay - h >= lo_y { ay - h } else { hi_y - h };
                (x, y)
            } else {
                let Some(p) = g.panels[level - 1] else { break };
                let Some(r) = g.row_rect(m, level - 1, parent) else { break };
                let right = p.rect.0 + p.rect.2 - OVERLAP * s;
                let x = if right + w <= hi_x { right } else { p.rect.0 - w + OVERLAP * s };
                (x, r.1 - PAD * s)
            };
            let x = x.clamp(lo_x, (hi_x - w).max(lo_x));
            let y = y.clamp(lo_y, (hi_y - h).max(lo_y));
            let h = h.min(hi_y - y);
            g.panels[level] = Some(Panel { parent, rect: (x, y, w, h), bottom: y + h - PAD * s, icons });
        }
        g
    }

    /// Rectangle of row `index` in panel `level` (full panel width), if shown.
    pub fn row_rect(&self, m: &Menu, level: usize, index: u8) -> Option<Rect> {
        let p = self.panels.get(level).copied().flatten()?;
        let s = self.scale;
        let mut y = p.rect.1 + PAD * s;
        for (i, it) in m.items().iter().enumerate() {
            if it.parent != p.parent || !visible(m, i as u8) { continue; }
            let h = row_h(it) * s;
            if i as u8 == index {
                return (y + h <= p.bottom + PAD * s).then_some((p.rect.0, y, p.rect.2, h));
            }
            y += h;
        }
        None
    }

    /// Every shown row of panel `level`: (index, rect).
    pub fn rows<'a>(&'a self, m: &'a Menu, level: usize) -> impl Iterator<Item = (u8, Rect)> + 'a {
        let p = self.panels.get(level).copied().flatten();
        let s = self.scale;
        let mut y = p.map_or(0, |p| p.rect.1 + PAD * s);
        m.items().iter().enumerate().filter_map(move |(i, it)| {
            let p = p?;
            if it.parent != p.parent || !visible(m, i as u8) { return None; }
            let h = row_h(it) * s;
            let r = (p.rect.0, y, p.rect.2, h);
            y += h;
            (r.1 + h <= p.bottom + PAD * s).then_some((i as u8, r))
        })
    }

    /// What is under (x, y): the deepest panel wins where they overlap.
    pub fn hit(&self, m: &Menu, x: i32, y: i32) -> Hit {
        for level in (0..MAX_DEPTH).rev() {
            let Some(p) = self.panels[level] else { continue };
            let (px, py, pw, ph) = p.rect;
            if x < px || y < py || x >= px + pw || y >= py + ph { continue; }
            for (i, r) in self.rows(m, level) {
                if y >= r.1 && y < r.1 + r.3 {
                    let it = &m.items[i as usize];
                    return if it.flags & (SEPARATOR | HEADER) != 0 { Hit::Panel { level: level as u8 } } else { Hit::Row { level: level as u8, index: i } };
                }
            }
            return Hit::Panel { level: level as u8 };
        }
        Hit::Outside
    }

    /// The union of every panel and its shadow (what Display paints again).
    pub fn bounds(&self) -> Option<Rect> {
        let reach = SHADOW * self.scale;
        let mut out: Option<(i32, i32, i32, i32)> = None;
        for p in self.panels.iter().flatten() {
            let (x, y, w, h) = p.rect;
            let (x0, y0, x1, y1) = (x - reach, y - reach, x + w + reach, y + h + reach);
            out = Some(match out { None => (x0, y0, x1, y1), Some((a, b, c, d)) => (a.min(x0), b.min(y0), c.max(x1), d.max(y1)) });
        }
        out.map(|(x0, y0, x1, y1)| (x0, y0, x1 - x0, y1 - y0))
    }
}

// ── Keys ────────────────────────────────────────────────────────────────────

/// Set-1 key codes the Shell sees.
pub mod keys {
    pub const ESC: u8 = 0x01;
    pub const ENTER: u8 = 0x1C;
    pub const SPACE: u8 = 0x39;
    pub const UP: u8 = 0x48;
    pub const DOWN: u8 = 0x50;
    pub const LEFT: u8 = 0x4B;
    pub const RIGHT: u8 = 0x4D;
    pub const HOME: u8 = 0x47;
    pub const END: u8 = 0x4F;
    pub const F10: u8 = 0x44;
    /// The Menu (application) key.
    pub const MENU: u8 = 0x5D;
    pub const TAB: u8 = 0x0F;
}

/// The menu key for a set-1 code, with `ch` the letter it types (if any).
pub fn key_for(code: u8, ch: Option<u8>) -> Option<Key> {
    Some(match code {
        keys::UP => Key::Up,
        keys::DOWN | keys::TAB => Key::Down,
        keys::LEFT => Key::Left,
        keys::RIGHT => Key::Right,
        keys::HOME => Key::Home,
        keys::END => Key::End,
        keys::ENTER | keys::SPACE => Key::Enter,
        keys::ESC => Key::Escape,
        _ => match ch { Some(c) if c.is_ascii_alphanumeric() => Key::Char(c), _ => return None },
    })
}
