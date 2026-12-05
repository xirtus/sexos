// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Backup and restore of this computer's setup through Leeloo Multipass
//! (`leeloo_trousseau`): Wi-Fi networks, the tether host and PIN, settings, the
//! account and its lock password, sealed end to end under the owner's trousseau key.
//!
//! Files keeps the key (`/system/trousseau/key`) and is the only program that reads
//! or writes the files in [`ITEMS`]; Settings (`tatami`) asks. The sealed bundle goes
//! into Settings' own folder ([`BUNDLE`]), where Settings can send it to Leeloo
//! Passport or a USB stick and fetch it back. Passport files it under the key's id and
//! hands it back only to whoever shows the access token, both derived from the key, so
//! it never sees the key or the contents. Restoring writes only the files listed here.
//!
//! The owner keeps the key as a 24-word recovery phrase (later also on their phone).
//!
//! Request: `type_id` [`OP`], arg0 = verb | key << 8 ([`crate::wire::request`]),
//! arg1 = a word index (PUT_WORD). Reply: tag 0xC9 << 56 | status << 48 | value.
//! Every verb is Settings only. PUT_WORD gets no reply.

pub const OP: u64 = 0x2D6;

/// value = [`State::word`].
pub const STATE: u8 = 1;
/// Makes the key if there is none (the first backup).
pub const MAKE_KEY: u8 = 2;
/// key = 0..24; value = that word's index in the BIP-39 English list.
pub const WORD: u8 = 3;
/// The owner has the phrase written down.
pub const CONFIRM: u8 = 4;
/// Seals the setup into [`BUNDLE`]; value = its size in bytes.
pub const SEAL: u8 = 5;
/// key = piece 0..7 of key id (8 bytes) followed by the Passport access token (32
/// bytes), 6 bytes a piece.
pub const ACCESS: u8 = 6;
/// key = 0..24, arg1 = word index of the phrase being restored. No reply.
pub const PUT_WORD: u8 = 7;
/// Opens [`BUNDLE`] with the phrase put word by word and writes its files back; the
/// key becomes this computer's. value = files restored.
pub const RESTORE: u8 = 8;
/// key = piece 0..7 of the id and access token of the phrase put with PUT_WORD (to
/// fetch its bundle from Passport before RESTORE).
pub const PHRASE_ACCESS: u8 = 9;

pub const OK: u8 = 0;
/// No key yet (STATE, WORD, SEAL), or no bundle to restore.
pub const NONE: u8 = 1;
pub const DENIED: u8 = 2;
pub const INVALID: u8 = 3;
pub const NOT_SAVED: u8 = 4;
/// The phrase's checksum does not match: a word is wrong or out of place.
pub const WRONG_PHRASE: u8 = 5;
/// The bundle was sealed under another phrase.
pub const WRONG_KEY: u8 = 6;
/// The bundle is damaged or not a trousseau.
pub const DAMAGED: u8 = 7;

const TAG: u64 = 0xC9;
/// Bytes of key id and access token, sent in [`ACCESS_PIECES`] pieces of 6.
pub const ACCESS_BYTES: usize = 40;
pub const ACCESS_PIECES: usize = ACCESS_BYTES.div_ceil(6);

/// Where Files puts the sealed bundle, and looks for one to restore: Settings' own
/// folder, so Settings can upload and download it.
pub const BUNDLE: &str = "/data/tatami/trousseau.ltr";
/// The same file as Settings names it (relative to its own folder).
pub const BUNDLE_OWN: &[u8] = b"trousseau.ltr";
/// The largest file one item may hold, and the largest bundle Files makes or opens
/// (Files works in a small heap; a computer's setup is a few KiB).
pub const ITEM_MAX: usize = 16 * 1024;
pub const BUNDLE_MAX: usize = 64 * 1024;
pub const KEY_PATH: &str = "/system/trousseau/key";
pub const STATE_PATH: &str = "/system/trousseau/state";

/// What a bundle holds: (item name, file). Accounts come as `accounts/<id hex>` too.
pub const ITEMS: [(&str, &str); 9] = [
    ("settings", "/system/settings.toml"),
    ("password", "/system/password"),
    ("accounts.order", "/system/accounts/order"),
    ("wifi", "/data/wifi.conf"),
    ("tether", "/data/tether.conf"),
    ("tether.app", "/data/tether/tether.cfg"),
    ("dotfiles", "/data/tatami/dotfiles.conf"),
    // The Leeloo keychain: its keys, and the master key cloud saves are sealed under.
    ("keychain", crate::keychain::STORE_PATH),
    // Sexport's library, settings and mod lists without this computer's own facts
    // (github.com/xirtus/sexport core/src/sync.rs); skipped past ITEM_MAX.
    ("sexport", "/data/sexport/sync.txt"),
];
const ACCOUNTS_DIR: &str = "/system/accounts/";

/// The file an item restores to; None for a name this system does not take.
pub fn item_path(name: &[u8], out: &mut [u8; 64]) -> Option<usize> {
    if let Some((_, p)) = ITEMS.iter().find(|(n, _)| n.as_bytes() == name) {
        out[..p.len()].copy_from_slice(p.as_bytes());
        return Some(p.len());
    }
    let id = name.strip_prefix(b"accounts/")?;
    if id.len() != 32 || !id.iter().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)) { return None; }
    let n = ACCOUNTS_DIR.len();
    out[..n].copy_from_slice(ACCOUNTS_DIR.as_bytes());
    out[n..n + 32].copy_from_slice(id);
    Some(n + 32)
}

pub const fn reply(status: u8, value: u64) -> u64 { TAG << 56 | (status as u64) << 48 | value & 0xFFFF_FFFF_FFFF }
pub const fn decode_reply(word: u64) -> Option<(u8, u64)> {
    if word >> 56 != TAG { return None; }
    Some(((word >> 48) as u8, word & 0xFFFF_FFFF_FFFF))
}
pub const fn answered(verb: u8) -> bool { verb != PUT_WORD }

/// Backup state as Settings shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub key: bool,
    /// The owner said the phrase is written down.
    pub confirmed: bool,
    /// When the last bundle was sealed (seconds since 1970, UTC); 0 = never.
    pub sealed: u64,
}
impl State {
    pub const fn word(self) -> u64 { self.key as u64 | (self.confirmed as u64) << 1 | (self.sealed & 0xFF_FFFF_FFFF) << 8 }
    pub const fn decode(v: u64) -> State { State { key: v & 1 != 0, confirmed: v & 2 != 0, sealed: v >> 8 & 0xFF_FFFF_FFFF } }
}

/// The 6 bytes of `bytes` for piece `k`, as a reply value.
pub fn piece(bytes: &[u8; ACCESS_BYTES], k: usize) -> u64 {
    let mut b = [0u8; 8];
    let at = (k * 6).min(ACCESS_BYTES);
    let end = (at + 6).min(ACCESS_BYTES);
    b[..end - at].copy_from_slice(&bytes[at..end]);
    u64::from_le_bytes(b)
}
pub fn take_piece(out: &mut [u8; ACCESS_BYTES], k: usize, value: u64) {
    let at = (k * 6).min(ACCESS_BYTES);
    let end = (at + 6).min(ACCESS_BYTES);
    out[at..end].copy_from_slice(&value.to_le_bytes()[..end - at]);
}

#[cfg(feature = "trousseau")]
pub use serve::*;

#[cfg(feature = "trousseau")]
mod serve {
    extern crate alloc;
    use alloc::vec::Vec;
    use leeloo_trousseau as lt;
    use super::*;

    /// What [`Trousseau`] needs from Files.
    pub trait Disk {
        /// The whole file, None when missing.
        fn read(&mut self, path: &str, max: usize) -> Option<Vec<u8>>;
        fn write(&mut self, path: &str, data: &[u8]) -> bool;
        fn random(&mut self) -> [u8; 16];
        /// Seconds since 1970, UTC (0 when the clock is not set).
        fn now(&mut self) -> u64;
    }


    /// The key id and Passport access token of a key: Passport files the bundle under
    /// the id and gives it only to whoever shows the token.
    pub fn access(key: &lt::Key) -> [u8; ACCESS_BYTES] {
        let mut out = [0u8; ACCESS_BYTES];
        out[..8].copy_from_slice(&key.id());
        out[8..].copy_from_slice(&lt::access_token(key));
        out
    }

    fn load_key(disk: &mut impl Disk) -> Option<lt::Key> {
        let mut raw = disk.read(KEY_PATH, 64)?;
        let key = (raw.len() == 32).then(|| { let mut k = [0u8; 32]; k.copy_from_slice(&raw); lt::Key::from_bytes(k) });
        for b in raw.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
        key
    }
    fn load_state(disk: &mut impl Disk) -> State {
        let text = disk.read(STATE_PATH, 256).unwrap_or_default();
        let text = core::str::from_utf8(&text).unwrap_or("");
        let mut s = State { key: false, confirmed: false, sealed: 0 };
        for l in text.lines() {
            match l.split_once('=') {
                Some(("confirmed", v)) => s.confirmed = v.trim() == "1",
                Some(("sealed", v)) => s.sealed = v.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        s
    }
    fn save_state(disk: &mut impl Disk, s: State) -> bool {
        let mut t = alloc::string::String::new();
        t.push_str(if s.confirmed { "confirmed=1\n" } else { "confirmed=0\n" });
        t.push_str("sealed=");
        let mut digits = [0u8; 20];
        let (mut v, mut k) = (s.sealed, 0);
        loop { digits[k] = b'0' + (v % 10) as u8; k += 1; v /= 10; if v == 0 { break } }
        while k > 0 { k -= 1; t.push(digits[k] as char); }
        t.push('\n');
        disk.write(STATE_PATH, t.as_bytes())
    }

    /// Every item this computer has now: (name, bytes).
    pub fn gather(disk: &mut impl Disk) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut items = Vec::new();
        for (name, path) in ITEMS {
            if let Some(data) = disk.read(path, ITEM_MAX) { items.push((name.as_bytes().to_vec(), data)); }
        }
        let order = disk.read("/system/accounts/order", 4096).unwrap_or_default();
        for line in order.split(|c| *c == b'\n') {
            let id = line.trim_ascii();
            let mut name = b"accounts/".to_vec();
            name.extend_from_slice(id);
            let mut p = [0u8; 64];
            let Some(n) = item_path(&name, &mut p) else { continue };
            let Ok(path) = core::str::from_utf8(&p[..n]) else { continue };
            if let Some(data) = disk.read(path, ITEM_MAX) { items.push((name, data)); }
        }
        items
    }

    /// Tether's own settings as restored: host, PIN and agent come back, but the
    /// capability starts at Observe (0), so a new computer is never handed Dev or Full
    /// Control without its owner choosing it again.
    pub fn tether_restored(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 13);
        let mut had = false;
        for line in data.split_inclusive(|c| *c == b'\n') {
            if line.starts_with(b"capability=") { out.extend_from_slice(b"capability=0\n"); had = true; } else { out.extend_from_slice(line); }
        }
        if !had && !data.is_empty() {
            if !out.ends_with(b"\n") { out.push(b'\n'); }
            out.extend_from_slice(b"capability=0\n");
        }
        out
    }

    /// Files' trousseau service; the phrase being restored is staged here.
    pub struct Trousseau { words: [u16; lt::WORDS], put: u32 }
    impl Default for Trousseau { fn default() -> Self { Self::new() } }
    impl Trousseau {
        pub const fn new() -> Self { Trousseau { words: [0; lt::WORDS], put: 0 } }

        fn staged_key(&self) -> Result<lt::Key, u8> {
            if self.put != (1 << lt::WORDS) - 1 { return Err(INVALID); }
            lt::Key::from_words(&self.words).ok_or(WRONG_PHRASE)
        }
        fn forget_words(&mut self) {
            for w in self.words.iter_mut() { unsafe { core::ptr::write_volatile(w, 0) }; }
            self.put = 0;
        }

        /// One request from `settings` (the caller is Settings); None for PUT_WORD.
        pub fn serve(&mut self, disk: &mut impl Disk, settings: bool, arg0: u64, arg1: u64) -> Option<u64> {
            let Some((verb, key)) = crate::wire::decode_request(arg0) else { return Some(reply(INVALID, 0)) };
            if !settings { return if answered(verb) { Some(reply(DENIED, 0)) } else { None }; }
            let r = |s: u8| Some(reply(s, 0));
            match verb {
                STATE => {
                    let mut s = load_state(disk);
                    s.key = load_key(disk).is_some();
                    Some(reply(OK, s.word()))
                }
                MAKE_KEY => {
                    if load_key(disk).is_some() { return r(OK); }
                    let (a, b) = (disk.random(), disk.random());
                    let mut k = [0u8; 32];
                    k[..16].copy_from_slice(&a);
                    k[16..].copy_from_slice(&b);
                    let ok = disk.write(KEY_PATH, &k);
                    for x in k.iter_mut() { unsafe { core::ptr::write_volatile(x, 0) }; }
                    if !ok { return r(NOT_SAVED); }
                    r(if save_state(disk, State::default()) { OK } else { NOT_SAVED })
                }
                WORD => {
                    let Some(k) = load_key(disk) else { return r(NONE) };
                    if key as usize >= lt::WORDS { return r(INVALID); }
                    Some(reply(OK, k.words()[key as usize] as u64))
                }
                CONFIRM => {
                    if load_key(disk).is_none() { return r(NONE); }
                    let mut s = load_state(disk);
                    s.confirmed = true;
                    r(if save_state(disk, s) { OK } else { NOT_SAVED })
                }
                SEAL => {
                    let Some(k) = load_key(disk) else { return r(NONE) };
                    let items = gather(disk);
                    let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(n, d)| (&n[..], &d[..])).collect();
                    let (a, b) = (disk.random(), disk.random());
                    let mut nonce = [0u8; 24];
                    nonce[..16].copy_from_slice(&a);
                    nonce[16..].copy_from_slice(&b[..8]);
                    let now = disk.now();
                    let Ok(bundle) = lt::seal(&k, nonce, now, &refs) else { return r(INVALID) };
                    if bundle.len() > BUNDLE_MAX { return r(INVALID); }
                    if !disk.write(BUNDLE, &bundle) { return r(NOT_SAVED); }
                    let mut s = load_state(disk);
                    s.sealed = now.max(1);
                    let _ = save_state(disk, s);
                    Some(reply(OK, bundle.len() as u64))
                }
                ACCESS | PHRASE_ACCESS => {
                    if key as usize >= ACCESS_PIECES { return r(INVALID); }
                    let k = if verb == ACCESS { load_key(disk).ok_or(NONE) } else { self.staged_key() };
                    match k {
                        Ok(k) => Some(reply(OK, piece(&access(&k), key as usize))),
                        Err(s) => r(s),
                    }
                }
                PUT_WORD => {
                    if (key as usize) < lt::WORDS && arg1 < 2048 {
                        self.words[key as usize] = arg1 as u16;
                        self.put |= 1 << key;
                    }
                    None
                }
                RESTORE => {
                    let k = match self.staged_key() { Ok(k) => k, Err(s) => { if s == WRONG_PHRASE { self.forget_words(); } return r(s) } };
                    let Some(bundle) = disk.read(BUNDLE, BUNDLE_MAX) else { return r(NONE) };
                    let items = match lt::open(&k, &bundle) {
                        Ok(i) => i,
                        Err(lt::Error::WrongKey) => return r(WRONG_KEY),
                        Err(_) => return r(DAMAGED),
                    };
                    let mut restored = 0u64;
                    for it in &items {
                        let mut p = [0u8; 64];
                        let Some(n) = item_path(&it.name, &mut p) else { continue };
                        let Ok(path) = core::str::from_utf8(&p[..n]) else { continue };
                        let data = if it.name == b"tether.app" { tether_restored(&it.data) } else { it.data.clone() };
                        if data.len() <= ITEM_MAX && disk.write(path, &data) { restored += 1; }
                    }
                    let mut raw = *k.bytes();
                    let kept = disk.write(KEY_PATH, &raw);
                    for x in raw.iter_mut() { unsafe { core::ptr::write_volatile(x, 0) }; }
                    let hdr = lt::header(&bundle).map(|h| h.created).unwrap_or(0);
                    let _ = save_state(disk, State { key: true, confirmed: true, sealed: hdr });
                    self.forget_words();
                    Some(reply(if kept { OK } else { NOT_SAVED }, restored))
                }
                _ => r(INVALID),
            }
        }
    }

    /// Settings' side: the requests that put a phrase word by word (then PHRASE_ACCESS
    /// or RESTORE).
    pub fn phrase_requests(words: &[u16; lt::WORDS]) -> impl Iterator<Item = (u64, u64)> + '_ {
        words.iter().enumerate().map(|(i, w)| (crate::wire::request(PUT_WORD, i as u16), *w as u64))
    }

    #[cfg(test)]
    mod tests {
        extern crate std;
        use std::collections::BTreeMap;
        use std::string::{String, ToString};
        use super::*;
        use crate::wire::request;

        #[derive(Default)]
        struct Mem { files: BTreeMap<String, Vec<u8>>, n: u8 }
        impl Disk for Mem {
            fn read(&mut self, path: &str, max: usize) -> Option<Vec<u8>> { self.files.get(path).filter(|d| d.len() <= max).cloned() }
            fn write(&mut self, path: &str, data: &[u8]) -> bool { self.files.insert(path.to_string(), data.to_vec()); true }
            fn random(&mut self) -> [u8; 16] { self.n += 1; [self.n; 16] }
            fn now(&mut self) -> u64 { 1_795_000_000 }
        }
        fn ask(t: &mut Trousseau, d: &mut Mem, verb: u8, key: u16) -> (u8, u64) {
            decode_reply(t.serve(d, true, request(verb, key), 0).unwrap()).unwrap()
        }

        #[test]
        fn backs_up_and_restores_on_a_fresh_disk() {
            let mut old = Mem::default();
            old.files.insert("/data/wifi.conf".into(), b"home\tsecret\n".to_vec());
            old.files.insert("/data/tether/tether.cfg".into(), b"host=192.168.1.177\npin=123456\ncapability=2\nagent=claude\n".to_vec());
            old.files.insert("/system/password".into(), b"argon2id$...".to_vec());
            let id = "0123456789abcdef0123456789abcdef";
            old.files.insert("/system/accounts/order".into(), std::format!("{id}\n").into_bytes());
            old.files.insert(std::format!("/system/accounts/{id}"), b"name=Andreas\n".to_vec());
            let mut t = Trousseau::new();
            assert_eq!(ask(&mut t, &mut old, STATE, 0).0, OK);
            assert_eq!(State::decode(ask(&mut t, &mut old, STATE, 0).1).key, false);
            assert_eq!(ask(&mut t, &mut old, SEAL, 0).0, NONE, "no backup before the key is made");
            assert_eq!(ask(&mut t, &mut old, MAKE_KEY, 0).0, OK);
            let words: [u16; 24] = core::array::from_fn(|i| ask(&mut t, &mut old, WORD, i as u16).1 as u16);
            let (s, size) = ask(&mut t, &mut old, SEAL, 0);
            assert_eq!(s, OK);
            assert_eq!(old.files[BUNDLE].len() as u64, size);
            let st = State::decode(ask(&mut t, &mut old, STATE, 0).1);
            assert_eq!((st.key, st.confirmed, st.sealed), (true, false, 1_795_000_000));
            let mut acc = [0u8; ACCESS_BYTES];
            for k in 0..ACCESS_PIECES { take_piece(&mut acc, k, ask(&mut t, &mut old, ACCESS, k as u16).1); }

            // A fresh install: only the bundle (fetched from Passport) and the phrase.
            let mut new = Mem::default();
            new.files.insert(BUNDLE.into(), old.files[BUNDLE].clone());
            let mut t2 = Trousseau::new();
            assert_eq!(ask(&mut t2, &mut new, RESTORE, 0).0, INVALID, "the phrase is needed first");
            for (a0, a1) in phrase_requests(&words) { assert!(t2.serve(&mut new, true, a0, a1).is_none()); }
            let mut acc2 = [0u8; ACCESS_BYTES];
            for k in 0..ACCESS_PIECES { take_piece(&mut acc2, k, ask(&mut t2, &mut new, PHRASE_ACCESS, k as u16).1); }
            assert_eq!(acc, acc2, "the phrase finds the same Passport entry");
            let (s, n) = ask(&mut t2, &mut new, RESTORE, 0);
            assert_eq!((s, n), (OK, 5));
            assert_eq!(new.files["/data/wifi.conf"], b"home\tsecret\n");
            assert_eq!(new.files["/data/tether/tether.cfg"], b"host=192.168.1.177\npin=123456\ncapability=0\nagent=claude\n", "Full Control is not restored");
            assert_eq!(tether_restored(b"host=h\npin=1"), b"host=h\npin=1\ncapability=0\n");
            assert_eq!(new.files[&std::format!("/system/accounts/{id}")], b"name=Andreas\n");
            assert_eq!(new.files[KEY_PATH], old.files[KEY_PATH], "the key comes back with it");
            assert!(State::decode(ask(&mut t2, &mut new, STATE, 0).1).confirmed);
        }

        #[test]
        fn wrong_phrase_other_callers_and_stray_names() {
            let mut d = Mem::default();
            let mut t = Trousseau::new();
            assert_eq!(decode_reply(t.serve(&mut d, false, request(MAKE_KEY, 0), 0).unwrap()).unwrap().0, DENIED);
            assert!(t.serve(&mut d, false, request(PUT_WORD, 0), 5).is_none());
            ask(&mut t, &mut d, MAKE_KEY, 0);
            ask(&mut t, &mut d, SEAL, 0);
            let mut words: [u16; 24] = core::array::from_fn(|i| ask(&mut t, &mut d, WORD, i as u16).1 as u16);
            words[3] ^= 1;
            for (a0, a1) in phrase_requests(&words) { t.serve(&mut d, true, a0, a1); }
            assert_eq!(ask(&mut t, &mut d, RESTORE, 0).0, WRONG_PHRASE);
            // A valid phrase of another key.
            let other = lt::Key::from_bytes([9; 32]).words();
            for (a0, a1) in phrase_requests(&other) { t.serve(&mut d, true, a0, a1); }
            assert_eq!(ask(&mut t, &mut d, RESTORE, 0).0, WRONG_KEY);
            let mut p = [0u8; 64];
            assert!(item_path(b"../etc", &mut p).is_none());
            assert!(item_path(b"accounts/../../system/password", &mut p).is_none());
            assert!(item_path(b"wifi", &mut p).is_some());
        }
    }
}
