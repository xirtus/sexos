// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Accounts on this computer, kept by Files as Leeloo Multipass records
//! (`leeloo_accounts::Account`), one file per account in `/system/accounts/<id hex>`
//! and the sign-in order in `/system/accounts/order` (one id per line).
//!
//! The lock screen asks for what it shows: `INFO` (is there an account, how long is its
//! name, what can sign it in), then `NAME` in 6-byte pieces. Only Settings (`tatami`)
//! may name the account: `PUT` the name in 8-byte chunks, then `SET_NAME`; the first
//! `SET_NAME` makes the first account, a Keyholder. Nothing is created without it, so
//! setup never fills in a name on its own.
//!
//! The lock password itself still lives in `/system/password` ([`crate::secret`]) until
//! accounts get their own key slots; `INFO` reports whether it is set.
//!
//! Request: `type_id` [`OP`], arg0 = verb | key << 8 ([`crate::wire::request`]),
//! arg1 = 8 name bytes (PUT) or the length (SET_NAME). Reply: tag 0xC8 << 56 |
//! status << 48 | value (48 bits). PUT gets no reply, so each sequence brings one.

pub const OP: u64 = 0x2DB;

/// value = [`Info::word`].
pub const INFO: u8 = 1;
/// key = piece index; value = name bytes `6 * key ..` (little-endian, zero padded).
pub const NAME: u8 = 2;
/// Settings only. key = chunk index, arg1 = 8 bytes. No reply.
pub const PUT: u8 = 3;
/// Settings only. arg1 = length. Names (and if needed makes) the first account.
pub const SET_NAME: u8 = 4;
/// Settings only. arg1 = a [`Picture`] code. The account must have a name first.
pub const SET_PICTURE: u8 = 5;

pub const OK: u8 = 0;
/// No account on this computer yet.
pub const NONE: u8 = 1;
pub const DENIED: u8 = 2;
pub const INVALID: u8 = 3;
pub const NOT_SAVED: u8 = 4;

/// Longest name shown on the lock screen, in bytes of UTF-8.
pub const NAME_MAX: usize = 32;
pub const PIECE: usize = 6;
const TAG: u64 = 0xC8;

pub const fn reply(status: u8, value: u64) -> u64 { TAG << 56 | (status as u64) << 48 | value & 0xFFFF_FFFF_FFFF }
/// (status, value) of an account reply; None for any other word.
pub const fn decode_reply(word: u64) -> Option<(u8, u64)> {
    if word >> 56 != TAG { return None; }
    Some(((word >> 48) as u8, word & 0xFFFF_FFFF_FFFF))
}
pub const fn answered(verb: u8) -> bool { verb != PUT }

/// What the lock card needs to know about the account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Info {
    pub password: bool,
    pub phone: bool,
    pub two_step: bool,
    pub name_len: u8,
    pub accounts: u8,
    pub picture: Picture,
}
impl Info {
    pub const fn word(self) -> u64 {
        self.password as u64 | (self.phone as u64) << 1 | (self.two_step as u64) << 2
            | (self.name_len as u64) << 8 | (self.accounts as u64) << 16 | (self.picture.code() as u64) << 24
    }
    pub const fn decode(v: u64) -> Info {
        Info {
            password: v & 1 != 0, phone: v & 2 != 0, two_step: v & 4 != 0, name_len: (v >> 8) as u8, accounts: (v >> 16) as u8,
            picture: Picture::from_code((v >> 24) as u16),
        }
    }
}

/// The account's picture: a colour and what is drawn on it (the name's first letter,
/// or the lips). Settings picks it; the lock card, Boudoir and Settings draw it.
/// Photos come later as their own picture kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Picture { pub colour: u8, pub lips: bool }
impl Picture {
    pub const fn code(self) -> u16 { (self.colour as u16 % COLOURS.len() as u16) | (self.lips as u16) << 8 }
    pub const fn from_code(c: u16) -> Picture { Picture { colour: ((c & 0xFF) % COLOURS.len() as u16) as u8, lips: c & 0x100 != 0 } }
    /// (top, bottom) of the disc, XRGB.
    pub const fn shades(self) -> (u32, u32) { COLOURS[self.colour as usize % COLOURS.len()].1 }
}
/// The picture colours, light at the top to dark at the bottom like a lit sphere.
pub const COLOURS: [(&str, (u32, u32)); 12] = [
    ("Slate", (0x9AA3B8, 0x5E6679)), ("Rose", (0xF48FB1, 0xC2185B)), ("Peach", (0xFFB38A, 0xE0664A)),
    ("Amber", (0xFFD36E, 0xE09A1A)), ("Lime", (0xB5E37A, 0x5E9E2A)), ("Teal", (0x6FE0CF, 0x14897A)),
    ("Sky", (0x8FD0FF, 0x2F7FD8)), ("Indigo", (0xA3A8FF, 0x4B4FD1)), ("Violet", (0xD3A6FF, 0x8340D6)),
    ("Plum", (0xC98AB8, 0x7A2E63)), ("Graphite", (0x7A7F8A, 0x2E3138)), ("Sand", (0xE5D3B3, 0xA88B5E)),
];
/// How a picture is written in the account record's `picture` line.
pub fn picture_text(p: Picture, out: &mut [u8; 16]) -> usize {
    let code = p.code();
    let mut n = 0;
    for b in b"builtin:" { out[n] = *b; n += 1; }
    let mut digits = [0u8; 5];
    let (mut v, mut k) = (code, 0);
    loop { digits[k] = b'0' + (v % 10) as u8; k += 1; v /= 10; if v == 0 { break } }
    while k > 0 { k -= 1; out[n] = digits[k]; n += 1; }
    n
}
pub fn picture_from_text(text: &str) -> Picture {
    text.strip_prefix("builtin:").and_then(|d| d.parse::<u16>().ok()).map(Picture::from_code).unwrap_or_default()
}

/// The 6 bytes of `name` for piece `k`, as a reply value.
pub fn piece(name: &[u8], k: usize) -> u64 {
    let mut b = [0u8; 8];
    let at = (k * PIECE).min(name.len());
    let end = (at + PIECE).min(name.len());
    b[..end - at].copy_from_slice(&name[at..end]);
    u64::from_le_bytes(b)
}
/// Puts piece `k` (a reply value) into `out`; returns how many bytes it filled.
pub fn take_piece(out: &mut [u8; NAME_MAX], len: usize, k: usize, value: u64) -> usize {
    let at = (k * PIECE).min(len.min(NAME_MAX));
    let end = (at + PIECE).min(len.min(NAME_MAX));
    out[at..end].copy_from_slice(&value.to_le_bytes()[..end - at]);
    end - at
}
/// Pieces needed for a name of `len` bytes.
pub const fn pieces(len: usize) -> usize { len.div_ceil(PIECE) }

/// The words that name the account `name` (Settings): (arg0, arg1) pairs.
pub fn name_requests(name: &[u8]) -> impl Iterator<Item = (u64, u64)> + '_ {
    let n = name.len().min(NAME_MAX);
    name[..n].chunks(8).enumerate().map(|(i, c)| {
        let mut b = [0u8; 8];
        b[..c.len()].copy_from_slice(c);
        (crate::wire::request(PUT, i as u16), u64::from_le_bytes(b))
    }).chain(core::iter::once((crate::wire::request(SET_NAME, 0), n as u64)))
}

/// Cuts `name` to at most [`NAME_MAX`] bytes on a character boundary.
pub fn shorten(name: &str) -> &str {
    let mut end = name.len().min(NAME_MAX);
    while !name.is_char_boundary(end) { end -= 1; }
    &name[..end]
}

#[cfg(feature = "accounts")]
pub use serve::*;

#[cfg(feature = "accounts")]
mod serve {
    extern crate alloc;
    use alloc::string::String;
    use alloc::vec::Vec;
    use leeloo_accounts::account::{Account, Role};
    use super::*;

    pub const DIR: &str = "/system/accounts";
    pub const ORDER: &str = "/system/accounts/order";
    const RECORD_MAX: usize = 8 * 1024;

    /// What [`Accounts`] needs from Files.
    pub trait Disk {
        fn read(&mut self, path: &str, out: &mut [u8]) -> Option<usize>;
        fn write(&mut self, path: &str, data: &[u8]) -> bool;
        fn random(&mut self) -> [u8; 16];
        fn now(&mut self) -> u64;
        /// Whether `/system/password` holds a password.
        fn password_set(&mut self) -> bool;
    }

    fn hex(id: &[u8; 16]) -> String {
        let mut s = String::with_capacity(32);
        for b in id { s.push(b"0123456789abcdef"[(b >> 4) as usize] as char); s.push(b"0123456789abcdef"[(b & 15) as usize] as char); }
        s
    }
    fn path(id: &[u8; 16]) -> String { let mut p = String::from(DIR); p.push('/'); p.push_str(&hex(id)); p }

    /// A handle (lower-case letters, digits, dashes, starting with a letter) from a name.
    pub fn handle_from(name: &str) -> String {
        let mut h = String::new();
        for c in name.chars() {
            let c = c.to_ascii_lowercase();
            if c.is_ascii_lowercase() || (c.is_ascii_digit() && !h.is_empty()) { h.push(c) }
            else if (c == ' ' || c == '-') && !h.is_empty() && !h.ends_with('-') { h.push('-') }
            if h.len() == 24 { break }
        }
        while h.ends_with('-') { h.pop(); }
        if h.is_empty() { h.push_str("me") }
        h
    }

    /// Files' view of the accounts, read fresh for each request (they are small and rare).
    pub struct Accounts { staged: [u8; NAME_MAX] }
    impl Default for Accounts { fn default() -> Self { Self::new() } }
    impl Accounts {
        pub const fn new() -> Self { Accounts { staged: [0; NAME_MAX] } }

        fn order(disk: &mut impl Disk) -> Vec<[u8; 16]> {
            let mut buf = [0u8; 1024];
            let n = disk.read(ORDER, &mut buf).unwrap_or(0);
            let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
            text.lines().filter_map(|l| {
                let l = l.trim();
                if l.len() != 32 { return None }
                let mut id = [0u8; 16];
                for (i, b) in id.iter_mut().enumerate() { *b = u8::from_str_radix(l.get(2 * i..2 * i + 2)?, 16).ok()? }
                Some(id)
            }).collect()
        }

        /// The first account in sign-in order (the one the lock screen shows).
        pub fn first(disk: &mut impl Disk) -> Option<Account> {
            let ids = Self::order(disk);
            let mut buf = alloc::vec![0u8; RECORD_MAX];
            for id in ids {
                let Some(n) = disk.read(&path(&id), &mut buf) else { continue };
                if let Some(a) = core::str::from_utf8(&buf[..n]).ok().and_then(|t| Account::parse(t).ok()) { return Some(a) }
            }
            None
        }

        fn info(disk: &mut impl Disk) -> (u8, u64) {
            let password = disk.password_set();
            let count = Self::order(disk).len().min(255) as u8;
            match Self::first(disk) {
                None => (NONE, Info { password, ..Info::default() }.word()),
                Some(a) => (OK, Info {
                    password: password || a.password.is_some(),
                    phone: !a.devices.is_empty(),
                    two_step: a.totp.is_some(),
                    name_len: shorten(&a.name).len() as u8,
                    accounts: count,
                    picture: a.picture.as_deref().map(picture_from_text).unwrap_or_default(),
                }.word()),
            }
        }

        fn set_name(&mut self, disk: &mut impl Disk, len: usize) -> u8 {
            let Ok(name) = core::str::from_utf8(&self.staged[..len.min(NAME_MAX)]) else { return INVALID };
            let name = String::from(name.trim());
            if name.is_empty() { return INVALID }
            let mut account = match Self::first(disk) {
                Some(a) => a,
                None => match Account::new(disk.random(), &handle_from(&name), &name, Role::Keyholder, disk.now()) {
                    Ok(a) => a,
                    Err(_) => return INVALID,
                },
            };
            account.name = name;
            if !disk.write(&path(&account.id), account.encode().as_bytes()) { return NOT_SAVED }
            let mut ids = Self::order(disk);
            if !ids.contains(&account.id) {
                ids.push(account.id);
                let mut text = String::new();
                for id in &ids { text.push_str(&hex(id)); text.push('\n'); }
                if !disk.write(ORDER, text.as_bytes()) { return NOT_SAVED }
            }
            OK
        }

        fn set_picture(disk: &mut impl Disk, code: u64) -> u8 {
            if code > 0x1FF { return INVALID }
            let Some(mut account) = Self::first(disk) else { return NONE };
            let mut text = [0u8; 16];
            let n = picture_text(Picture::from_code(code as u16), &mut text);
            account.picture = Some(String::from(core::str::from_utf8(&text[..n]).unwrap_or("builtin:0")));
            if disk.write(&path(&account.id), account.encode().as_bytes()) { OK } else { NOT_SAVED }
        }

        /// One request; the reply word, or None for a PUT. `settings`: the caller is Settings.
        pub fn serve(&mut self, disk: &mut impl Disk, settings: bool, arg0: u64, arg1: u64) -> Option<u64> {
            let Some((verb, key)) = crate::wire::decode_request(arg0) else { return Some(reply(INVALID, 0)) };
            let out = match verb {
                INFO => { let (s, v) = Self::info(disk); reply(s, v) }
                NAME => match Self::first(disk) {
                    None => reply(NONE, 0),
                    Some(a) => {
                        let name = shorten(&a.name).as_bytes();
                        if key as usize >= pieces(name.len()) { reply(INVALID, 0) } else { reply(OK, piece(name, key as usize)) }
                    }
                },
                PUT => {
                    let at = key as usize * 8;
                    if settings && at < NAME_MAX { self.staged[at..at + 8].copy_from_slice(&arg1.to_le_bytes()) }
                    return None;
                }
                SET_NAME => {
                    let s = if !settings { DENIED } else if arg1 as usize > NAME_MAX { INVALID } else { self.set_name(disk, arg1 as usize) };
                    self.staged = [0; NAME_MAX];
                    reply(s, 0)
                }
                SET_PICTURE => reply(if settings { Self::set_picture(disk, arg1) } else { DENIED }, 0),
                _ => reply(INVALID, 0),
            };
            Some(out)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use alloc::collections::BTreeMap;
        use alloc::string::ToString;

        #[derive(Default)]
        struct Mem { files: BTreeMap<String, Vec<u8>>, password: bool, n: u8 }
        impl Disk for Mem {
            fn read(&mut self, path: &str, out: &mut [u8]) -> Option<usize> {
                let f = self.files.get(path)?;
                let n = f.len().min(out.len());
                out[..n].copy_from_slice(&f[..n]);
                Some(n)
            }
            fn write(&mut self, path: &str, data: &[u8]) -> bool { self.files.insert(path.to_string(), data.to_vec()); true }
            fn random(&mut self) -> [u8; 16] { self.n += 1; [self.n; 16] }
            fn now(&mut self) -> u64 { 1_795_900_000 }
            fn password_set(&mut self) -> bool { self.password }
        }

        fn ask(a: &mut Accounts, d: &mut Mem, settings: bool, verb: u8, key: u16, arg1: u64) -> Option<(u8, u64)> {
            a.serve(d, settings, crate::wire::request(verb, key), arg1).map(|w| decode_reply(w).unwrap())
        }

        fn name_of(a: &mut Accounts, d: &mut Mem) -> String {
            let (_, v) = ask(a, d, false, INFO, 0, 0).unwrap();
            let len = Info::decode(v).name_len as usize;
            let mut out = [0u8; NAME_MAX];
            for k in 0..pieces(len) { let (_, p) = ask(a, d, false, NAME, k as u16, 0).unwrap(); take_piece(&mut out, len, k, p); }
            String::from_utf8(out[..len].to_vec()).unwrap()
        }

        #[test]
        fn nothing_is_made_until_settings_names_the_account() {
            let (mut a, mut d) = (Accounts::new(), Mem { password: true, ..Mem::default() });
            assert_eq!(ask(&mut a, &mut d, false, INFO, 0, 0), Some((NONE, Info { password: true, ..Info::default() }.word())));
            assert!(d.files.is_empty());
            // The Shell may not name it.
            for (x, y) in name_requests(b"Mallory") { a.serve(&mut d, false, x, y); }
            assert_eq!(ask(&mut a, &mut d, false, INFO, 0, 0).unwrap().0, NONE);
            // Settings may.
            let mut last = None;
            for (x, y) in name_requests("Andreas Xirtus ✓".as_bytes()) { last = a.serve(&mut d, true, x, y); }
            assert_eq!(decode_reply(last.unwrap()), Some((OK, 0)));
            let (s, v) = ask(&mut a, &mut d, false, INFO, 0, 0).unwrap();
            assert_eq!((s, Info::decode(v).accounts, Info::decode(v).password), (OK, 1, true));
            assert_eq!(name_of(&mut a, &mut d), "Andreas Xirtus ✓");
            let first = Accounts::first(&mut d).unwrap();
            assert_eq!((first.handle.as_str(), first.role), ("andreas-xirtus", Role::Keyholder));
            // Renaming keeps the same account.
            for (x, y) in name_requests(b"Andreas") { a.serve(&mut d, true, x, y); }
            assert_eq!(name_of(&mut a, &mut d), "Andreas");
            assert_eq!(Accounts::first(&mut d).unwrap().id, first.id);
            assert_eq!(d.files.get(ORDER).unwrap().len(), 33);
        }

        #[test]
        fn a_picture_is_kept_with_the_account() {
            let (mut a, mut d) = (Accounts::new(), Mem::default());
            let lips_teal = Picture { colour: 5, lips: true };
            assert_eq!(ask(&mut a, &mut d, true, SET_PICTURE, 0, lips_teal.code() as u64).unwrap().0, NONE, "name first");
            for (x, y) in name_requests(b"Andreas") { a.serve(&mut d, true, x, y); }
            assert_eq!(ask(&mut a, &mut d, false, SET_PICTURE, 0, 1).unwrap().0, DENIED);
            assert_eq!(ask(&mut a, &mut d, true, SET_PICTURE, 0, 0x200).unwrap().0, INVALID);
            assert_eq!(ask(&mut a, &mut d, true, SET_PICTURE, 0, lips_teal.code() as u64).unwrap().0, OK);
            let (_, v) = ask(&mut a, &mut d, false, INFO, 0, 0).unwrap();
            assert_eq!(Info::decode(v).picture, lips_teal);
            assert_eq!(Info::decode(v).name_len, 7);
            assert_eq!(Accounts::first(&mut d).unwrap().picture.as_deref(), Some("builtin:261"));
            assert_eq!(picture_from_text("nonsense"), Picture::default());
            assert_eq!(Picture::from_code(0xFF).colour, (0xFF % COLOURS.len()) as u8);
        }

        #[test]
        fn bad_requests_and_long_names() {
            let (mut a, mut d) = (Accounts::new(), Mem::default());
            assert_eq!(ask(&mut a, &mut d, true, 9, 0, 0).unwrap().0, INVALID);
            assert_eq!(ask(&mut a, &mut d, true, SET_NAME, 0, 0).unwrap().0, INVALID, "empty name");
            assert_eq!(ask(&mut a, &mut d, true, SET_NAME, 0, 99).unwrap().0, INVALID);
            assert_eq!(shorten("ééééééééééééééééé"), "éééééééééééééééé");
            assert_eq!(handle_from("  9 Lives Of Ünïcode-- "), "lives-of-ncode");
            assert_eq!(handle_from("✓"), "me");
            for (x, y) in name_requests(b"Bo") { a.serve(&mut d, true, x, y); }
            assert_eq!(ask(&mut a, &mut d, false, NAME, 1, 0).unwrap().0, INVALID);
        }
    }
}
