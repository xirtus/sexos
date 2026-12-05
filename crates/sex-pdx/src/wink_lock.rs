// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Wink on the lock screen: "Sign In with Phone".
//!
//! Three parties, none of which trusts more than it must:
//!
//! - **The Shell** owns the lock. It asks Files for a fresh challenge (`sex_config::account`
//!   `CHALLENGE`, which only Settings and the Shell may ask), hands it to the helper, and
//!   hands the phone's answer back to Files (`SIGN_IN`). Only Files' OK opens the lock.
//! - **The helper** (`apps/wink`, program [`HELPER`]) is a hidden run with the network
//!   right. It makes the QR offer, waits for the phone's Bluetooth advert (Files keeps the
//!   ones Cufflinks hears), opens the tunnel, runs the Noise handshake and asks the phone
//!   for an assertion over the Shell's challenge. It cannot open the lock: it only carries
//!   bytes, and Files checks the signature.
//! - **Display** paints the card ([`Layout`]): the button under the password field, and
//!   while a sign-in runs, the Leeloo sheet with the code and what is happening.
//!
//! One opcode each way, the kind in arg0's low byte ([`word`]):
//!
//! | op | from -> to | kinds |
//! |----|------------|-------|
//! | [`OP_WINK`] | Shell -> helper | [`BEGIN`] (two parts of the 32-byte client data hash) |
//! | [`OP_WINK`] | helper -> Shell | [`CODE`] (the `FIDO:/` URL in 16-byte parts), [`STATE`], [`ANSWER`] (the phone's CTAP answer in parts) |
//! | [`OP_LOCK_WINK`] | Shell -> Display | [`MODULES`] (the code, encoded by the Shell: Display has no heap), [`STATE`] (arg1 = [`Sheet::pack`]) |
//!
//! The words, the reassembly and the card's geometry are here, host-tested in
//! `tests/wink_lock.rs`, so the Shell's clicks land where Display paints.

/// Helper <-> Shell.
pub const OP_WINK: u64 = 0x2C4;
/// Shell -> Display.
pub const OP_LOCK_WINK: u64 = 0x2C3;
/// The helper's name in the program store.
pub const HELPER: &[u8] = b"wink";

/// Shell -> helper: arg0 = BEGIN | part << 8 (0 or 1), arg1/arg2 = 16 bytes of the hash.
/// The second part starts a fresh sign-in (a new code).
pub const BEGIN: u8 = 1;
/// The phone's QR URL: arg0 = CODE | part << 8 | length << 16, arg1/arg2 = 16 bytes.
pub const CODE: u8 = 2;
/// helper -> Shell: arg0 = STATE | phase << 8 | why << 16, arg1 = seconds the code has
/// left. Shell -> Display: arg0 = STATE, arg1 = [`Sheet::pack`].
pub const STATE: u8 = 3;
/// helper -> Shell: the phone's answer (CTAP status byte first), arg0 = ANSWER | part << 8
/// | length << 16, arg1/arg2 = 16 bytes.
pub const ANSWER: u8 = 4;

/// Shell -> Display: the code's modules ([`pack_modules`]), arg0 = MODULES | part << 8 |
/// length << 16, arg1/arg2 = 16 bytes.
pub const MODULES: u8 = 5;

/// Bytes a message carries.
pub const PART: usize = 16;
/// Longest code URL (a `FIDO:/` URL is about 180 digits).
pub const URL_MAX: usize = 256;
/// Longest answer (Files takes up to `sex_config::account::BLOB_MAX`).
pub const ANSWER_MAX: usize = 1024;

/// Where a sign-in has got to.
pub mod phase {
    /// No sign-in: the card shows the password field (and the button, with a phone).
    pub const NONE: u8 = 0;
    /// The helper is starting and the challenge is on its way.
    pub const STARTING: u8 = 1;
    /// The code shows: scan it.
    pub const CODE: u8 = 2;
    /// The phone was heard; the tunnel and handshake are under way.
    pub const CONNECTING: u8 = 3;
    /// Waiting for the person to approve on the phone.
    pub const APPROVE: u8 = 4;
    /// The answer is with Files.
    pub const CHECKING: u8 = 5;
    /// Signed in (the lock opens).
    pub const DONE: u8 = 6;
    /// It did not work ([`super::why`] says why); the sheet offers to try again.
    pub const FAILED: u8 = 7;
    pub const LAST: u8 = FAILED;
}

/// Why a sign-in failed, in words the sheet can say ([`why_text`]).
pub mod why {
    pub const NONE: u8 = 0;
    /// No network, or the phone relay could not be reached.
    pub const NETWORK: u8 = 1;
    /// The phone closed the tunnel.
    pub const PHONE_LEFT: u8 = 2;
    /// The phone took too long.
    pub const SLOW: u8 = 3;
    /// Files refused the answer: not a phone of this account, or a bad signature.
    pub const REFUSED: u8 = 4;
    /// The phone has no passkey for this computer.
    pub const NO_PASSKEY: u8 = 5;
    /// The person said no on the phone.
    pub const DECLINED: u8 = 6;
    /// The encrypted home is locked: the password opens it, a phone cannot yet.
    pub const HOME_LOCKED: u8 = 7;
    /// The helper is missing or would not start.
    pub const NO_HELPER: u8 = 8;
    /// Anything else (a malformed frame, a handshake that did not check).
    pub const BROKEN: u8 = 9;
    /// The challenge was too old by the time the answer came.
    pub const EXPIRED: u8 = 10;
    pub const LAST: u8 = EXPIRED;
}

/// Longest packed code: a size byte and one bit a module (up to 89 x 89).
pub const MODULES_MAX: usize = 1024;

/// Packs a `size` x `size` code (`dark(x, y)`) into `out`: the size, then the modules row
/// by row, eight to a byte, low bit first. The length used; 0 when it does not fit.
pub fn pack_modules(size: usize, dark: impl Fn(usize, usize) -> bool, out: &mut [u8; MODULES_MAX]) -> usize {
    let n = 1 + (size * size).div_ceil(8);
    if size == 0 || size > 255 || n > MODULES_MAX { return 0; }
    out[..n].fill(0);
    out[0] = size as u8;
    for y in 0..size { for x in 0..size { if dark(x, y) { let i = y * size + x; out[1 + i / 8] |= 1 << (i % 8); } } }
    n
}
/// A packed code ([`pack_modules`]) to read.
#[derive(Clone, Copy)]
pub struct Modules<'a>(pub &'a [u8]);
impl Modules<'_> {
    pub fn size(&self) -> usize {
        let s = *self.0.first().unwrap_or(&0) as usize;
        if self.0.len() < 1 + (s * s).div_ceil(8) { 0 } else { s }
    }
    pub fn dark(&self, x: usize, y: usize) -> bool {
        let s = self.size();
        if x >= s || y >= s { return false; }
        let i = y * s + x;
        self.0[1 + i / 8] >> (i % 8) & 1 == 1
    }
}

/// The Leeloo look (the same values as `leeloo_wink::qr_art`, checked by the helper's
/// tests): module ink on ivory, Passport gold on navy, a 4-module quiet zone.
pub const QR_INK: u32 = 0x0F1726;
pub const QR_PAPER: u32 = 0xFBF7EA;
pub const GOLD: u32 = 0xC9A86A;
pub const NAVY: u32 = 0x111C2E;
pub const QUIET: usize = 4;
/// The frame's square-Kufic band: (column, row) cells in a band 3 cells high, `cells`
/// long (as `leeloo_wink::qr_art::kufic_band`).
pub fn kufic_band(cells: usize) -> impl Iterator<Item = (usize, usize)> {
    const TILE: [(usize, usize); 7] = [(0, 0), (1, 0), (2, 0), (2, 1), (2, 2), (3, 2), (0, 2)];
    (0..cells.div_ceil(4)).flat_map(move |t| TILE.iter().map(move |&(x, y)| (t * 4 + x, y))).filter(move |&(x, _)| x < cells)
}
/// How much ink pixel (x, y) of a `px`-square panel of `code` (quiet zone included)
/// gets, 0..=255: module edges are exact, so any size stays crisp.
pub fn panel_ink(code: Modules, px: usize, x: usize, y: usize) -> u8 {
    let size = code.size();
    if size == 0 || px == 0 { return 0; }
    let total = size + 2 * QUIET;
    let (x0, x1, y0, y1) = (x * total, (x + 1) * total, y * total, (y + 1) * total);
    let mut covered = 0usize;
    for my in y0 / px..=(y1 - 1) / px {
        for mx in x0 / px..=(x1 - 1) / px {
            if !code.dark(mx.wrapping_sub(QUIET), my.wrapping_sub(QUIET)) { continue; }
            let w = x1.min((mx + 1) * px).saturating_sub(x0.max(mx * px));
            let h = y1.min((my + 1) * px).saturating_sub(y0.max(my * px));
            covered += w * h;
        }
    }
    (covered * 255 / (total * total)) as u8
}

/// What the sheet says about a failure.
pub fn why_text(why: u8) -> &'static [u8] {
    match why {
        why::NETWORK => b"Couldn't reach the phone relay. Check the network and try again.",
        why::PHONE_LEFT => b"Your phone hung up. Try again.",
        why::SLOW => b"Your phone took too long. Try again.",
        why::REFUSED => b"That phone isn't set up for this computer. Add it in Settings.",
        why::NO_PASSKEY => b"Your phone has no passkey for this computer. Add it in Settings.",
        why::DECLINED => b"Sign-in was cancelled on your phone.",
        why::HOME_LOCKED => b"Your files are locked. Type your password this time.",
        why::NO_HELPER => b"Phone sign-in isn't available right now.",
        why::EXPIRED => b"The code ran out. Try again.",
        _ => b"Something went wrong talking to your phone. Try again.",
    }
}

/// What the sheet says while a sign-in runs.
pub fn phase_text(phase: u8) -> &'static [u8] {
    match phase {
        phase::STARTING => b"Getting a code ready...",
        phase::CODE => b"Point your phone's camera at the code.",
        phase::CONNECTING => b"Connecting to your phone...",
        phase::APPROVE => b"Approve on your phone.",
        phase::CHECKING => b"Checking...",
        phase::DONE => b"Signed in.",
        _ => b"",
    }
}

/// arg0 for a message: kind | part << 8 | length << 16.
pub const fn word(kind: u8, part: u8, len: u16) -> u64 { kind as u64 | (part as u64) << 8 | (len as u64) << 16 }
/// (kind, part, length) of an arg0; None for a word with stray high bits.
pub const fn decode(arg0: u64) -> Option<(u8, u8, u16)> {
    if arg0 >> 32 != 0 { return None; }
    Some((arg0 as u8, (arg0 >> 8) as u8, (arg0 >> 16) as u16))
}

/// The messages that carry `bytes` as `kind`: (arg0, arg1, arg2) each. At most 64 parts.
pub fn parts(kind: u8, bytes: &[u8]) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
    let n = bytes.len().min(64 * PART).min(u16::MAX as usize);
    let at = move |i: usize| {
        let mut b = [0u8; 8];
        let (a, e) = (i.min(n), (i + 8).min(n));
        b[..e - a].copy_from_slice(&bytes[a..e]);
        u64::from_le_bytes(b)
    };
    (0..n.div_ceil(PART).max(1)).map(move |p| (word(kind, p as u8, n as u16), at(p * PART), at(p * PART + 8)))
}

/// The two BEGIN messages for a 32-byte client data hash.
pub fn begin(hash: &[u8; 32]) -> [(u64, u64, u64); 2] {
    let w = |i: usize| u64::from_le_bytes(hash[i..i + 8].try_into().unwrap());
    [(word(BEGIN, 0, 32), w(0), w(8)), (word(BEGIN, 1, 32), w(16), w(24))]
}

/// Puts parts back together. A message with another length starts over; the whole
/// thing comes back once every part is in.
pub struct Assembler<const N: usize> { buf: [u8; N], len: usize, got: u64 }
impl<const N: usize> Default for Assembler<N> { fn default() -> Self { Self::new() } }
impl<const N: usize> Assembler<N> {
    pub const fn new() -> Self { Assembler { buf: [0; N], len: usize::MAX, got: 0 } }
    pub fn clear(&mut self) { self.buf = [0; N]; self.len = usize::MAX; self.got = 0; }
    /// Takes one message; Some(bytes) once all parts are in.
    pub fn push(&mut self, arg0: u64, arg1: u64, arg2: u64) -> Option<&[u8]> {
        let (_, part, len) = decode(arg0)?;
        let (part, len) = (part as usize, len as usize);
        if len > N || len.div_ceil(PART) > 64 || part >= len.div_ceil(PART).max(1) { return None; }
        if self.len != len { self.clear(); self.len = len; }
        let at = part * PART;
        let mut b = [0u8; PART];
        b[..8].copy_from_slice(&arg1.to_le_bytes());
        b[8..].copy_from_slice(&arg2.to_le_bytes());
        let end = (at + PART).min(len);
        if end > at { self.buf[at..end].copy_from_slice(&b[..end - at]); }
        self.got |= 1 << part;
        let all = if len.div_ceil(PART).max(1) == 64 { u64::MAX } else { (1u64 << len.div_ceil(PART).max(1)) - 1 };
        if self.got & all == all {
            self.got = 0;
            let n = core::mem::replace(&mut self.len, usize::MAX);
            return Some(&self.buf[..n]);
        }
        None
    }
}

/// What the card shows about phone sign-in (Shell -> Display, [`STATE`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sheet {
    /// The account has a phone: the card offers the button.
    pub phone: bool,
    /// Keyboard focus is on the button (Tab), not the password field.
    pub focus: bool,
    pub phase: u8,
    pub why: u8,
    /// Seconds until the code is replaced.
    pub seconds: u16,
}
impl Sheet {
    pub const fn pack(self) -> u64 {
        self.phone as u64 | (self.focus as u64) << 1 | (self.phase as u64) << 8 | (self.why as u64) << 16 | (self.seconds as u64) << 24
    }
    pub const fn unpack(v: u64) -> Option<Sheet> {
        let (phase, why) = ((v >> 8) as u8, (v >> 16) as u8);
        if v >> 40 != 0 || v & 0xFC != 0 || phase > phase::LAST || why > why::LAST { return None; }
        Some(Sheet { phone: v & 1 != 0, focus: v & 2 != 0, phase, why, seconds: (v >> 24) as u16 })
    }
    /// The sheet (code, progress or failure) covers the card.
    pub const fn open(self) -> bool { self.phase != phase::NONE }
}

/// A rectangle in frame pixels: x0, y0 inclusive, x1, y1 exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect { pub x0: usize, pub y0: usize, pub x1: usize, pub y1: usize }
impl Rect {
    pub const fn contains(&self, x: i64, y: i64) -> bool {
        x >= self.x0 as i64 && y >= self.y0 as i64 && x < self.x1 as i64 && y < self.y1 as i64
    }
    pub const fn width(&self) -> usize { self.x1.saturating_sub(self.x0) }
    pub const fn height(&self) -> usize { self.y1.saturating_sub(self.y0) }
}

/// Where everything on the lock card goes, for a `w` x `h` frame at UI scale `scale`
/// (`desktop_style::ui_scale`, 1..=3). Display paints by it; the Shell hit-tests by it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// One line of UI text at this scale.
    pub unit: usize,
    pub title_scale: u32,
    pub title_h: usize,
    /// Avatar radius; its top is `top`.
    pub r: usize,
    pub top: usize,
    pub name_y: usize,
    pub field: Rect,
    pub say_y: usize,
    /// "Sign In with Phone..." (only when the account has a phone).
    pub button: Rect,
    /// The Leeloo sheet, the code panel inside it, and the line under the code.
    pub sheet: Rect,
    pub qr: Rect,
    pub status_y: usize,
    /// "Use Password" and "Try Again" side by side after a failure ([`Layout::back`]).
    pub back: Rect,
    pub again: Rect,
    /// "Use Password" alone, centred, while a sign-in runs.
    pub back_alone: Rect,
}
impl Layout {
    /// Where "Use Password" is: beside "Try Again" after a failure, else alone.
    pub const fn use_password(&self, failed: bool) -> Rect { if failed { self.back } else { self.back_alone } }
}

pub fn layout(w: usize, h: usize, scale: u32, phone: bool) -> Layout {
    let scale = scale.clamp(1, 3);
    let line = crate::desktop_style::chrome::UI_LINE as usize;
    let unit = line * scale as usize;
    let cx = w / 2;
    let r = (3 * unit).min(h / 8).max(8);
    let title_scale = (scale * 2).min(3);
    let title_h = line * title_scale as usize;
    let field_h = unit * 2;
    let button_h = unit * 2;
    let extra = if phone { unit + button_h } else { 0 };
    let card_h = 2 * r + unit + title_h + unit + field_h + unit + unit + extra;
    let top = (h / 2).saturating_sub(card_h / 2) + unit;
    let name_y = top + 2 * r + unit;
    let field_y = name_y + title_h + unit;
    let field_w = (unit * 14).min(w.saturating_sub(4 * unit)).max(unit * 4);
    let field = Rect { x0: cx.saturating_sub(field_w / 2), y0: field_y, x1: cx + field_w / 2, y1: field_y + field_h };
    let say_y = field.y1 + unit;
    let button = if phone {
        let bw = (field_w * 3 / 4).max(unit * 10).min(field_w);
        let y0 = say_y + unit + unit;
        Rect { x0: cx.saturating_sub(bw / 2), y0, x1: cx + bw / 2, y1: y0 + button_h }
    } else { Rect::default() };

    // The sheet: the code is the biggest thing on it, and stays big enough for a camera
    // across a desk (about 4 px a module at the smallest).
    let head = unit * 5; // band, title, WINK
    let foot = unit * 10; // three lines, the buttons, the lower band
    let qr_px = (h * 3 / 10).clamp(176, 480).min(w.saturating_sub(8 * unit).max(120)).min(h.saturating_sub(head + foot).max(120));
    let pad = (unit * 2).max(32);
    let sw = (qr_px + 2 * pad).max(unit * 32).min(w);
    let sh = (head + qr_px + foot).min(h);
    let sx = cx.saturating_sub(sw / 2);
    let sy = (h / 2).saturating_sub(sh / 2);
    let sheet = Rect { x0: sx, y0: sy, x1: sx + sw, y1: sy + sh };
    let qy = sy + head;
    let qr = Rect { x0: cx.saturating_sub(qr_px / 2), y0: qy, x1: cx.saturating_sub(qr_px / 2) + qr_px, y1: qy + qr_px };
    let status_y = qr.y1 + unit;
    let bh = unit * 2;
    let by = status_y + unit * 4 + unit / 2;
    let bw = unit * 9;
    let gap = unit / 2;
    let back = Rect { x0: cx.saturating_sub(bw + gap), y0: by, x1: cx.saturating_sub(gap), y1: by + bh };
    let again = Rect { x0: cx + gap, y0: by, x1: cx + gap + bw, y1: by + bh };
    let back_alone = Rect { x0: cx.saturating_sub(bw / 2), y0: by, x1: cx + bw / 2, y1: by + bh };
    Layout { unit, title_scale, title_h, r, top, name_y, field, say_y, button, sheet, qr, status_y, back, again, back_alone }
}
