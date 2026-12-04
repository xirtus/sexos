// SPDX-License-Identifier: GPL-3.0-only
//! SHA-256 checks for downloads: the digest GitHub lists beside each release file
//! (`"digest": "sha256:…"`), or a checksum file the developer published with the
//! release (`SHA256SUMS`, `checksums.txt`, `NAME.sha256`, GNU or BSD style).
use alloc::string::String;
use sha2::{Digest, Sha256};

pub type Hash = [u8; 32];

/// SHA-256 of bytes that arrive a piece at a time.
#[derive(Clone, Default)]
pub struct Hasher(Sha256);

impl core::fmt::Debug for Hasher {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result { f.write_str("Hasher") }
}

impl Hasher {
    pub fn new() -> Hasher { Hasher(Sha256::new()) }
    pub fn update(&mut self, bytes: &[u8]) { self.0.update(bytes); }
    pub fn finish(self) -> Hash { self.0.finalize().into() }
}

pub fn sha256(bytes: &[u8]) -> Hash { let mut h = Hasher::new(); h.update(bytes); h.finish() }

pub fn hex(h: &Hash) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(64);
    for b in h { s.push(D[(b >> 4) as usize] as char); s.push(D[(b & 15) as usize] as char); }
    s
}

/// 64 hex digits, either case.
pub fn parse_hex(text: &str) -> Option<Hash> {
    let t = text.trim().as_bytes();
    if t.len() != 64 { return None; }
    let mut h = [0u8; 32];
    for (i, pair) in t.chunks(2).enumerate() {
        let d = |b: u8| (b as char).to_digit(16);
        h[i] = (d(pair[0])? * 16 + d(pair[1])?) as u8;
    }
    Some(h)
}

/// GitHub's asset digest, `sha256:HEX`. Other algorithms are not ours to trust.
pub fn parse_digest(text: &str) -> Option<Hash> {
    let (algo, value) = text.split_once(':')?;
    if !algo.trim().eq_ignore_ascii_case("sha256") { return None; }
    parse_hex(value)
}

/// The hash a checksum file gives for `name`. Reads `HEX  name`, `HEX *name`,
/// `HEX  ./dir/name`, BSD `SHA256 (name) = HEX`, and a file holding one bare hash
/// (as `NAME.sha256` files often do) when `single` is true.
pub fn find_in_sums(text: &str, name: &str, single: bool) -> Option<Hash> {
    let base = |p: &str| -> String { String::from(p.rsplit(['/', '\\']).next().unwrap_or(p)) };
    let mut only = None;
    let mut lines = 0;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        lines += 1;
        if let Some(rest) = line.strip_prefix("SHA256 (").or_else(|| line.strip_prefix("SHA2-256 (")) {
            if let Some((file, hash)) = rest.split_once(") = ") {
                if base(file) == name { return parse_hex(hash); }
            }
            continue;
        }
        let mut words = line.splitn(2, char::is_whitespace);
        let (Some(hash), rest) = (words.next(), words.next()) else { continue };
        match rest.map(|r| r.trim_start().trim_start_matches('*')) {
            Some(file) if base(file.trim()) == name => return parse_hex(hash),
            None => only = parse_hex(hash),
            _ => {}
        }
    }
    if single && lines == 1 { only } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    #[test]
    fn hashes_in_pieces_like_at_once() {
        let mut h = Hasher::new();
        h.update(b"a"); h.update(b"bc");
        assert_eq!(hex(&h.finish()), ABC);
        assert_eq!(parse_hex(&ABC.to_uppercase()), Some(sha256(b"abc")));
        assert_eq!(parse_digest(&alloc::format!("sha256:{ABC}")), Some(sha256(b"abc")));
        assert_eq!(parse_digest(&alloc::format!("sha512:{ABC}")), None);
    }
    #[test]
    fn reads_every_checksum_file_style() {
        let gnu = alloc::format!("{ABC}  Game-Linux.zip\n{}  other.zip\n", "0".repeat(64));
        assert_eq!(find_in_sums(&gnu, "Game-Linux.zip", false), Some(sha256(b"abc")));
        assert_eq!(find_in_sums(&gnu, "missing.zip", false), None);
        let star = alloc::format!("{ABC} *./out/Game-Linux.zip");
        assert_eq!(find_in_sums(&star, "Game-Linux.zip", false), Some(sha256(b"abc")));
        let bsd = alloc::format!("SHA256 (Game-Linux.zip) = {ABC}");
        assert_eq!(find_in_sums(&bsd, "Game-Linux.zip", false), Some(sha256(b"abc")));
        assert_eq!(find_in_sums(ABC, "Game-Linux.zip", true), Some(sha256(b"abc")));
        assert_eq!(find_in_sums(ABC, "Game-Linux.zip", false), None);
    }
}
