// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! QR Code Model 2 encoder (ISO/IEC 18004): numeric, alphanumeric and byte segments,
//! versions 1 to 40, all four error-correction levels, automatic mask choice.
//!
//! The lock screen uses it for the `FIDO:/` sign-in code ([`fido_code`]); any other part of
//! the system can use [`QrCode::encode_text`] (Wi-Fi sharing, pairing...).

use alloc::vec;
use alloc::vec::Vec;

use crate::{Error, Result};

/// How much of the code can be damaged (or covered by a logo) and still read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ecc {
    /// About 7 %.
    Low,
    /// About 15 %.
    Medium,
    /// About 25 %.
    Quartile,
    /// About 30 %: enough for a small logo in the middle.
    High,
}

impl Ecc {
    fn idx(self) -> usize { self as usize }
    fn format_bits(self) -> u32 {
        match self { Ecc::Low => 1, Ecc::Medium => 0, Ecc::Quartile => 3, Ecc::High => 2 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode { Numeric, Alphanumeric, Byte }

impl Mode {
    fn indicator(self) -> u32 { match self { Mode::Numeric => 1, Mode::Alphanumeric => 2, Mode::Byte => 4 } }
    fn count_bits(self, ver: usize) -> usize {
        let i = if ver <= 9 { 0 } else if ver <= 26 { 1 } else { 2 };
        match self { Mode::Numeric => [10, 12, 14][i], Mode::Alphanumeric => [9, 11, 13][i], Mode::Byte => [8, 16, 16][i] }
    }
}

const ALNUM: &[u8; 45] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// A run of data in one mode.
#[derive(Debug, Clone)]
pub struct Segment { mode: Mode, chars: usize, bits: Vec<bool> }

fn push_bits(bits: &mut Vec<bool>, v: u32, n: usize) {
    for i in (0..n).rev() { bits.push(v >> i & 1 != 0) }
}

impl Segment {
    /// Decimal digits only.
    pub fn numeric(digits: &str) -> Result<Segment> {
        let d = digits.as_bytes();
        if !d.iter().all(u8::is_ascii_digit) { return Err(Error::Malformed) }
        let mut bits = Vec::with_capacity(d.len() * 10 / 3 + 4);
        for group in d.chunks(3) {
            let v = group.iter().fold(0u32, |a, &c| a * 10 + (c - b'0') as u32);
            push_bits(&mut bits, v, group.len() * 3 + 1);
        }
        Ok(Segment { mode: Mode::Numeric, chars: d.len(), bits })
    }

    /// Digits, capital letters, space and `$%*+-./:`.
    pub fn alphanumeric(text: &str) -> Result<Segment> {
        let idx = |c: &u8| ALNUM.iter().position(|a| a == c).map(|p| p as u32);
        let t = text.as_bytes();
        let mut bits = Vec::with_capacity(t.len() * 11 / 2 + 6);
        for pair in t.chunks(2) {
            let a = idx(&pair[0]).ok_or(Error::Malformed)?;
            if let Some(b) = pair.get(1) {
                push_bits(&mut bits, a * 45 + idx(b).ok_or(Error::Malformed)?, 11);
            } else {
                push_bits(&mut bits, a, 6);
            }
        }
        Ok(Segment { mode: Mode::Alphanumeric, chars: t.len(), bits })
    }

    pub fn bytes(data: &[u8]) -> Segment {
        let mut bits = Vec::with_capacity(data.len() * 8);
        for &b in data { push_bits(&mut bits, b as u32, 8) }
        Segment { mode: Mode::Byte, chars: data.len(), bits }
    }

    fn total_bits(segs: &[Segment], ver: usize) -> Option<usize> {
        let mut n = 0usize;
        for s in segs {
            let cb = s.mode.count_bits(ver);
            if s.chars >= 1 << cb { return None }
            n += 4 + cb + s.bits.len();
        }
        Some(n)
    }
}

/// A finished symbol: `size` × `size` modules, dark = true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    pub version: usize,
    pub size: usize,
    pub ecc: Ecc,
    pub mask: u8,
    modules: Vec<bool>,
}

/// The sign-in code for a `FIDO:/` string: the prefix in alphanumeric mode and the digits in
/// numeric mode, at least `Quartile` so a logo can sit in the middle.
pub fn fido_code(fido_url: &str) -> Result<QrCode> {
    let digits = fido_url.strip_prefix("FIDO:/").ok_or(Error::Malformed)?;
    QrCode::encode_segments(&[Segment::alphanumeric("FIDO:/")?, Segment::numeric(digits)?], Ecc::Quartile)
}

impl QrCode {
    /// Picks the densest mode the whole text allows.
    pub fn encode_text(text: &str, ecc: Ecc) -> Result<QrCode> {
        let seg = Segment::numeric(text).or_else(|_| Segment::alphanumeric(text)).unwrap_or_else(|_| Segment::bytes(text.as_bytes()));
        QrCode::encode_segments(&[seg], ecc)
    }

    /// The smallest version that holds `segs` at `ecc` (raised to a stronger level when it
    /// still fits that version).
    pub fn encode_segments(segs: &[Segment], ecc: Ecc) -> Result<QrCode> {
        let (ver, used) = (1..=40)
            .find_map(|v| Segment::total_bits(segs, v).filter(|&n| n <= data_codewords(v, ecc) * 8).map(|n| (v, n)))
            .ok_or(Error::TooLarge)?;
        let mut ecc = ecc;
        for better in [Ecc::Medium, Ecc::Quartile, Ecc::High] {
            if better > ecc && used <= data_codewords(ver, better) * 8 { ecc = better }
        }

        let capacity = data_codewords(ver, ecc) * 8;
        let mut bits = Vec::with_capacity(capacity);
        for s in segs {
            push_bits(&mut bits, s.mode.indicator(), 4);
            push_bits(&mut bits, s.chars as u32, s.mode.count_bits(ver));
            bits.extend_from_slice(&s.bits);
        }
        let term = (capacity - bits.len()).min(4);
        bits.extend(core::iter::repeat_n(false, term));
        while bits.len() % 8 != 0 { bits.push(false) }
        let mut pad = [0xEC, 0x11].into_iter().cycle();
        while bits.len() < capacity { push_bits(&mut bits, pad.next().unwrap(), 8) }

        let data: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0u8, |a, &b| a << 1 | b as u8)).collect();
        Ok(QrCode::from_codewords(ver, ecc, &data))
    }

    fn from_codewords(ver: usize, ecc: Ecc, data: &[u8]) -> QrCode {
        let size = ver * 4 + 17;
        let mut q = QrCode { version: ver, size, ecc, mask: 0, modules: vec![false; size * size] };
        let mut function = vec![false; size * size];
        q.draw_function_patterns(&mut function);
        let all = add_ecc_and_interleave(data, ver, ecc);
        q.draw_codewords(&all, &function);

        let mut best = (u32::MAX, 0u8);
        for m in 0..8u8 {
            q.apply_mask(m, &function);
            q.draw_format(m, &mut function);
            let p = q.penalty();
            if p < best.0 { best = (p, m) }
            q.apply_mask(m, &function); // XOR again undoes it
        }
        q.mask = best.1;
        q.apply_mask(best.1, &function);
        q.draw_format(best.1, &mut function);
        q
    }

    /// Whether the module at column `x`, row `y` is dark. Outside the symbol is light.
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y * self.size + x]
    }

    fn set(&mut self, x: usize, y: usize, dark: bool, function: &mut [bool]) {
        self.modules[y * self.size + x] = dark;
        function[y * self.size + x] = true;
    }

    fn draw_function_patterns(&mut self, f: &mut [bool]) {
        let size = self.size;
        for i in 0..size {
            self.set(6, i, i % 2 == 0, f);
            self.set(i, 6, i % 2 == 0, f);
        }
        self.draw_finder(3, 3, f);
        self.draw_finder(size as i32 - 4, 3, f);
        self.draw_finder(3, size as i32 - 4, f);

        let pos = alignment_positions(self.version);
        let n = pos.len();
        for i in 0..n {
            for j in 0..n {
                if (i == 0 && j == 0) || (i == 0 && j == n - 1) || (i == n - 1 && j == 0) { continue }
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let dark = dx.abs().max(dy.abs()) != 1;
                        self.set((pos[i] as i32 + dx) as usize, (pos[j] as i32 + dy) as usize, dark, f);
                    }
                }
            }
        }
        self.draw_format(0, f); // reserves the format area; real bits come with the mask
        if self.version >= 7 {
            let mut rem = self.version as u32;
            for _ in 0..12 { rem = (rem << 1) ^ ((rem >> 11) * 0x1F25) }
            let bits = (self.version as u32) << 12 | rem;
            for i in 0..18 {
                let dark = bits >> i & 1 != 0;
                let a = size - 11 + i % 3;
                let b = i / 3;
                self.set(a, b, dark, f);
                self.set(b, a, dark, f);
            }
        }
    }

    fn draw_finder(&mut self, cx: i32, cy: i32, f: &mut [bool]) {
        for dy in -4i32..=4 {
            for dx in -4i32..=4 {
                let (x, y) = (cx + dx, cy + dy);
                if x < 0 || y < 0 || x >= self.size as i32 || y >= self.size as i32 { continue }
                let d = dx.abs().max(dy.abs());
                self.set(x as usize, y as usize, d != 2 && d != 4, f);
            }
        }
    }

    fn draw_format(&mut self, mask: u8, f: &mut [bool]) {
        let data = self.ecc.format_bits() << 3 | mask as u32;
        let mut rem = data;
        for _ in 0..10 { rem = (rem << 1) ^ ((rem >> 9) * 0x537) }
        let bits = (data << 10 | rem) ^ 0x5412;
        let bit = |i: usize| bits >> i & 1 != 0;
        let size = self.size;
        for i in 0..=5 { self.set(8, i, bit(i), f) }
        self.set(8, 7, bit(6), f);
        self.set(8, 8, bit(7), f);
        self.set(7, 8, bit(8), f);
        for i in 9..15 { self.set(14 - i, 8, bit(i), f) }
        for i in 0..8 { self.set(size - 1 - i, 8, bit(i), f) }
        for i in 8..15 { self.set(8, size - 15 + i, bit(i), f) }
        self.set(8, size - 8, true, f);
    }

    fn draw_codewords(&mut self, data: &[u8], f: &[bool]) {
        let size = self.size;
        let total = data.len() * 8;
        let mut i = 0;
        let mut right = size as i32 - 1;
        while right >= 1 {
            if right == 6 { right = 5 }
            for vert in 0..size {
                for j in 0..2 {
                    let x = (right - j) as usize;
                    let upward = (right + 1) & 2 == 0;
                    let y = if upward { size - 1 - vert } else { vert };
                    if !f[y * size + x] && i < total {
                        self.modules[y * size + x] = data[i >> 3] >> (7 - (i & 7)) & 1 != 0;
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
    }

    fn apply_mask(&mut self, mask: u8, f: &[bool]) {
        let size = self.size;
        for y in 0..size {
            for x in 0..size {
                let flip = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                if flip && !f[y * size + x] { self.modules[y * size + x] ^= true }
            }
        }
    }

    /// The standard's penalty score (lower reads better).
    fn penalty(&self) -> u32 {
        let n = self.size;
        let mut score = 0u32;
        for horizontal in [true, false] {
            for a in 0..n {
                let at = |b: usize| if horizontal { self.get(b, a) } else { self.get(a, b) };
                let mut run = 1;
                for b in 1..n {
                    if at(b) == at(b - 1) { run += 1 } else { if run >= 5 { score += 3 + run - 5 } run = 1 }
                }
                if run >= 5 { score += 3 + run - 5 }
                // 1:1:3:1:1 finder look-alikes with four light modules on one side.
                const PAT: [bool; 7] = [true, false, true, true, true, false, true];
                for b in 0..n.saturating_sub(6) {
                    if (0..7).all(|k| at(b + k) == PAT[k]) {
                        let light = |from: isize| (from..from + 4).all(|k| k < 0 || k as usize >= n || !at(k as usize));
                        if light(b as isize - 4) { score += 40 }
                        if light(b as isize + 7) { score += 40 }
                    }
                }
            }
        }
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                let c = self.get(x, y);
                if c == self.get(x + 1, y) && c == self.get(x, y + 1) && c == self.get(x + 1, y + 1) { score += 3 }
            }
        }
        let dark = self.modules.iter().filter(|&&d| d).count() as i64;
        let total = (n * n) as i64;
        let k = ((dark * 20 - total * 10).abs() + total - 1) / total - 1;
        score + 10 * k as u32
    }
}

fn alignment_positions(ver: usize) -> Vec<usize> {
    if ver == 1 { return Vec::new() }
    let n = ver / 7 + 2;
    let step = (ver * 8 + n * 3 + 5) / (n * 4 - 4) * 2;
    let size = ver * 4 + 17;
    let mut p: Vec<usize> = (0..n - 1).map(|i| size - 7 - i * step).collect();
    p.push(6);
    p.reverse();
    p
}

fn raw_data_modules(ver: usize) -> usize {
    let mut r = (16 * ver + 128) * ver + 64;
    if ver >= 2 {
        let n = ver / 7 + 2;
        r -= (25 * n - 10) * n - 55;
        if ver >= 7 { r -= 36 }
    }
    r
}

fn data_codewords(ver: usize, ecc: Ecc) -> usize {
    raw_data_modules(ver) / 8 - ECC_PER_BLOCK[ecc.idx()][ver] as usize * BLOCKS[ecc.idx()][ver] as usize
}

fn add_ecc_and_interleave(data: &[u8], ver: usize, ecc: Ecc) -> Vec<u8> {
    let blocks = BLOCKS[ecc.idx()][ver] as usize;
    let ecc_len = ECC_PER_BLOCK[ecc.idx()][ver] as usize;
    let raw = raw_data_modules(ver) / 8;
    let short_blocks = blocks - raw % blocks;
    let short_len = raw / blocks;
    let divisor = rs_divisor(ecc_len);

    let mut all: Vec<Vec<u8>> = Vec::with_capacity(blocks);
    let mut k = 0;
    for i in 0..blocks {
        let len = short_len - ecc_len + usize::from(i >= short_blocks);
        let mut block = data[k..k + len].to_vec();
        k += len;
        let rem = rs_remainder(&block, &divisor);
        if i < short_blocks { block.push(0) } // placeholder so all blocks line up
        block.extend_from_slice(&rem);
        all.push(block);
    }
    let mut out = Vec::with_capacity(raw);
    for i in 0..all[0].len() {
        for (j, b) in all.iter().enumerate() {
            if i != short_len - ecc_len || j >= short_blocks { out.push(b[i]) }
        }
    }
    out
}

fn gf_mul(x: u8, y: u8) -> u8 {
    let mut z: u32 = 0;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x11D);
        z ^= ((y as u32 >> i) & 1) * x as u32;
    }
    z as u8
}

fn rs_divisor(degree: usize) -> Vec<u8> {
    let mut r = vec![0u8; degree];
    r[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            r[j] = gf_mul(r[j], root);
            if j + 1 < degree { r[j] ^= r[j + 1] }
        }
        root = gf_mul(root, 0x02);
    }
    r
}

fn rs_remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8; divisor.len()];
    for &b in data {
        let factor = b ^ r.remove(0);
        r.push(0);
        for (x, &y) in r.iter_mut().zip(divisor) { *x ^= gf_mul(y, factor) }
    }
    r
}

const ECC_PER_BLOCK: [[i8; 41]; 4] = [
    [-1, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28, 30, 30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
    [-1, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28],
    [-1, 13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30, 28, 30, 30, 30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
    [-1, 17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28, 30, 24, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30],
];

const BLOCKS: [[i8; 41]; 4] = [
    [-1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13, 14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25],
    [-1, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49],
    [-1, 1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20, 23, 23, 25, 27, 29, 34, 34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68],
    [-1, 1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25, 25, 34, 30, 32, 35, 37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81],
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacities_match_the_standard() {
        // Data codewords from ISO/IEC 18004 Table 7.
        assert_eq!(data_codewords(1, Ecc::Low), 19);
        assert_eq!(data_codewords(1, Ecc::High), 9);
        assert_eq!(data_codewords(7, Ecc::Medium), 124);
        assert_eq!(data_codewords(10, Ecc::Quartile), 154);
        assert_eq!(data_codewords(40, Ecc::Low), 2956);
        assert_eq!(data_codewords(40, Ecc::High), 1276);
        assert_eq!(alignment_positions(32), [6, 34, 60, 86, 112, 138]);
        assert_eq!(alignment_positions(7), [6, 22, 38]);
    }

    #[test]
    fn hello_world_version_1() {
        // The well-known "HELLO WORLD" at level Q: 11 chars alphanumeric, version 1.
        let q = QrCode::encode_segments(&[Segment::alphanumeric("HELLO WORLD").unwrap()], Ecc::Quartile).unwrap();
        assert_eq!((q.version, q.size), (1, 21));
        // Its data + ECC codewords as published in the Thonky tutorial.
        let data = [32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236];
        assert_eq!(add_ecc_and_interleave(&data, 1, Ecc::Quartile)[13..], [168, 72, 22, 82, 217, 54, 156, 0, 46, 15, 180, 122, 16]);
    }

    #[test]
    fn rejects_what_a_mode_cannot_hold() {
        assert!(Segment::numeric("12a").is_err());
        assert!(Segment::alphanumeric("lower").is_err());
        assert!(QrCode::encode_text(&"9".repeat(8000), Ecc::Low).is_err());
    }
}
