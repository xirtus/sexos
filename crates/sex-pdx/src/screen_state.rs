// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Lock screen, dim and screen-off: the Shell decides, Display paints.
//!
//! `OP_SCREEN_STATE` (Shell -> Display): arg0 = mode (`NORMAL`, `DIM`, `OFF`), arg1 =
//! the lock word ([`Lock::word`]). While locked, Display paints the lock surface over
//! the whole frame, so nothing of the desktop shows; dim halves every pixel on its way
//! out and off writes black, the way night light warms it.

use core::sync::atomic::{AtomicU64, AtomicU8, Ordering};

pub const OP_SCREEN_STATE: u64 = 0x2F2;

pub const NORMAL: u8 = 0;
pub const DIM: u8 = 1;
pub const OFF: u8 = 2;

/// What the lock screen says under the password dots.
pub const SAY_PROMPT: u8 = 0;
pub const SAY_WRONG: u8 = 1;
pub const SAY_CHECKING: u8 = 2;
pub const SAY_NO_PASSWORD: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Lock { pub locked: bool, pub typed: u8, pub say: u8 }
impl Lock {
    pub const fn word(self) -> u64 { self.locked as u64 | (self.typed as u64) << 8 | (self.say as u64) << 16 }
    pub const fn decode(word: u64) -> Option<Lock> {
        if word >> 24 != 0 || word & 0xFE != 0 || (word >> 16) as u8 > SAY_NO_PASSWORD { return None; }
        Some(Lock { locked: word & 1 == 1, typed: (word >> 8) as u8, say: (word >> 16) as u8 })
    }
}

/// `OP_LOCK_NAME` (Shell -> Display): the account name on the lock card, 16 bytes a
/// message. arg0 = part (0 or 1) | length << 8 | picture << 16 (an account picture code,
/// `sex_config::account::Picture`), arg1 and arg2 = the part's bytes, little-endian.
/// Length 0 clears it (no account yet: the card shows no name).
pub const OP_LOCK_NAME: u64 = 0x2DC;
pub const NAME_MAX: usize = 32;

static NAME: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static NAME_LEN: AtomicU8 = AtomicU8::new(0);
static PICTURE: core::sync::atomic::AtomicU16 = core::sync::atomic::AtomicU16::new(0);

/// The words that send `name` (at most [`NAME_MAX`] bytes) and the picture code:
/// (arg0, arg1, arg2) per message.
pub fn name_messages(name: &[u8], picture: u16) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
    let n = name.len().min(NAME_MAX);
    let word = move |at: usize| {
        let mut b = [0u8; 8];
        let (a, e) = (at.min(n), (at + 8).min(n));
        b[..e - a].copy_from_slice(&name[a..e]);
        u64::from_le_bytes(b)
    };
    (0..if n > 16 { 2 } else { 1 }).map(move |part| (part as u64 | (n as u64) << 8 | (picture as u64) << 16, word(16 * part), word(16 * part + 8)))
}
/// Takes one name message; whether it changed what the card shows.
pub fn set_name(arg0: u64, arg1: u64, arg2: u64) -> Option<bool> {
    let (part, len) = ((arg0 & 0xFF) as usize, ((arg0 >> 8) & 0xFF) as usize);
    if part > 1 || len > NAME_MAX || arg0 >> 32 != 0 { return None; }
    let picture = (arg0 >> 16) as u16;
    let d = PICTURE.swap(picture, Ordering::Relaxed) != picture;
    let a = NAME[2 * part].swap(arg1, Ordering::Relaxed) != arg1;
    let b = NAME[2 * part + 1].swap(arg2, Ordering::Relaxed) != arg2;
    let c = NAME_LEN.swap(len as u8, Ordering::Relaxed) != len as u8;
    Some(a || b || c || d)
}
/// The account picture code the card shows.
pub fn picture() -> u16 { PICTURE.load(Ordering::Relaxed) }
/// The name the card shows, copied into `out`; its length (0 = none).
pub fn name(out: &mut [u8; NAME_MAX]) -> usize {
    for (i, w) in NAME.iter().enumerate() { out[8 * i..8 * i + 8].copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes()); }
    NAME_LEN.load(Ordering::Relaxed) as usize
}

static MODE: AtomicU8 = AtomicU8::new(NORMAL);
static LOCK: AtomicU64 = AtomicU64::new(0);
static PUBLISHED_MODE: AtomicU8 = AtomicU8::new(NORMAL);

/// Takes a new state; None (and no change) for a bad one, else whether it changed.
pub fn set(mode: u64, lock: u64) -> Option<bool> {
    let lock_state = Lock::decode(lock)?;
    if mode > OFF as u64 { return None; }
    let changed = MODE.swap(mode as u8, Ordering::Relaxed) != mode as u8;
    Some(LOCK.swap(lock_state.word(), Ordering::Relaxed) != lock_state.word() || changed)
}
pub fn mode() -> u8 { MODE.load(Ordering::Relaxed) }
pub fn lock() -> Lock { Lock::decode(LOCK.load(Ordering::Relaxed)).unwrap_or_default() }
/// True once after the mode changes, for the publisher: the whole frame goes out again.
pub fn take_mode_change() -> bool {
    let now = mode();
    PUBLISHED_MODE.swap(now, Ordering::Relaxed) != now
}
/// One XRGB pixel as the mode shows it.
#[inline]
pub fn shade(pixel: u32, mode: u8) -> u32 {
    match mode { DIM => (pixel >> 1) & 0x007F_7F7F, OFF => 0, _ => pixel }
}

