// SPDX-License-Identifier: GPL-3.0-only
//! A window's pixels (`0x00RRGGBB` words) as an 8-bit RGB PNG, scaled down by whole
//! steps so a big screen stays a size a model takes.
use alloc::vec::Vec;

fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for p in parts {
        for &b in *p {
            c ^= b as u32;
            for _ in 0..8 { c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 }; }
        }
    }
    !c
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[kind, data]).to_be_bytes());
}

/// The step that brings `width` to at most `max_width` (1 when it fits).
pub fn step_for(width: usize, max_width: usize) -> usize { width.div_ceil(max_width.max(1)).max(1) }

/// Encodes `width` x `height` pixels laid out `stride` words a row, averaging each
/// `step` x `step` square into one pixel. Answers the PNG and its size.
pub fn encode(pixels: &[u32], width: usize, height: usize, stride: usize, step: usize) -> (Vec<u8>, usize, usize) {
    let step = step.max(1);
    let (w, h) = (width / step, height / step);
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    let n = (step * step) as u32;
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for dy in 0..step {
                let row = (y * step + dy) * stride;
                for dx in 0..step {
                    let p = pixels.get(row + x * step + dx).copied().unwrap_or(0);
                    r += p >> 16 & 255; g += p >> 8 & 255; b += p & 255;
                }
            }
            raw.extend_from_slice(&[(r / n) as u8, (g / n) as u8, (b / n) as u8]);
        }
    }
    let mut out = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 4));
    chunk(&mut out, b"IEND", &[]);
    (out, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crc_matches_the_standard() { assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082); }
    #[test]
    fn encodes_and_averages() {
        // 4x2, every other column red then blue; step 2 averages to purple.
        let px = [0xFF0000, 0x0000FF, 0xFF0000, 0x0000FF, 0xFF0000, 0x0000FF, 0xFF0000, 0x0000FF, 0x123456];
        let (png, w, h) = encode(&px, 4, 2, 4, 2);
        assert_eq!((w, h), (2, 1));
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(&[0xAE, 0x42, 0x60, 0x82]));
        let idat = png.windows(4).position(|w| w == b"IDAT").unwrap();
        let len = u32::from_be_bytes(png[idat - 4..idat].try_into().unwrap()) as usize;
        let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&png[idat + 4..idat + 4 + len]).unwrap();
        assert_eq!(raw, [0, 127, 0, 127, 127, 0, 127]);
        assert_eq!(step_for(1920, 1280), 2);
        assert_eq!(step_for(1280, 1280), 1);
    }
}
