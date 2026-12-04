// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! CRC-32 (IEEE 802.3, reflected, polynomial 0xEDB88320): Sony controllers check it
//! on every Bluetooth output report, computed over a one-byte prefix and the report.

const fn table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 { c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 }; k += 1; }
        t[i] = c;
        i += 1;
    }
    t
}
static TABLE: [u32; 256] = table();

/// The CRC of `parts` one after the other.
pub fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = !0u32;
    for p in parts { for b in *p { c = TABLE[((c ^ *b as u32) & 0xFF) as usize] ^ (c >> 8); } }
    !c
}

#[cfg(test)]
mod tests {
    #[test]
    fn check_value() { assert_eq!(super::crc32(&[b"1234", b"56789"]), 0xCBF4_3926); }
}
