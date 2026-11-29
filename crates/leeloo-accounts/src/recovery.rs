// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Recovery codes: shown once when 2-step is turned on, each good for one sign-in when
//! the phone or authenticator app is lost. Only their SHA-256 hashes are kept.

use alloc::string::String;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

pub const COUNT: usize = 10;
/// Characters without look-alikes (no 0/O, 1/I/L, U).
const SAFE: &[u8; 30] = b"23456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Makes [`COUNT`] codes like `7KQM-3XWP-H2RT` from 8 random bytes each (about 59 bits per code).
/// Returns the codes to show and the hashes to keep.
pub fn generate(random: &[[u8; 8]; COUNT]) -> (Vec<String>, Vec<[u8; 32]>) {
    let mut codes = Vec::with_capacity(COUNT);
    let mut hashes = Vec::with_capacity(COUNT);
    for r in random {
        let mut v = u64::from_le_bytes(*r);
        let mut s = String::with_capacity(14);
        for i in 0..12 {
            if i == 4 || i == 8 { s.push('-') }
            s.push(SAFE[(v % SAFE.len() as u64) as usize] as char);
            v /= SAFE.len() as u64;
        }
        hashes.push(hash(&s).expect("well-formed"));
        codes.push(s);
    }
    (codes, hashes)
}

/// The hash of a typed code: case, spaces and dashes do not matter.
pub fn hash(typed: &str) -> Option<[u8; 32]> {
    let mut norm = String::with_capacity(12);
    for c in typed.chars().filter(|c| !matches!(c, ' ' | '-')) {
        let c = c.to_ascii_uppercase();
        if !SAFE.contains(&(c as u8)) || !c.is_ascii() { return None }
        norm.push(c);
    }
    if norm.len() != 12 { return None }
    Some(Sha256::digest(norm.as_bytes()).into())
}

/// Uses a code: if it matches one of `kept`, removes it and returns true.
pub fn redeem(kept: &mut Vec<[u8; 32]>, typed: &str) -> bool {
    let Some(h) = hash(typed) else { return false };
    let mut hit = None;
    for (i, k) in kept.iter().enumerate() {
        if k.iter().zip(&h).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0 { hit = Some(i) }
    }
    if let Some(i) = hit { kept.remove(i); true } else { false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_code_works_once() {
        let mut r = [[0u8; 8]; COUNT];
        for (i, x) in r.iter_mut().enumerate() { *x = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes() }
        let (codes, mut kept) = generate(&r);
        assert_eq!(codes.len(), COUNT);
        assert!(codes.iter().all(|c| c.len() == 14 && c.as_bytes()[4] == b'-'));
        let typed = codes[3].to_ascii_lowercase().replace('-', " ");
        assert!(redeem(&mut kept, &typed));
        assert!(!redeem(&mut kept, &codes[3]));
        assert_eq!(kept.len(), COUNT - 1);
        assert!(!redeem(&mut kept, "AAAA-AAAA-AAA"));
        assert!(!redeem(&mut kept, "0000-0000-0000"));
    }
}
