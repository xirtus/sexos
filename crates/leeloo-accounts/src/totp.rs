// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! 2-step codes from an authenticator app: TOTP (RFC 6238) with SHA-1, 6 digits and 30
//! seconds, the settings every authenticator app understands.

use alloc::string::String;
use alloc::vec::Vec;
use hmac::{Hmac, Mac};
use sha1::Sha1;

pub const DIGITS: u32 = 6;
pub const PERIOD: u64 = 30;
/// A code from the step before or after also counts (phone clock drift, slow typing).
pub const WINDOW: u64 = 1;

pub fn hotp(secret: &[u8], counter: u64) -> u32 {
    let mut m = <Hmac<Sha1> as Mac>::new_from_slice(secret).expect("any key length");
    m.update(&counter.to_be_bytes());
    let h = m.finalize().into_bytes();
    let o = (h[19] & 0x0F) as usize;
    let bin = u32::from_be_bytes([h[o] & 0x7F, h[o + 1], h[o + 2], h[o + 3]]);
    bin % 10u32.pow(DIGITS)
}

pub fn code_at(secret: &[u8], unix: u64) -> u32 { hotp(secret, unix / PERIOD) }

/// Checks `code` at time `unix`. `last_step` is the step of the last code accepted for
/// this account: a code is good once, so a code seen over a shoulder cannot be reused.
/// Returns the step to remember.
pub fn verify(secret: &[u8], code: &str, unix: u64, last_step: u64) -> Option<u64> {
    let code = code.trim();
    if code.len() != DIGITS as usize || !code.bytes().all(|c| c.is_ascii_digit()) { return None }
    let want: u32 = code.parse().ok()?;
    let now = unix / PERIOD;
    let mut found = None;
    for step in now.saturating_sub(WINDOW)..=now + WINDOW {
        // Compare every candidate so timing does not say which step matched.
        if hotp(secret, step) == want && step > last_step && found.is_none() { found = Some(step) }
    }
    found
}

const B32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn base32(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buf, mut bits) = (0u32, 0);
    for &b in bytes {
        buf = buf << 8 | b as u32;
        bits += 8;
        while bits >= 5 { bits -= 5; out.push(B32[(buf >> bits & 31) as usize] as char) }
    }
    if bits > 0 { out.push(B32[(buf << (5 - bits) & 31) as usize] as char) }
    out
}

pub fn unbase32(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buf, mut bits) = (0u32, 0);
    for c in text.bytes().filter(|c| !matches!(c, b' ' | b'-' | b'=')) {
        let v = B32.iter().position(|&a| a == c.to_ascii_uppercase())? as u32;
        buf = buf << 5 | v;
        bits += 5;
        if bits >= 8 { bits -= 8; out.push((buf >> bits) as u8) }
    }
    Some(out)
}

/// The `otpauth://` text an authenticator app reads from a QR code when 2-step is turned on.
pub fn otpauth_uri(secret: &[u8], issuer: &str, account: &str) -> String {
    let mut s = String::from("otpauth://totp/");
    escape(&mut s, issuer);
    s.push(':');
    escape(&mut s, account);
    s.push_str("?secret=");
    s.push_str(&base32(secret));
    s.push_str("&issuer=");
    escape(&mut s, issuer);
    s.push_str("&algorithm=SHA1&digits=6&period=30");
    s
}

fn escape(out: &mut String, text: &str) {
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(b as char) } else {
            out.push('%');
            out.push(b"0123456789ABCDEF"[(b >> 4) as usize] as char);
            out.push(b"0123456789ABCDEF"[(b & 15) as usize] as char);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4226_and_rfc6238_vectors() {
        let key = b"12345678901234567890";
        let hotp_expected = [755224, 287082, 359152, 969429, 338314, 254676, 287922, 162583, 399871, 520489];
        for (i, &e) in hotp_expected.iter().enumerate() { assert_eq!(hotp(key, i as u64), e) }
        // RFC 6238 SHA-1 vectors, last six of the eight digits.
        assert_eq!(code_at(key, 59), 287082);
        assert_eq!(code_at(key, 1111111109), 81804);
        assert_eq!(code_at(key, 1234567890), 5924);
        assert_eq!(code_at(key, 2000000000), 279037);
    }

    #[test]
    fn codes_work_once_and_only_near_now() {
        let key = b"12345678901234567890";
        let step = verify(key, "287082", 59, 0).unwrap();
        assert_eq!(verify(key, "287082", 59, step), None, "replay");
        assert_eq!(verify(key, "081804", 1111111109 + 30, 0), Some(1111111109 / 30), "one step late is fine");
        assert_eq!(verify(key, "081804", 1111111109 + 90, 0), None, "three steps late is not");
        assert_eq!(verify(key, "28708", 59, 0), None);
        assert_eq!(verify(key, "abcdef", 59, 0), None);
    }

    #[test]
    fn base32_round_trip_and_uri() {
        assert_eq!(base32(b"foobar"), "MZXW6YTBOI");
        assert_eq!(unbase32("mzxw 6ytb oi").unwrap(), b"foobar");
        let uri = otpauth_uri(b"12345678901234567890", "SexOS", "andreas@x17");
        assert_eq!(uri, "otpauth://totp/SexOS:andreas%40x17?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=SexOS&algorithm=SHA1&digits=6&period=30");
    }
}
