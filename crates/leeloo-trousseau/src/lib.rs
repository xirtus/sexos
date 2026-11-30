// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Leeloo Trousseau: everything a computer needs to come back after a fresh install
//! (Wi-Fi networks, tether host and PIN, settings, the account and its lock password),
//! sealed end to end under a key that only its owner holds.
//!
//! - The key is 256 random bits made on the computer. Its owner keeps it as a
//!   24-word recovery phrase (the BIP-39 English words, CC0), and later on their
//!   signed-in phone. Leeloo Passport only ever stores the sealed bundle, indexed by
//!   the key's id, and cannot open it.
//! - The bundle is `MAGIC | key id | created | nonce | XChaCha20-Poly1305(items)`, the
//!   header bound in as associated data. Items are (name, bytes); which file each
//!   name comes from is the system's choice (`sex_config` lists SexOS's).
//! - No I/O and no randomness here: the caller passes the key bytes and the nonce.
#![no_std]
extern crate alloc;

use alloc::vec::Vec;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

pub const MAGIC: &[u8; 8] = b"LTROUS01";
/// Bytes before the sealed items: magic, key id, created, nonce.
pub const HEADER: usize = 8 + 8 + 8 + 24;
pub const TAG: usize = 16;
pub const MAX_ITEMS: usize = 32;
pub const NAME_MAX: usize = 48;
/// The largest bundle this crate makes or opens (header, items and tag).
pub const MAX_BUNDLE: usize = 512 * 1024;
/// Words in a recovery phrase.
pub const WORDS: usize = 24;

const WORDLIST: &str = include_str!("english.txt");

/// The BIP-39 English word with this index (0..2048).
pub fn word(index: u16) -> &'static str {
    WORDLIST.lines().nth(index as usize & 2047).unwrap_or("")
}

/// The index of a word, ignoring case. The first four letters are enough when they
/// name one word, as BIP-39 promises.
pub fn find(text: &str) -> Option<u16> {
    let t = text.trim();
    if t.is_empty() || t.len() > 8 { return None; }
    let mut low = [0u8; 8];
    for (i, c) in t.bytes().enumerate() { low[i] = c.to_ascii_lowercase(); }
    let t = &low[..t.len()];
    let mut prefix_hit = None;
    let mut prefix_hits = 0;
    for (i, w) in WORDLIST.lines().enumerate() {
        if w.as_bytes() == t { return Some(i as u16); }
        if t.len() >= 4 && w.as_bytes().starts_with(t) { prefix_hit = Some(i as u16); prefix_hits += 1; }
    }
    if prefix_hits == 1 { prefix_hit } else { None }
}

type HmacSha256 = Hmac<Sha256>;

fn hkdf(key: &[u8; 32], info: &[u8]) -> [u8; 32] {
    // HKDF-SHA256 (RFC 5869) with an all-zero salt and one block of output.
    let mut ext = <HmacSha256 as Mac>::new_from_slice(&[0u8; 32]).expect("any key length");
    ext.update(key);
    let prk = ext.finalize().into_bytes();
    let mut exp = <HmacSha256 as Mac>::new_from_slice(&prk).expect("any key length");
    exp.update(info);
    exp.update(&[1]);
    exp.finalize().into_bytes().into()
}

/// The owner's trousseau key. Wiped when dropped.
pub struct Key([u8; 32]);

impl Drop for Key {
    fn drop(&mut self) {
        for b in self.0.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    }
}

impl Key {
    /// A key from 32 random bytes (the caller's random source).
    pub fn from_bytes(bytes: [u8; 32]) -> Self { Key(bytes) }
    pub fn bytes(&self) -> &[u8; 32] { &self.0 }
    /// Names the key without revealing it: Passport files bundles under it.
    pub fn id(&self) -> [u8; 8] {
        let full = hkdf(&self.0, b"leeloo trousseau v1 id");
        let mut id = [0; 8];
        id.copy_from_slice(&full[..8]);
        id
    }
    fn seal_key(&self) -> [u8; 32] { hkdf(&self.0, b"leeloo trousseau v1 seal") }

    /// The recovery phrase as word indexes: 256 bits and an 8-bit checksum
    /// (SHA-256 of the key), 11 bits per word, as BIP-39 does.
    pub fn words(&self) -> [u16; WORDS] {
        let check = Sha256::digest(self.0)[0];
        let mut bits = [0u8; 33];
        bits[..32].copy_from_slice(&self.0);
        bits[32] = check;
        let mut out = [0u16; WORDS];
        for (i, w) in out.iter_mut().enumerate() {
            let mut v = 0u16;
            for b in 0..11 {
                let at = i * 11 + b;
                v = v << 1 | (bits[at / 8] >> (7 - at % 8) & 1) as u16;
            }
            *w = v;
        }
        out
    }
    /// The key back from its phrase; None when the checksum does not match (a
    /// word mistyped or out of order).
    pub fn from_words(words: &[u16; WORDS]) -> Option<Self> {
        let mut bits = [0u8; 33];
        for (i, w) in words.iter().enumerate() {
            if *w > 2047 { return None; }
            for b in 0..11 {
                if w >> (10 - b) & 1 == 1 {
                    let at = i * 11 + b;
                    bits[at / 8] |= 1 << (7 - at % 8);
                }
            }
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&bits[..32]);
        let ok = Sha256::digest(key)[0] == bits[32];
        for b in bits.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
        if ok { Some(Key(key)) } else { for b in key.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; } None }
    }
}

/// The token Passport asks for before it stores or returns a bundle filed under
/// [`Key::id`]. Derived from the key, so the phrase alone finds the backup again; it
/// reveals nothing about the key, and Passport keeps only its hash.
pub fn access_token(key: &Key) -> [u8; 32] { hkdf(&key.0, b"leeloo trousseau v1 passport access") }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a trousseau, or a version this code does not read.
    NotABundle,
    /// Sealed under another key (another phrase).
    WrongKey,
    /// The key matches but the bundle was changed or cut short.
    Damaged,
    TooBig,
    BadItem,
}

/// The parts of a bundle readable without the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub key_id: [u8; 8],
    /// Seconds since 1970 (UTC) when it was sealed.
    pub created: u64,
}

pub fn header(bundle: &[u8]) -> Result<Header, Error> {
    if bundle.len() < HEADER + TAG || &bundle[..8] != MAGIC { return Err(Error::NotABundle); }
    let mut key_id = [0; 8];
    key_id.copy_from_slice(&bundle[8..16]);
    let created = u64::from_le_bytes(bundle[16..24].try_into().unwrap());
    Ok(Header { key_id, created })
}

/// One named piece of the setup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
}

/// Seals `items` under `key`. `nonce` must be fresh random bytes for every bundle.
pub fn seal(key: &Key, nonce: [u8; 24], created: u64, items: &[(&[u8], &[u8])]) -> Result<Vec<u8>, Error> {
    if items.len() > MAX_ITEMS { return Err(Error::TooBig); }
    let mut plain = Vec::new();
    plain.push(items.len() as u8);
    for (name, data) in items {
        if name.is_empty() || name.len() > NAME_MAX { return Err(Error::BadItem); }
        if plain.len() + 5 + name.len() + data.len() + HEADER + TAG > MAX_BUNDLE { return Err(Error::TooBig); }
        plain.push(name.len() as u8);
        plain.extend_from_slice(name);
        plain.extend_from_slice(&(data.len() as u32).to_le_bytes());
        plain.extend_from_slice(data);
    }
    let mut out = Vec::with_capacity(HEADER + plain.len() + TAG);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&key.id());
    out.extend_from_slice(&created.to_le_bytes());
    out.extend_from_slice(&nonce);
    let mut sk = key.seal_key();
    let cipher = XChaCha20Poly1305::new((&sk).into());
    let sealed = cipher.encrypt(XNonce::from_slice(&nonce), Payload { msg: &plain, aad: &out[..HEADER] });
    for b in plain.iter_mut().chain(sk.iter_mut()) { unsafe { core::ptr::write_volatile(b, 0) }; }
    out.extend_from_slice(&sealed.map_err(|_| Error::TooBig)?);
    Ok(out)
}

/// Opens a bundle sealed under `key`.
pub fn open(key: &Key, bundle: &[u8]) -> Result<Vec<Item>, Error> {
    if bundle.len() > MAX_BUNDLE { return Err(Error::TooBig); }
    let h = header(bundle)?;
    if h.key_id != key.id() { return Err(Error::WrongKey); }
    let mut sk = key.seal_key();
    let cipher = XChaCha20Poly1305::new((&sk).into());
    let plain = cipher.decrypt(XNonce::from_slice(&bundle[24..HEADER]), Payload { msg: &bundle[HEADER..], aad: &bundle[..HEADER] });
    for b in sk.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    let mut plain = plain.map_err(|_| Error::Damaged)?;
    let items = parse(&plain);
    for b in plain.iter_mut() { unsafe { core::ptr::write_volatile(b, 0) }; }
    items
}

fn parse(p: &[u8]) -> Result<Vec<Item>, Error> {
    let (&n, mut rest) = p.split_first().ok_or(Error::Damaged)?;
    if n as usize > MAX_ITEMS { return Err(Error::Damaged); }
    let mut items = Vec::new();
    for _ in 0..n {
        let (&nl, r) = rest.split_first().ok_or(Error::Damaged)?;
        let nl = nl as usize;
        if nl == 0 || nl > NAME_MAX || r.len() < nl + 4 { return Err(Error::Damaged); }
        let name = r[..nl].to_vec();
        let dl = u32::from_le_bytes(r[nl..nl + 4].try_into().unwrap()) as usize;
        let r = &r[nl + 4..];
        if r.len() < dl { return Err(Error::Damaged); }
        items.push(Item { name, data: r[..dl].to_vec() });
        rest = &r[dl..];
    }
    if !rest.is_empty() { return Err(Error::Damaged); }
    Ok(items)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn key(n: u8) -> Key { Key::from_bytes([n; 32]) }

    #[test]
    fn wordlist_is_bip39() {
        assert_eq!(WORDLIST.lines().count(), 2048);
        assert_eq!((word(0), word(2047)), ("abandon", "zoo"));
        assert_eq!(find("Zoo"), Some(2047));
        assert_eq!(find("aban"), Some(0), "four letters name one word");
        assert_eq!(find("ab"), None);
        assert_eq!(find("notaword"), None);
    }

    #[test]
    fn phrase_matches_bip39_test_vectors() {
        // BIP-39 vector: 256 bits of 0x00 -> "abandon" x23 + "art".
        let w = Key::from_bytes([0; 32]).words();
        assert!(w[..23].iter().all(|i| word(*i) == "abandon"));
        assert_eq!(word(w[23]), "art");
        // 0x7f x32 -> "legal winner thank year wave sausage worth useful legal winner thank
        // year wave sausage worth useful legal winner thank year wave sausage worth title".
        let w = Key::from_bytes([0x7f; 32]).words();
        assert_eq!((word(w[0]), word(w[1]), word(w[23])), ("legal", "winner", "title"));
        let back = Key::from_words(&w).unwrap();
        assert_eq!(back.bytes(), &[0x7f; 32]);
    }

    #[test]
    fn a_wrong_word_is_caught() {
        let mut w = key(9).words();
        w[5] ^= 1;
        assert!(Key::from_words(&w).is_none());
        let mut w = key(9).words();
        w.swap(0, 1);
        assert!(w[0] == w[1] || Key::from_words(&w).is_none());
    }

    #[test]
    fn seals_and_opens() {
        let k = key(7);
        let items: [(&[u8], &[u8]); 3] = [(b"wifi", b"home=secret\n"), (b"tether", b"host=192.168.1.177\npin=123456\n"), (b"empty", b"")];
        let b = seal(&k, [3; 24], 1_795_000_000, &items).unwrap();
        assert_eq!(header(&b).unwrap(), Header { key_id: k.id(), created: 1_795_000_000 });
        assert!(!b.windows(6).any(|w| w == b"secret"), "nothing readable without the key");
        let got = open(&k, &b).unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!((&got[1].name[..], &got[1].data[..]), (&b"tether"[..], &b"host=192.168.1.177\npin=123456\n"[..]));
        // From the phrase, as on a fresh install.
        let again = Key::from_words(&k.words()).unwrap();
        assert_eq!(open(&again, &b).unwrap(), got);
    }

    #[test]
    fn wrong_key_and_changes_are_refused() {
        let b = seal(&key(1), [0; 24], 0, &[(b"a", b"b")]).unwrap();
        assert_eq!(open(&key(2), &b), Err(Error::WrongKey));
        let mut c = b.clone();
        let last = c.len() - 1;
        c[last] ^= 1;
        assert_eq!(open(&key(1), &c), Err(Error::Damaged));
        let mut d = b.clone();
        d[16] ^= 1; // the date is bound in too
        assert_eq!(open(&key(1), &d), Err(Error::Damaged));
        assert_eq!(open(&key(1), b"nope"), Err(Error::NotABundle));
        assert_eq!(seal(&key(1), [0; 24], 0, &[(b"", b"x")]), Err(Error::BadItem));
    }
}
