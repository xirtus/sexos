// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bytes as decimal digits, the way `FIDO:/` QR codes carry CBOR: every 7 bytes (read as a
//! little-endian integer) become 17 digits, and a shorter tail of n bytes becomes
//! `WIDTHS[n]` digits. Digits fit QR numeric mode, which is denser than byte mode.

use alloc::string::String;
use alloc::vec::Vec;

const CHUNK: usize = 7;
const CHUNK_DIGITS: usize = 17;
const WIDTHS: [usize; 8] = [0, 3, 5, 8, 10, 13, 15, 17];

pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(CHUNK) * CHUNK_DIGITS);
    for chunk in bytes.chunks(CHUNK) {
        let mut v = [0u8; 8];
        v[..chunk.len()].copy_from_slice(chunk);
        let mut n = u64::from_le_bytes(v);
        let width = WIDTHS[chunk.len()];
        let mut buf = [b'0'; CHUNK_DIGITS];
        for i in (0..width).rev() {
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        out.push_str(core::str::from_utf8(&buf[..width]).unwrap());
    }
    out
}

pub fn decode(digits: &str) -> Option<Vec<u8>> {
    let d = digits.as_bytes();
    let mut out = Vec::with_capacity(d.len() / CHUNK_DIGITS * CHUNK + CHUNK);
    let mut at = 0;
    while at < d.len() {
        let take = (d.len() - at).min(CHUNK_DIGITS);
        let n_bytes = WIDTHS.iter().position(|&w| w == take).filter(|&n| n > 0)?;
        let mut v: u64 = 0;
        for &c in &d[at..at + take] {
            if !c.is_ascii_digit() { return None }
            v = v.checked_mul(10)?.checked_add((c - b'0') as u64)?;
        }
        if n_bytes < 8 && v >> (n_bytes * 8) != 0 { return None }
        out.extend_from_slice(&v.to_le_bytes()[..n_bytes]);
        at += take;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_golden() {
        // Chromium v2_handshake_unittest.cc: "The encoding ... should not change."
        assert_eq!(encode(&[b'a', b'b', 255]), "16736865");
    }

    #[test]
    fn round_trips_every_length() {
        let data: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(37).wrapping_add(11)).collect();
        for n in 0..data.len() {
            assert_eq!(decode(&encode(&data[..n])).unwrap(), &data[..n]);
        }
        assert_eq!(decode(&encode(&[0xFF; 7])).unwrap(), [0xFF; 7]);
    }

    #[test]
    fn refuses_bad_digits() {
        assert!(decode("a").is_none());
        assert!(decode("abc").is_none());
        assert!(decode("999").is_none()); // 999 > 0xFF
        assert!(decode("0000").is_none()); // no tail is 4 digits long
    }
}
