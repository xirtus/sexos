// SPDX-License-Identifier: GPL-3.0-only
//! HTTP Content-Encoding Decoding, RFC 9110 `206` Byte Ranges & RFC 9111 HTTP Cache
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external dependencies).
//!
//! - **Content-Encoding Decoder:** `Identity`, `Gzip` (RFC 1952), `Deflate` (RFC 1951
//!   stored/fixed/dynamic Huffman + RFC 1950 zlib), `Brotli` (RFC 7932 framing & uncompressed
//!   meta-blocks), and `Zstd` (RFC 8878 magic/skippable/header validation, Raw & RLE blocks,
//!   xxHash64 checksum), all protected by a pre-allocation decompression-bomb guard.
//! - **RFC 9110 `Range` & `206 Partial Content`:** `RangeSpec`, `ByteRange`,
//!   `parse_range_header`, `resolve_byte_ranges`, `ContentRange`, `format_content_range`,
//!   `parse_content_range`, `416` detection, and sparse out-of-order `RangeAssembler`.
//! - **RFC 9111 HTTP Cache:** `CacheControl`, `CachedResponse`, `CacheLookup`
//!   (`Fresh`/`StaleWhileRevalidate`/`RevalidateWithEtag`/`Miss`), `HttpCache` with
//!   `no-store` refusal, `(url, Vary)` isolation, `ETag`/`304` revalidation, and LRU cap.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// ============================================================================
// Part 1: HTTP Content-Encoding Decoder & Decompression-Bomb Guard
// ============================================================================

/// Supported HTTP `Content-Encoding` codings (RFC 9110 §8.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentEncoding {
    Identity,
    Gzip,
    Deflate,
    Brotli,
    Zstd,
}

impl ContentEncoding {
    /// Parse a single `Content-Encoding` token (case-insensitive).
    pub fn parse(token: &str) -> Result<Self, DecodeError> {
        let t = token.trim();
        if t.is_empty() || t.eq_ignore_ascii_case("identity") {
            Ok(Self::Identity)
        } else if t.eq_ignore_ascii_case("gzip") || t.eq_ignore_ascii_case("x-gzip") {
            Ok(Self::Gzip)
        } else if t.eq_ignore_ascii_case("deflate") {
            Ok(Self::Deflate)
        } else if t.eq_ignore_ascii_case("br") || t.eq_ignore_ascii_case("brotli") {
            Ok(Self::Brotli)
        } else if t.eq_ignore_ascii_case("zstd") {
            Ok(Self::Zstd)
        } else {
            Err(DecodeError::UnsupportedEncoding)
        }
    }
}

/// Parse a comma-separated `Content-Encoding` header value into ordered codings.
pub fn parse_content_encoding_header(header: &str) -> Result<Vec<ContentEncoding>, DecodeError> {
    let mut out = Vec::new();
    for part in header.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        out.push(ContentEncoding::parse(part)?);
    }
    if out.is_empty() {
        out.push(ContentEncoding::Identity);
    }
    Ok(out)
}

/// Safety limits enforced during decompression to defeat decompression bombs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecoderLimits {
    /// Absolute ceiling on decompressed output size in bytes.
    pub max_output_bytes: usize,
    /// Maximum allowed ratio `output_bytes / max(input_bytes, 1)`.
    pub max_expansion_ratio: usize,
}

impl Default for DecoderLimits {
    fn default() -> Self {
        Self {
            max_output_bytes: 64 * 1024 * 1024,
            max_expansion_ratio: 100,
        }
    }
}

impl DecoderLimits {
    /// Effective byte ceiling for a given compressed input size.
    #[inline]
    pub fn effective_max_output(&self, input_len: usize) -> usize {
        self.max_output_bytes
            .min(input_len.max(1).saturating_mul(self.max_expansion_ratio))
    }

    /// Check whether producing `projected_len` bytes violates the bomb guard.
    #[inline]
    pub fn check_output_len(&self, input_len: usize, projected_len: usize) -> Result<(), DecodeError> {
        if projected_len > self.effective_max_output(input_len) {
            Err(DecodeError::BombDetected)
        } else {
            Ok(())
        }
    }
}

/// Errors returned by HTTP content-encoding decoders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    BombDetected,
    UnsupportedEncoding,
    InvalidMagic,
    InvalidHeader,
    TruncatedInput,
    InvalidBlockType,
    InvalidStoredLength,
    InvalidHuffmanTable,
    InvalidCode,
    InvalidDistance,
    ChecksumMismatch,
    SizeMismatch,
    UnsupportedEncodingFeature,
}

/// Decode a single `Content-Encoding` layer with strict bomb protection.
pub fn decode_content(
    encoding: ContentEncoding,
    input: &[u8],
    limits: &DecoderLimits,
) -> Result<Vec<u8>, DecodeError> {
    match encoding {
        ContentEncoding::Identity => {
            limits.check_output_len(input.len(), input.len())?;
            Ok(input.to_vec())
        }
        ContentEncoding::Gzip => decode_gzip(input, limits),
        ContentEncoding::Deflate => decode_deflate_auto(input, limits),
        ContentEncoding::Brotli => decode_brotli(input, limits),
        ContentEncoding::Zstd => decode_zstd(input, limits),
    }
}

/// Decode a stacked `Content-Encoding` list in reverse application order (RFC 9110 §8.4).
pub fn decode_content_chain(
    encodings: &[ContentEncoding],
    input: &[u8],
    limits: &DecoderLimits,
) -> Result<Vec<u8>, DecodeError> {
    let mut current = input.to_vec();
    for &enc in encodings.iter().rev() {
        current = decode_content(enc, &current, limits)?;
    }
    Ok(current)
}

#[inline]
fn le_u16(b: &[u8], pos: usize) -> Result<u16, DecodeError> {
    if pos + 2 > b.len() {
        return Err(DecodeError::TruncatedInput);
    }
    Ok(u16::from_le_bytes([b[pos], b[pos + 1]]))
}

#[inline]
fn le_u32(b: &[u8], pos: usize) -> Result<u32, DecodeError> {
    if pos + 4 > b.len() {
        return Err(DecodeError::TruncatedInput);
    }
    Ok(u32::from_le_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]))
}

#[inline]
fn be_u32(b: &[u8], pos: usize) -> Result<u32, DecodeError> {
    if pos + 4 > b.len() {
        return Err(DecodeError::TruncatedInput);
    }
    Ok(u32::from_be_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]))
}

#[inline]
fn le_u64(b: &[u8], pos: usize) -> Result<u64, DecodeError> {
    if pos + 8 > b.len() {
        return Err(DecodeError::TruncatedInput);
    }
    Ok(u64::from_le_bytes([
        b[pos], b[pos + 1], b[pos + 2], b[pos + 3], b[pos + 4], b[pos + 5], b[pos + 6], b[pos + 7],
    ]))
}

// --- Checksums: CRC-32 (IEEE 802.3), Adler-32 (RFC 1950), xxHash64 (RFC 8878) ---

/// Compute IEEE 802.3 CRC-32 (`0xEDB88320`, RFC 1952 GZIP).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Compute Adler-32 checksum (RFC 1950 zlib).
pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// Compute xxHash64 with `seed` (RFC 8878 Zstandard content checksum).
pub fn xxhash64(data: &[u8], seed: u64) -> u64 {
    const P1: u64 = 11_400_714_785_074_694_791;
    const P2: u64 = 14_029_467_366_897_019_727;
    const P3: u64 = 1_609_587_929_392_839_161;
    const P4: u64 = 9_650_029_242_287_828_579;
    const P5: u64 = 2_870_177_450_012_600_261;

    let r64 = |i: usize| u64::from_le_bytes([
        data[i], data[i + 1], data[i + 2], data[i + 3],
        data[i + 4], data[i + 5], data[i + 6], data[i + 7],
    ]);
    let r32 = |i: usize| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as u64;
    let round = |acc: u64, inp: u64| acc.wrapping_add(inp.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1);
    let merge = |acc: u64, val: u64| (acc ^ round(0, val)).wrapping_mul(P1).wrapping_add(P4);

    let (len, mut idx) = (data.len(), 0usize);
    let mut h64 = if len >= 32 {
        let mut v1 = seed.wrapping_add(P1).wrapping_add(P2);
        let mut v2 = seed.wrapping_add(P2);
        let mut v3 = seed;
        let mut v4 = seed.wrapping_sub(P1);
        while idx + 32 <= len {
            v1 = round(v1, r64(idx));
            v2 = round(v2, r64(idx + 8));
            v3 = round(v3, r64(idx + 16));
            v4 = round(v4, r64(idx + 24));
            idx += 32;
        }
        let h = v1.rotate_left(1).wrapping_add(v2.rotate_left(7))
            .wrapping_add(v3.rotate_left(12)).wrapping_add(v4.rotate_left(18));
        merge(merge(merge(merge(h, v1), v2), v3), v4)
    } else {
        seed.wrapping_add(P5)
    };
    h64 = h64.wrapping_add(len as u64);
    while idx + 8 <= len {
        h64 = (h64 ^ round(0, r64(idx))).rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        idx += 8;
    }
    while idx + 4 <= len {
        h64 = (h64 ^ r32(idx).wrapping_mul(P1)).rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        idx += 4;
    }
    while idx < len {
        h64 = (h64 ^ (data[idx] as u64).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1);
        idx += 1;
    }
    h64 ^= h64 >> 33;
    h64 = h64.wrapping_mul(P2);
    h64 ^= h64 >> 29;
    h64 = h64.wrapping_mul(P3);
    h64 ^ (h64 >> 32)
}

// --- LSB-first Bitstream Reader & Writer ---

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, byte_pos: 0, bit_buf: 0, bit_count: 0 }
    }

    #[inline]
    fn ensure_bits(&mut self, n: u32) -> Result<(), DecodeError> {
        while self.bit_count < n {
            if self.byte_pos >= self.data.len() {
                return Err(DecodeError::TruncatedInput);
            }
            self.bit_buf |= (self.data[self.byte_pos] as u64) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    #[inline]
    fn read_bits(&mut self, n: u32) -> Result<u32, DecodeError> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n)?;
        let val = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    #[inline]
    fn read_bit(&mut self) -> Result<u32, DecodeError> {
        self.read_bits(1)
    }

    fn align_to_byte(&mut self) -> u32 {
        let discard = self.bit_count % 8;
        if discard > 0 {
            let pad = (self.bit_buf & ((1u64 << discard) - 1)) as u32;
            self.bit_buf >>= discard;
            self.bit_count -= discard;
            pad
        } else {
            0
        }
    }

    fn read_aligned_u16_le(&mut self) -> Result<u16, DecodeError> {
        let b0 = self.read_bits(8)? as u16;
        let b1 = self.read_bits(8)? as u16;
        Ok(b0 | (b1 << 8))
    }

    fn read_aligned_bytes_into(&mut self, mut remaining: usize, out: &mut Vec<u8>) -> Result<(), DecodeError> {
        while remaining > 0 && self.bit_count >= 8 {
            out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_count -= 8;
            remaining -= 1;
        }
        if remaining > 0 {
            let end = self.byte_pos.checked_add(remaining).ok_or(DecodeError::TruncatedInput)?;
            if end > self.data.len() {
                return Err(DecodeError::TruncatedInput);
            }
            out.extend_from_slice(&self.data[self.byte_pos..end]);
            self.byte_pos = end;
        }
        Ok(())
    }

    fn bytes_consumed(&self) -> usize {
        self.byte_pos - (self.bit_count as usize / 8)
    }
}

struct BitWriter {
    out: Vec<u8>,
    buf: u64,
    bits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self { out: Vec::new(), buf: 0, bits: 0 }
    }
    fn write_lsb(&mut self, val: u32, n: u32) {
        self.buf |= (val as u64) << self.bits;
        self.bits += n;
        while self.bits >= 8 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf >>= 8;
            self.bits -= 8;
        }
    }
    #[cfg(test)]
    fn write_msb(&mut self, val: u32, n: u32) {
        for i in (0..n).rev() {
            self.write_lsb((val >> i) & 1, 1);
        }
    }
    fn align_zero(&mut self) {
        if self.bits > 0 {
            self.out.push((self.buf & 0xFF) as u8);
            self.buf = 0;
            self.bits = 0;
        }
    }
    fn finish(mut self) -> Vec<u8> {
        self.align_zero();
        self.out
    }
}

// --- RFC 1951 DEFLATE Decoder (Uncompressed, Fixed Huffman, Dynamic Huffman) ---

const MAX_HUFFMAN_BITS: usize = 15;

struct CanonicalHuffman {
    counts: [u16; MAX_HUFFMAN_BITS + 1],
    symbols: Vec<u16>,
}

impl CanonicalHuffman {
    fn from_code_lengths(lengths: &[u8]) -> Result<Self, DecodeError> {
        let mut counts = [0u16; MAX_HUFFMAN_BITS + 1];
        for &len in lengths {
            if len as usize > MAX_HUFFMAN_BITS {
                return Err(DecodeError::InvalidHuffmanTable);
            }
            if len > 0 {
                counts[len as usize] = counts[len as usize]
                    .checked_add(1)
                    .ok_or(DecodeError::InvalidHuffmanTable)?;
            }
        }

        let (mut left, mut total_symbols) = (1i32, 0usize);
        for &c in counts.iter().skip(1) {
            left = (left << 1) - c as i32;
            if left < 0 {
                return Err(DecodeError::InvalidHuffmanTable);
            }
            total_symbols += c as usize;
        }
        if total_symbols == 0 {
            return Err(DecodeError::InvalidHuffmanTable);
        }

        let mut offsets = [0usize; MAX_HUFFMAN_BITS + 1];
        let mut sum = 0usize;
        for bits in 1..=MAX_HUFFMAN_BITS {
            offsets[bits] = sum;
            sum += counts[bits] as usize;
        }

        let mut symbols = vec![0u16; total_symbols];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                symbols[offsets[len as usize]] = sym as u16;
                offsets[len as usize] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    #[inline]
    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, DecodeError> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0usize);
        for bits in 1..=MAX_HUFFMAN_BITS {
            code |= reader.read_bit()? as i32;
            let count = self.counts[bits] as i32;
            if code - count < first {
                return Ok(self.symbols[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(DecodeError::InvalidCode)
    }
}

fn fixed_litlen_table() -> CanonicalHuffman {
    let mut lengths = [8u8; 288];
    lengths[144..=255].fill(9);
    lengths[256..=279].fill(7);
    CanonicalHuffman::from_code_lengths(&lengths).expect("valid RFC 1951 fixed litlen")
}

fn fixed_dist_table() -> CanonicalHuffman {
    CanonicalHuffman::from_code_lengths(&[5u8; 32]).expect("valid RFC 1951 fixed dist")
}

fn decode_dynamic_tables(
    reader: &mut BitReader<'_>,
) -> Result<(CanonicalHuffman, Option<CanonicalHuffman>), DecodeError> {
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err(DecodeError::InvalidHuffmanTable);
    }

    let mut cl_lengths = [0u8; 19];
    for &idx in CL_ORDER.iter().take(hclen) {
        cl_lengths[idx] = reader.read_bits(3)? as u8;
    }
    let cl_table = CanonicalHuffman::from_code_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_table.decode(reader)?;
        let (val, repeat) = match sym {
            0..=15 => (sym as u8, 1usize),
            16 => (*lengths.last().ok_or(DecodeError::InvalidHuffmanTable)?, reader.read_bits(2)? as usize + 3),
            17 => (0u8, reader.read_bits(3)? as usize + 3),
            18 => (0u8, reader.read_bits(7)? as usize + 11),
            _ => return Err(DecodeError::InvalidCode),
        };
        if lengths.len() + repeat > total {
            return Err(DecodeError::InvalidHuffmanTable);
        }
        lengths.resize(lengths.len() + repeat, val);
    }

    if lengths[256] == 0 {
        return Err(DecodeError::InvalidHuffmanTable);
    }
    let litlen = CanonicalHuffman::from_code_lengths(&lengths[..hlit])?;
    let dist_slice = &lengths[hlit..];
    let dist = if dist_slice.iter().all(|&l| l == 0) {
        None
    } else {
        Some(CanonicalHuffman::from_code_lengths(dist_slice)?)
    };
    Ok((litlen, dist))
}

/// Decode raw RFC 1951 DEFLATE stream, returning `(output, bytes_consumed)`.
pub fn decode_deflate_raw_with_len(
    input: &[u8],
    limits: &DecoderLimits,
    total_compressed_len: usize,
) -> Result<(Vec<u8>, usize), DecodeError> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let max_out = limits.effective_max_output(total_compressed_len);
    let mut reader = BitReader::new(input);
    let mut out = Vec::new();

    loop {
        let bfinal = reader.read_bit()?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_to_byte();
                let len = reader.read_aligned_u16_le()?;
                let nlen = reader.read_aligned_u16_le()?;
                if len != !nlen {
                    return Err(DecodeError::InvalidStoredLength);
                }
                if out.len().checked_add(len as usize).map_or(true, |p| p > max_out) {
                    return Err(DecodeError::BombDetected);
                }
                reader.read_aligned_bytes_into(len as usize, &mut out)?;
            }
            1 | 2 => {
                let (litlen, dist_table) = if btype == 1 {
                    (fixed_litlen_table(), Some(fixed_dist_table()))
                } else {
                    decode_dynamic_tables(&mut reader)?
                };
                loop {
                    let sym = litlen.decode(&mut reader)?;
                    if sym < 256 {
                        if out.len() + 1 > max_out {
                            return Err(DecodeError::BombDetected);
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else if sym <= 285 {
                        let li = (sym - 257) as usize;
                        let length = LEN_BASE[li] as usize + reader.read_bits(LEN_EXTRA[li] as u32)? as usize;
                        let d_sym = dist_table.as_ref().ok_or(DecodeError::InvalidDistance)?.decode(&mut reader)? as usize;
                        if d_sym >= 30 {
                            return Err(DecodeError::InvalidDistance);
                        }
                        let distance = DIST_BASE[d_sym] as usize + reader.read_bits(DIST_EXTRA[d_sym] as u32)? as usize;
                        if distance == 0 || distance > out.len() {
                            return Err(DecodeError::InvalidDistance);
                        }
                        // Bomb guard BEFORE writing match bytes.
                        if out.len().checked_add(length).map_or(true, |p| p > max_out) {
                            return Err(DecodeError::BombDetected);
                        }
                        for _ in 0..length {
                            let b = out[out.len() - distance];
                            out.push(b);
                        }
                    } else {
                        return Err(DecodeError::InvalidCode);
                    }
                }
            }
            _ => return Err(DecodeError::InvalidBlockType),
        }
        if bfinal == 1 {
            break;
        }
    }

    reader.align_to_byte();
    Ok((out, reader.bytes_consumed()))
}

/// Decode raw RFC 1951 DEFLATE stream.
pub fn decode_deflate_raw(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    Ok(decode_deflate_raw_with_len(input, limits, input.len())?.0)
}

/// Decode RFC 1950 zlib-wrapped DEFLATE stream with Adler-32 verification.
pub fn decode_zlib(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    if input.len() < 6 {
        return Err(DecodeError::TruncatedInput);
    }
    let (cmf, flg) = (input[0], input[1]);
    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 || ((cmf as u16) * 256 + (flg as u16)) % 31 != 0 {
        return Err(DecodeError::InvalidHeader);
    }
    let payload_start = if (flg & 0x20) != 0 { 6 } else { 2 };
    if input.len() < payload_start + 4 {
        return Err(DecodeError::TruncatedInput);
    }
    let (out, consumed) = decode_deflate_raw_with_len(&input[payload_start..], limits, input.len())?;
    let expected_adler = be_u32(input, payload_start + consumed)?;
    if adler32(&out) != expected_adler {
        return Err(DecodeError::ChecksumMismatch);
    }
    Ok(out)
}

/// Decode HTTP `deflate`: RFC 1950 zlib wrapper if valid header detected, else raw RFC 1951.
pub fn decode_deflate_auto(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    if input.len() >= 6 {
        let (cmf, flg) = (input[0], input[1]);
        if (cmf & 0x0F) == 8 && (cmf >> 4) <= 7 && ((cmf as u16) * 256 + (flg as u16)) % 31 == 0 {
            return decode_zlib(input, limits);
        }
    }
    decode_deflate_raw(input, limits)
}

// --- RFC 1952 GZIP Decoder ---

/// Decode an RFC 1952 GZIP stream with magic, flags, FHCRC, CRC-32, and ISIZE checks.
pub fn decode_gzip(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    if input.len() < 18 {
        return Err(DecodeError::TruncatedInput);
    }
    if input[0] != 0x1F || input[1] != 0x8B {
        return Err(DecodeError::InvalidMagic);
    }
    let flg = input[3];
    if input[2] != 0x08 || (flg & 0xE0) != 0 {
        return Err(DecodeError::InvalidHeader);
    }

    let mut pos = 10usize;
    if (flg & 0x04) != 0 {
        let xlen = le_u16(input, pos)? as usize;
        pos = pos.checked_add(2 + xlen).filter(|&p| p <= input.len()).ok_or(DecodeError::TruncatedInput)?;
    }
    for flag_mask in [0x08u8, 0x10u8] {
        if (flg & flag_mask) != 0 {
            while pos < input.len() && input[pos] != 0 {
                pos += 1;
            }
            if pos >= input.len() {
                return Err(DecodeError::TruncatedInput);
            }
            pos += 1;
        }
    }
    if (flg & 0x02) != 0 {
        let expected_hcrc = le_u16(input, pos)?;
        if expected_hcrc != (crc32_ieee(&input[..pos]) & 0xFFFF) as u16 {
            return Err(DecodeError::ChecksumMismatch);
        }
        pos += 2;
    }
    if pos + 8 > input.len() {
        return Err(DecodeError::TruncatedInput);
    }

    let (out, consumed) = decode_deflate_raw_with_len(&input[pos..], limits, input.len())?;
    let trailer = pos + consumed;
    let expected_crc = le_u32(input, trailer)?;
    let expected_isize = le_u32(input, trailer + 4)?;
    if crc32_ieee(&out) != expected_crc {
        return Err(DecodeError::ChecksumMismatch);
    }
    if (out.len() as u32) != expected_isize {
        return Err(DecodeError::SizeMismatch);
    }
    Ok(out)
}

// --- RFC 7932 Brotli Framing Validation & Uncompressed Meta-Block Decoder ---

/// Decode an RFC 7932 Brotli stream (validates `WBITS` header and meta-block framing,
/// decodes uncompressed and metadata blocks with strict bomb guards).
pub fn decode_brotli(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    if input.is_empty() {
        return Err(DecodeError::TruncatedInput);
    }
    let max_out = limits.effective_max_output(input.len());
    let mut reader = BitReader::new(input);

    // Parse WBITS (RFC 7932 §9.1).
    if reader.read_bit()? == 1 && reader.read_bits(3)? == 0 && reader.read_bits(3)? == 1 {
        return Err(DecodeError::InvalidHeader);
    }

    let mut out = Vec::new();
    loop {
        let is_last = reader.read_bit()?;
        if is_last == 1 && reader.read_bit()? == 1 {
            break;
        }
        let mnibbles_code = reader.read_bits(2)?;
        if mnibbles_code == 3 {
            if reader.read_bit()? != 0 {
                return Err(DecodeError::InvalidHeader);
            }
            let mskipbytes = reader.read_bits(2)?;
            let mskiplen = if mskipbytes > 0 {
                reader.read_bits(mskipbytes * 8)? as usize + 1
            } else {
                0
            };
            if reader.align_to_byte() != 0 {
                return Err(DecodeError::InvalidHeader);
            }
            if mskiplen > input.len() {
                return Err(DecodeError::TruncatedInput);
            }
            let mut skipped = Vec::new();
            reader.read_aligned_bytes_into(mskiplen, &mut skipped)?;
            if is_last == 1 {
                break;
            }
            continue;
        }

        let mnibbles = mnibbles_code + 4;
        let mlen_minus_1 = reader.read_bits(mnibbles * 4)?;
        if mnibbles > 4 && (mlen_minus_1 >> ((mnibbles - 1) * 4)) == 0 {
            return Err(DecodeError::InvalidHeader);
        }
        let mlen = mlen_minus_1 as usize + 1;
        let is_uncompressed = if is_last == 0 { reader.read_bit()? } else { 0 };
        if is_uncompressed == 1 {
            if reader.align_to_byte() != 0 {
                return Err(DecodeError::InvalidHeader);
            }
            if out.len().checked_add(mlen).map_or(true, |p| p > max_out) {
                return Err(DecodeError::BombDetected);
            }
            reader.read_aligned_bytes_into(mlen, &mut out)?;
        } else {
            return Err(DecodeError::UnsupportedEncodingFeature);
        }
        if is_last == 1 {
            break;
        }
    }

    if reader.align_to_byte() != 0 {
        return Err(DecodeError::InvalidHeader);
    }
    Ok(out)
}

// --- RFC 8878 Zstandard Framing Validation & Raw/RLE Block Decoder ---

/// RFC 8878 Zstandard frame magic number (`0xFD2FB528`, little-endian).
pub const ZSTD_MAGIC: u32 = 0xFD2F_B528;

/// Decode an RFC 8878 Zstandard stream (magic, skippable frames, header validation,
/// Raw & RLE blocks, xxHash64 content checksum, and pre-allocation bomb guards).
pub fn decode_zstd(input: &[u8], limits: &DecoderLimits) -> Result<Vec<u8>, DecodeError> {
    if input.len() < 4 {
        return Err(DecodeError::TruncatedInput);
    }
    let max_out = limits.effective_max_output(input.len());
    let (mut pos, mut out, mut decoded_any) = (0usize, Vec::new(), false);

    while pos < input.len() {
        let magic = le_u32(input, pos)?;
        pos += 4;
        if (0x184D_2A50..=0x184D_2A5F).contains(&magic) {
            let skip = le_u32(input, pos)? as usize;
            pos = pos.checked_add(4 + skip).filter(|&p| p <= input.len()).ok_or(DecodeError::TruncatedInput)?;
            continue;
        }
        if magic != ZSTD_MAGIC {
            return Err(DecodeError::InvalidMagic);
        }
        decoded_any = true;
        if pos >= input.len() {
            return Err(DecodeError::TruncatedInput);
        }
        let fhd = input[pos];
        pos += 1;

        let fcs_flag = (fhd >> 6) & 0x03;
        let single_seg = ((fhd >> 5) & 0x01) != 0;
        let checksum_flag = ((fhd >> 2) & 0x01) != 0;
        if ((fhd >> 3) & 0x01) != 0 {
            return Err(DecodeError::InvalidHeader);
        }
        if !single_seg {
            if pos >= input.len() {
                return Err(DecodeError::TruncatedInput);
            }
            pos += 1;
        }
        let dict_bytes = [0usize, 1, 2, 4][(fhd & 0x03) as usize];
        if pos + dict_bytes > input.len() {
            return Err(DecodeError::TruncatedInput);
        }
        pos += dict_bytes;

        let fcs: Option<u64> = match (fcs_flag, single_seg) {
            (0, false) => None,
            (0, true) => {
                if pos >= input.len() {
                    return Err(DecodeError::TruncatedInput);
                }
                let v = input[pos] as u64;
                pos += 1;
                Some(v)
            }
            (1, _) => {
                let v = le_u16(input, pos)? as u64 + 256;
                pos += 2;
                Some(v)
            }
            (2, _) => {
                let v = le_u32(input, pos)? as u64;
                pos += 4;
                Some(v)
            }
            _ => {
                let v = le_u64(input, pos)?;
                pos += 8;
                Some(v)
            }
        };

        // Bomb guard BEFORE decoding blocks if Frame_Content_Size is declared.
        if let Some(declared) = fcs {
            let n = usize::try_from(declared).map_err(|_| DecodeError::BombDetected)?;
            if out.len().checked_add(n).map_or(true, |p| p > max_out) {
                return Err(DecodeError::BombDetected);
            }
        }

        let frame_start = out.len();
        loop {
            if pos + 3 > input.len() {
                return Err(DecodeError::TruncatedInput);
            }
            let bh = (input[pos] as u32) | ((input[pos + 1] as u32) << 8) | ((input[pos + 2] as u32) << 16);
            pos += 3;
            let (last_block, block_type, block_size) = ((bh & 1) != 0, (bh >> 1) & 3, (bh >> 3) as usize);
            match block_type {
                0 => {
                    if pos.checked_add(block_size).map_or(true, |e| e > input.len()) {
                        return Err(DecodeError::TruncatedInput);
                    }
                    if out.len().checked_add(block_size).map_or(true, |p| p > max_out) {
                        return Err(DecodeError::BombDetected);
                    }
                    out.extend_from_slice(&input[pos..pos + block_size]);
                    pos += block_size;
                }
                1 => {
                    if pos >= input.len() {
                        return Err(DecodeError::TruncatedInput);
                    }
                    let byte = input[pos];
                    pos += 1;
                    let projected = out.len().checked_add(block_size).ok_or(DecodeError::BombDetected)?;
                    if projected > max_out {
                        return Err(DecodeError::BombDetected);
                    }
                    out.resize(projected, byte);
                }
                2 => return Err(DecodeError::UnsupportedEncodingFeature),
                _ => return Err(DecodeError::InvalidBlockType),
            }
            if last_block {
                break;
            }
        }

        let frame_slice = &out[frame_start..];
        if let Some(expected_fcs) = fcs {
            if frame_slice.len() as u64 != expected_fcs {
                return Err(DecodeError::SizeMismatch);
            }
        }
        if checksum_flag {
            let expected_hash = le_u32(input, pos)?;
            pos += 4;
            if (xxhash64(frame_slice, 0) & 0xFFFF_FFFF) as u32 != expected_hash {
                return Err(DecodeError::ChecksumMismatch);
            }
        }
    }

    if !decoded_any {
        return Err(DecodeError::InvalidMagic);
    }
    Ok(out)
}

// --- Lightweight Encoders (for round-trip & framing utilities) ---

/// Encode data into RFC 1951 stored (uncompressed) DEFLATE blocks.
pub fn encode_deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
        return out;
    }
    let mut offset = 0;
    while offset < data.len() {
        let len = (data.len() - offset).min(65535);
        out.push(if offset + len == data.len() { 0x01 } else { 0x00 });
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&(!(len as u16)).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
    }
    out
}

/// Wrap raw data into an RFC 1952 GZIP stream (using stored DEFLATE blocks).
pub fn encode_gzip_stored(data: &[u8]) -> Vec<u8> {
    wrap_gzip_from_deflate(&encode_deflate_stored(data), data)
}

/// Wrap an already-encoded raw DEFLATE stream in an RFC 1952 GZIP container.
pub fn wrap_gzip_from_deflate(deflate_payload: &[u8], original: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(18 + deflate_payload.len());
    out.extend_from_slice(&[0x1F, 0x8B, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xFF]);
    out.extend_from_slice(deflate_payload);
    out.extend_from_slice(&crc32_ieee(original).to_le_bytes());
    out.extend_from_slice(&(original.len() as u32).to_le_bytes());
    out
}

/// Wrap an already-encoded raw DEFLATE stream in an RFC 1950 zlib container.
pub fn wrap_zlib_from_deflate(deflate_payload: &[u8], original: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + deflate_payload.len());
    out.extend_from_slice(&[0x78, 0x9C]);
    out.extend_from_slice(deflate_payload);
    out.extend_from_slice(&adler32(original).to_be_bytes());
    out
}

/// Encode raw bytes as a valid RFC 7932 Brotli stream using uncompressed meta-blocks.
pub fn encode_brotli_uncompressed(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_lsb(0, 1); // WBITS = 16
    let mut pos = 0usize;
    while pos < data.len() {
        let len = (data.len() - pos).min(65536);
        w.write_lsb(0, 1); // ISLAST = 0
        w.write_lsb(0, 2); // MNIBBLES = 4
        w.write_lsb((len - 1) as u32, 16);
        w.write_lsb(1, 1); // ISUNCOMPRESSED = 1
        w.align_zero();
        w.out.extend_from_slice(&data[pos..pos + len]);
        pos += len;
    }
    w.write_lsb(1, 1); // ISLAST = 1
    w.write_lsb(1, 1); // ISLASTEMPTY = 1
    w.finish()
}

/// Encode raw bytes as a valid RFC 8878 Zstandard frame using Raw blocks + optional xxHash64.
pub fn encode_zstd_raw(data: &[u8], with_checksum: bool) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&ZSTD_MAGIC.to_le_bytes());
    out.push((2 << 6) | (1 << 5) | if with_checksum { 1 << 2 } else { 0 });
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00]);
    } else {
        let mut pos = 0usize;
        while pos < data.len() {
            let len = (data.len() - pos).min(128 * 1024);
            let bh: u32 = ((len as u32) << 3) | if pos + len == data.len() { 1 } else { 0 };
            out.extend_from_slice(&[bh as u8, (bh >> 8) as u8, (bh >> 16) as u8]);
            out.extend_from_slice(&data[pos..pos + len]);
            pos += len;
        }
    }
    if with_checksum {
        out.extend_from_slice(&((xxhash64(data, 0) & 0xFFFF_FFFF) as u32).to_le_bytes());
    }
    out
}

// ============================================================================
// Part 2: RFC 9110 `Range` & `206 Partial Content` Engine
// ============================================================================

/// Unresolved byte range specifier parsed from an HTTP `Range` header (RFC 9110 §14.1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeSpec {
    FromTo { start: u64, end: u64 },
    From { start: u64 },
    Suffix { length: u64 },
}

/// Resolved inclusive byte range `[start, end]` (`start <= end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Result<Self, RangeError> {
        if start > end {
            return Err(RangeError::InvalidSyntax);
        }
        Ok(Self { start, end })
    }

    #[inline]
    pub fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Resolve a [`RangeSpec`] against a known resource `total_len`.
    pub fn resolve(spec: RangeSpec, total_len: u64) -> Result<Self, RangeError> {
        if total_len == 0 {
            return Err(RangeError::Unsatisfiable);
        }
        let last = total_len - 1;
        match spec {
            RangeSpec::FromTo { start, end } => {
                if start > end {
                    Err(RangeError::InvalidSyntax)
                } else if start >= total_len {
                    Err(RangeError::Unsatisfiable)
                } else {
                    Ok(Self { start, end: end.min(last) })
                }
            }
            RangeSpec::From { start } => {
                if start >= total_len {
                    Err(RangeError::Unsatisfiable)
                } else {
                    Ok(Self { start, end: last })
                }
            }
            RangeSpec::Suffix { length } => {
                if length == 0 {
                    Err(RangeError::Unsatisfiable)
                } else {
                    Ok(Self { start: total_len.saturating_sub(length), end: last })
                }
            }
        }
    }
}

/// Errors returned by HTTP `Range` / `Content-Range` parsing and chunk reassembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeError {
    InvalidUnit,
    InvalidSyntax,
    Unsatisfiable,
    LengthMismatch,
    TotalLengthMismatch,
    MemoryLimitExceeded,
}

/// Parse an HTTP `Range` request header (e.g. `"bytes=0-499, 500-, -100"`).
pub fn parse_range_header(header: &str) -> Result<Vec<RangeSpec>, RangeError> {
    let (unit, set) = header.trim().split_once('=').ok_or(RangeError::InvalidSyntax)?;
    if !unit.trim().eq_ignore_ascii_case("bytes") {
        return Err(RangeError::InvalidUnit);
    }
    let mut specs = Vec::new();
    for raw in set.split(',') {
        let part = raw.trim();
        let (l, r) = part.split_once('-').ok_or(RangeError::InvalidSyntax)?;
        let (l, r) = (l.trim(), r.trim());
        match (l.is_empty(), r.is_empty()) {
            (true, true) => return Err(RangeError::InvalidSyntax),
            (true, false) => specs.push(RangeSpec::Suffix {
                length: r.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?,
            }),
            (false, true) => specs.push(RangeSpec::From {
                start: l.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?,
            }),
            (false, false) => {
                let start = l.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?;
                let end = r.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?;
                if start > end {
                    return Err(RangeError::InvalidSyntax);
                }
                specs.push(RangeSpec::FromTo { start, end });
            }
        }
    }
    if specs.is_empty() { Err(RangeError::InvalidSyntax) } else { Ok(specs) }
}

/// Resolve parsed [`RangeSpec`]s against `total_len` (`416` if none satisfiable).
pub fn resolve_byte_ranges(specs: &[RangeSpec], total_len: u64) -> Result<Vec<ByteRange>, RangeError> {
    let mut resolved = Vec::new();
    for &spec in specs {
        match ByteRange::resolve(spec, total_len) {
            Ok(r) => resolved.push(r),
            Err(RangeError::Unsatisfiable) => {}
            Err(e) => return Err(e),
        }
    }
    if resolved.is_empty() { Err(RangeError::Unsatisfiable) } else { Ok(resolved) }
}

/// Parsed HTTP `Content-Range` header value (RFC 9110 §14.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentRange {
    Satisfied { range: ByteRange, complete_length: Option<u64> },
    Unsatisfied { complete_length: u64 },
}

/// Format a [`ContentRange`] as an RFC 9110 `Content-Range` header value.
pub fn format_content_range(cr: &ContentRange) -> String {
    match cr {
        ContentRange::Satisfied { range, complete_length: Some(total) } => {
            format!("bytes {}-{}/{}", range.start, range.end, total)
        }
        ContentRange::Satisfied { range, complete_length: None } => {
            format!("bytes {}-{}/*", range.start, range.end)
        }
        ContentRange::Unsatisfied { complete_length } => format!("bytes */{}", complete_length),
    }
}

/// Parse an RFC 9110 `Content-Range` header value.
pub fn parse_content_range(header: &str) -> Result<ContentRange, RangeError> {
    let (unit, rest) = header.trim().split_once(' ').ok_or(RangeError::InvalidSyntax)?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Err(RangeError::InvalidUnit);
    }
    let (range_part, total_part) = rest.trim().split_once('/').ok_or(RangeError::InvalidSyntax)?;
    let (range_part, total_part) = (range_part.trim(), total_part.trim());
    if range_part == "*" {
        let complete_length = total_part.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?;
        return Ok(ContentRange::Unsatisfied { complete_length });
    }
    let (s, e) = range_part.split_once('-').ok_or(RangeError::InvalidSyntax)?;
    let range = ByteRange::new(
        s.trim().parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?,
        e.trim().parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?,
    )?;
    let complete_length = if total_part == "*" {
        None
    } else {
        let total = total_part.parse::<u64>().map_err(|_| RangeError::InvalidSyntax)?;
        if range.end >= total {
            return Err(RangeError::InvalidSyntax);
        }
        Some(total)
    };
    Ok(ContentRange::Satisfied { range, complete_length })
}

/// Sparse `206 Partial Content` chunk reassembler for streaming media and resumable downloads.
#[derive(Clone, Debug)]
pub struct RangeAssembler {
    total_length: Option<u64>,
    max_total_bytes: usize,
    stored_bytes: usize,
    chunks: BTreeMap<u64, Vec<u8>>,
}

impl RangeAssembler {
    pub fn new(total_length: Option<u64>, max_total_bytes: usize) -> Self {
        Self { total_length, max_total_bytes, stored_bytes: 0, chunks: BTreeMap::new() }
    }

    pub fn total_length(&self) -> Option<u64> {
        self.total_length
    }

    pub fn received_bytes(&self) -> u64 {
        self.stored_bytes as u64
    }

    /// Insert a `206 Partial Content` chunk validated against its `Content-Range` header.
    pub fn insert_chunk(&mut self, cr: &ContentRange, data: &[u8]) -> Result<(), RangeError> {
        match *cr {
            ContentRange::Unsatisfied { .. } => Err(RangeError::Unsatisfiable),
            ContentRange::Satisfied { range, complete_length } => {
                if data.len() as u64 != range.len() {
                    return Err(RangeError::LengthMismatch);
                }
                if let Some(total) = complete_length {
                    if let Some(existing) = self.total_length {
                        if existing != total {
                            return Err(RangeError::TotalLengthMismatch);
                        }
                    } else {
                        self.total_length = Some(total);
                    }
                }
                self.insert_range(range.start, data)
            }
        }
    }

    /// Insert bytes at `start`, merging any overlapping or adjacent intervals.
    pub fn insert_range(&mut self, start: u64, data: &[u8]) -> Result<(), RangeError> {
        if data.is_empty() {
            return Ok(());
        }
        let new_end = start.checked_add(data.len() as u64).ok_or(RangeError::InvalidSyntax)?;
        if let Some(total) = self.total_length {
            if new_end > total {
                return Err(RangeError::InvalidSyntax);
            }
        }

        let (mut merge_start, mut merge_end) = (start, new_end);
        let (mut keys, mut existing_bytes) = (Vec::new(), 0usize);
        for (&k, v) in &self.chunks {
            let v_end = k + v.len() as u64;
            if v_end < start {
                continue;
            }
            if k > new_end {
                break;
            }
            keys.push(k);
            existing_bytes += v.len();
            merge_start = merge_start.min(k);
            merge_end = merge_end.max(v_end);
        }

        let merged_len = usize::try_from(merge_end - merge_start).map_err(|_| RangeError::MemoryLimitExceeded)?;
        let projected = self.stored_bytes - existing_bytes + merged_len;
        if projected > self.max_total_bytes {
            return Err(RangeError::MemoryLimitExceeded);
        }

        let mut merged = vec![0u8; merged_len];
        for k in &keys {
            if let Some(old) = self.chunks.remove(k) {
                let off = (*k - merge_start) as usize;
                merged[off..off + old.len()].copy_from_slice(&old);
            }
        }
        let new_off = (start - merge_start) as usize;
        merged[new_off..new_off + data.len()].copy_from_slice(data);
        self.chunks.insert(merge_start, merged);
        self.stored_bytes = projected;
        Ok(())
    }

    pub fn is_complete(&self) -> bool {
        match self.total_length {
            None => false,
            Some(0) => true,
            Some(total) => self.chunks.get(&0).map_or(false, |b| b.len() as u64 == total),
        }
    }

    pub fn missing_ranges(&self) -> Vec<ByteRange> {
        let Some(total) = self.total_length.filter(|&t| t > 0) else {
            return Vec::new();
        };
        let (mut missing, mut cursor) = (Vec::new(), 0u64);
        for (&start, buf) in &self.chunks {
            if start > cursor {
                missing.push(ByteRange { start: cursor, end: start - 1 });
            }
            cursor = cursor.max(start + buf.len() as u64);
        }
        if cursor < total {
            missing.push(ByteRange { start: cursor, end: total - 1 });
        }
        missing
    }

    pub fn assemble(&self) -> Option<Vec<u8>> {
        if !self.is_complete() {
            return None;
        }
        match self.total_length {
            Some(0) => Some(Vec::new()),
            Some(_) => self.chunks.get(&0).cloned(),
            None => None,
        }
    }

    pub fn read_at(&self, offset: u64, len: usize) -> Option<&[u8]> {
        if len == 0 {
            return Some(&[]);
        }
        let (&start, buf) = self.chunks.range(..=offset).next_back()?;
        let rel = usize::try_from(offset - start).ok()?;
        let end = rel.checked_add(len)?;
        if end <= buf.len() { Some(&buf[rel..end]) } else { None }
    }
}

// ============================================================================
// Part 3: RFC 9111 HTTP Cache
// ============================================================================

/// Parsed HTTP `Cache-Control` directives (RFC 9111 §5.2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheControl {
    pub max_age: Option<u64>,
    pub s_maxage: Option<u64>,
    pub no_store: bool,
    pub no_cache: bool,
    pub must_revalidate: bool,
    pub immutable: bool,
    pub stale_while_revalidate: Option<u64>,
    pub public: bool,
    pub private: bool,
}

impl CacheControl {
    /// Parse a `Cache-Control` header value (case-insensitive, supports quoted values).
    pub fn parse(header: &str) -> Self {
        let mut cc = Self::default();
        for token in split_cache_control(header) {
            let token = token.trim();
            if token.is_empty() {
                continue;
            }
            let (name, val) = match token.split_once('=') {
                Some((n, v)) => (n.trim(), Some(unquote(v.trim()))),
                None => (token, None),
            };
            if name.eq_ignore_ascii_case("max-age") {
                cc.max_age = val.and_then(|s| s.parse().ok()).or(cc.max_age);
            } else if name.eq_ignore_ascii_case("s-maxage") {
                cc.s_maxage = val.and_then(|s| s.parse().ok()).or(cc.s_maxage);
            } else if name.eq_ignore_ascii_case("no-store") {
                cc.no_store = true;
            } else if name.eq_ignore_ascii_case("no-cache") {
                cc.no_cache = true;
            } else if name.eq_ignore_ascii_case("must-revalidate") {
                cc.must_revalidate = true;
            } else if name.eq_ignore_ascii_case("immutable") {
                cc.immutable = true;
            } else if name.eq_ignore_ascii_case("stale-while-revalidate") {
                cc.stale_while_revalidate = val.and_then(|s| s.parse().ok()).or(cc.stale_while_revalidate);
            } else if name.eq_ignore_ascii_case("public") {
                cc.public = true;
            } else if name.eq_ignore_ascii_case("private") {
                cc.private = true;
            }
        }
        cc
    }
}

fn split_cache_control(s: &str) -> Vec<&str> {
    let (mut parts, mut in_quotes, mut escaped, mut start) = (Vec::new(), false, false, 0usize);
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && in_quotes {
            escaped = true;
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch == ',' && !in_quotes {
            parts.push(&s[start..i]);
            start = i + 1;
        }
    }
    parts.push(&s[start..]);
    parts
}

fn unquote(v: &str) -> &str {
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') { &v[1..v.len() - 1] } else { v }
}

/// Stored HTTP response representation inside [`HttpCache`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CachedResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub cache_control: CacheControl,
    pub vary_headers: Vec<String>,
    pub stored_at_secs: u64,
    pub age_secs: u64,
}

impl CachedResponse {
    /// Build a [`CachedResponse`] by extracting `Cache-Control`, `ETag`, `Last-Modified`, `Vary`, and `Age`.
    pub fn from_response(
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        stored_at_secs: u64,
    ) -> Self {
        let (mut cc_buf, mut etag, mut last_modified, mut vary_headers, mut age_secs) =
            (String::new(), None, None, Vec::new(), 0u64);
        for (k, v) in &headers {
            if k.eq_ignore_ascii_case("cache-control") {
                if !cc_buf.is_empty() {
                    cc_buf.push(',');
                }
                cc_buf.push_str(v);
            } else if k.eq_ignore_ascii_case("etag") {
                etag = Some(v.trim().to_string());
            } else if k.eq_ignore_ascii_case("last-modified") {
                last_modified = Some(v.trim().to_string());
            } else if k.eq_ignore_ascii_case("age") {
                if let Ok(a) = v.trim().parse::<u64>() {
                    age_secs = a;
                }
            } else if k.eq_ignore_ascii_case("vary") {
                for f in v.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()) {
                    if !vary_headers.contains(&f) {
                        vary_headers.push(f);
                    }
                }
            }
        }
        vary_headers.sort();
        Self {
            status,
            headers,
            body,
            etag,
            last_modified,
            cache_control: CacheControl::parse(&cc_buf),
            vary_headers,
            stored_at_secs,
            age_secs,
        }
    }

    pub fn byte_size(&self) -> usize {
        self.body.len()
            + self.headers.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>()
            + self.vary_headers.iter().map(String::len).sum::<usize>()
            + self.etag.as_ref().map_or(0, String::len)
            + self.last_modified.as_ref().map_or(0, String::len)
    }
}

/// Result of querying [`HttpCache::lookup`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheLookup {
    Fresh { response: CachedResponse, current_age_secs: u64 },
    StaleWhileRevalidate { response: CachedResponse, etag: Option<String>, last_modified: Option<String> },
    RevalidateWithEtag { etag: String, last_modified: Option<String>, stale: CachedResponse },
    Miss,
}

impl CacheLookup {
    /// Build conditional request headers (`If-None-Match`, `If-Modified-Since`) for revalidation.
    pub fn conditional_request_headers(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        match self {
            Self::RevalidateWithEtag { etag, last_modified, .. } => {
                out.push(("If-None-Match".into(), etag.clone()));
                if let Some(lm) = last_modified {
                    out.push(("If-Modified-Since".into(), lm.clone()));
                }
            }
            Self::StaleWhileRevalidate { etag, last_modified, .. } => {
                if let Some(e) = etag {
                    out.push(("If-None-Match".into(), e.clone()));
                }
                if let Some(lm) = last_modified {
                    out.push(("If-Modified-Since".into(), lm.clone()));
                }
            }
            Self::Fresh { .. } | Self::Miss => {}
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct CacheKey {
    url: String,
    vary_pairs: Vec<(String, String)>,
}

impl CacheKey {
    fn byte_size(&self) -> usize {
        self.url.len() + self.vary_pairs.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>()
    }
}

#[derive(Clone, Debug)]
struct CacheEntry {
    response: CachedResponse,
    last_used_tick: u64,
    /// Tick at which this entry was stored (breaks ties between equal `stored_at_secs`).
    stored_tick: u64,
    byte_size: usize,
}

/// RFC 9111 HTTP Cache with `Vary` isolation, `ETag` `304` revalidation, and byte-capped LRU.
#[derive(Clone, Debug)]
pub struct HttpCache {
    max_bytes: usize,
    current_bytes: usize,
    is_shared: bool,
    tick: u64,
    evictions: u64,
    entries: BTreeMap<CacheKey, CacheEntry>,
}

impl HttpCache {
    pub fn new(max_bytes: usize) -> Self {
        Self { max_bytes, current_bytes: 0, is_shared: false, tick: 0, evictions: 0, entries: BTreeMap::new() }
    }

    pub fn new_shared(max_bytes: usize) -> Self {
        Self { is_shared: true, ..Self::new(max_bytes) }
    }

    pub fn current_bytes(&self) -> usize { self.current_bytes }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn evictions(&self) -> u64 { self.evictions }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn extract_vary_pairs(vary_headers: &[String], req_headers: &[(String, String)]) -> Vec<(String, String)> {
        vary_headers
            .iter()
            .map(|name| {
                let vals: Vec<&str> = req_headers
                    .iter()
                    .filter(|(rk, _)| rk.eq_ignore_ascii_case(name))
                    .map(|(_, rv)| rv.trim())
                    .collect();
                (name.clone(), vals.join(", "))
            })
            .collect()
    }

    fn evict_lru_until(&mut self, needed_free: usize) {
        while self.current_bytes + needed_free > self.max_bytes {
            let Some(k) = self.entries.iter().min_by_key(|(_, e)| e.last_used_tick).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some(removed) = self.entries.remove(&k) {
                self.current_bytes = self.current_bytes.saturating_sub(removed.byte_size);
                self.evictions += 1;
            }
        }
    }

    fn has_authorization(req_headers: &[(String, String)]) -> bool {
        req_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
    }

    /// RFC 9111 section 3.5: a shared cache may keep a response to an authenticated request only
    /// when `public`, `s-maxage` or `must-revalidate` explicitly allows it.
    fn shared_auth_ok(cc: &CacheControl) -> bool {
        cc.public || cc.s_maxage.is_some() || cc.must_revalidate
    }

    /// Store a response. Refuses `no-store`, `private` (in shared caches), authenticated responses
    /// a shared cache may not keep, `Vary: *`, or oversized items.
    pub fn store(
        &mut self,
        url: &str,
        req_headers: &[(String, String)],
        mut response: CachedResponse,
        now_secs: u64,
    ) -> bool {
        if response.cache_control.no_store
            || (self.is_shared && response.cache_control.private)
            || (self.is_shared && Self::has_authorization(req_headers) && !Self::shared_auth_ok(&response.cache_control))
            || response.vary_headers.iter().any(|v| v == "*")
        {
            return false;
        }
        response.stored_at_secs = now_secs;
        let key = CacheKey {
            url: url.to_string(),
            vary_pairs: Self::extract_vary_pairs(&response.vary_headers, req_headers),
        };
        let entry_bytes = response.byte_size() + key.byte_size();
        if entry_bytes > self.max_bytes {
            return false;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(old.byte_size);
        }
        self.evict_lru_until(entry_bytes);
        let tick = self.next_tick();
        self.entries.insert(key, CacheEntry { response, last_used_tick: tick, stored_tick: tick, byte_size: entry_bytes });
        self.current_bytes += entry_bytes;
        true
    }

    /// The newest stored entry for `url` whose `Vary` headers match `req_headers`
    /// (RFC 9111 §4.1: when several match, use the most recent one). Used by both
    /// lookup and revalidation.
    fn find_matching_key(&self, url: &str, req_headers: &[(String, String)]) -> Option<CacheKey> {
        self.entries
            .iter()
            .filter(|(key, entry)| {
                key.url == url
                    && !entry.response.vary_headers.iter().any(|v| v == "*")
                    && key.vary_pairs == Self::extract_vary_pairs(&entry.response.vary_headers, req_headers)
            })
            .max_by_key(|(_, entry)| (entry.response.stored_at_secs, entry.stored_tick))
            .map(|(key, _)| key.clone())
    }

    /// Look up a cached response for `(url, req_headers)` at `now_secs`.
    pub fn lookup(&mut self, url: &str, req_headers: &[(String, String)], now_secs: u64) -> CacheLookup {
        let Some(key) = self.find_matching_key(url, req_headers) else {
            return CacheLookup::Miss;
        };
        let tick = self.next_tick();
        let Some(entry) = self.entries.get_mut(&key) else {
            return CacheLookup::Miss;
        };
        entry.last_used_tick = tick;
        let resp = entry.response.clone();

        let current_age = resp.age_secs.saturating_add(now_secs.saturating_sub(resp.stored_at_secs));
        let freshness = if self.is_shared {
            resp.cache_control.s_maxage.or(resp.cache_control.max_age).unwrap_or(0)
        } else {
            resp.cache_control.max_age.unwrap_or(0)
        };

        if resp.cache_control.no_cache {
            return match resp.etag.clone() {
                Some(etag) => CacheLookup::RevalidateWithEtag { etag, last_modified: resp.last_modified.clone(), stale: resp },
                None => CacheLookup::Miss,
            };
        }
        if current_age < freshness || (resp.cache_control.immutable && freshness > 0 && current_age <= freshness) {
            return CacheLookup::Fresh { response: resp, current_age_secs: current_age };
        }
        let stale_for = current_age.saturating_sub(freshness);
        if !resp.cache_control.must_revalidate {
            if let Some(swr) = resp.cache_control.stale_while_revalidate {
                if stale_for < swr {
                    return CacheLookup::StaleWhileRevalidate {
                        etag: resp.etag.clone(),
                        last_modified: resp.last_modified.clone(),
                        response: resp,
                    };
                }
            }
        }
        match resp.etag.clone() {
            Some(etag) => CacheLookup::RevalidateWithEtag { etag, last_modified: resp.last_modified.clone(), stale: resp },
            None => CacheLookup::Miss,
        }
    }

    /// Apply a `304 Not Modified` origin response, refreshing headers, freshness timers, and LRU recency.
    pub fn revalidate_304(
        &mut self,
        url: &str,
        req_headers: &[(String, String)],
        response_headers: &[(String, String)],
        now_secs: u64,
    ) -> Option<CachedResponse> {
        let key = self.find_matching_key(url, req_headers)?;
        let tick = self.next_tick();
        let entry = self.entries.get_mut(&key)?;

        let mut merged = entry.response.headers.clone();
        for (nk, nv) in response_headers {
            if let Some((_, ev)) = merged.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(nk)) {
                *ev = nv.clone();
            } else {
                merged.push((nk.clone(), nv.clone()));
            }
        }

        let refreshed = CachedResponse::from_response(entry.response.status, merged, entry.response.body.clone(), now_secs);
        let shared_forbidden = self.is_shared
            && (refreshed.cache_control.private
                || (Self::has_authorization(req_headers) && !Self::shared_auth_ok(&refreshed.cache_control)));
        if refreshed.cache_control.no_store || shared_forbidden {
            if let Some(removed) = self.entries.remove(&key) {
                self.current_bytes = self.current_bytes.saturating_sub(removed.byte_size);
            }
            return None;
        }

        let new_bytes = refreshed.byte_size() + key.byte_size();
        self.current_bytes = self.current_bytes.saturating_sub(entry.byte_size) + new_bytes;
        entry.byte_size = new_bytes;
        entry.response = refreshed.clone();
        entry.last_used_tick = tick;
        if self.current_bytes > self.max_bytes {
            self.evict_lru_until(0);
        }
        Some(refreshed)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn build_deflate_fixed_repeat(literal: u8, repeat_258_count: usize) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.write_lsb(1, 1); // BFINAL=1
        w.write_lsb(1, 2); // BTYPE=01 (Fixed Huffman)
        w.write_msb(0x30 + literal as u32, 8);
        for _ in 0..repeat_258_count {
            w.write_msb(0xC0 + (285 - 280), 8); // len=258
            w.write_msb(0, 5); // dist=1
        }
        w.write_msb(0, 7); // EOB (256)
        w.finish()
    }

    #[test]
    fn test_gzip_and_deflate_roundtrip_and_crc32_tamper_rejection() {
        let payload = b"Hello, RFC 1951 & RFC 1952! The quick brown fox jumps over the lazy dog.";
        let limits = DecoderLimits::default();

        let gz = encode_gzip_stored(payload);
        assert_eq!(decode_content(ContentEncoding::Gzip, &gz, &limits).unwrap(), payload);

        let expected_fixed = vec![b'A'; 1 + 4 * 258];
        let deflate_fixed = build_deflate_fixed_repeat(b'A', 4);
        let wide = DecoderLimits { max_output_bytes: 10_000, max_expansion_ratio: 1000 };
        assert_eq!(decode_deflate_raw(&deflate_fixed, &wide).unwrap(), expected_fixed);
        let gz_fixed = wrap_gzip_from_deflate(&deflate_fixed, &expected_fixed);
        assert_eq!(decode_gzip(&gz_fixed, &wide).unwrap(), expected_fixed);

        let mut zlib = wrap_zlib_from_deflate(&encode_deflate_stored(payload), payload);
        assert_eq!(decode_content(ContentEncoding::Deflate, &zlib, &limits).unwrap(), payload);
        let zlast = zlib.len() - 1;
        zlib[zlast] ^= 0xFF;
        assert_eq!(decode_content(ContentEncoding::Deflate, &zlib, &limits), Err(DecodeError::ChecksumMismatch));

        let mut bad_crc = gz.clone();
        let ci = bad_crc.len() - 6;
        bad_crc[ci] ^= 0x01;
        assert_eq!(decode_content(ContentEncoding::Gzip, &bad_crc, &limits), Err(DecodeError::ChecksumMismatch));

        let mut bad_isize = gz;
        let ii = bad_isize.len() - 1;
        bad_isize[ii] ^= 0x01;
        assert_eq!(decode_content(ContentEncoding::Gzip, &bad_isize, &limits), Err(DecodeError::SizeMismatch));
    }

    #[test]
    fn test_deflate_dynamic_huffman_decoding() {
        const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
        let mut w = BitWriter::new();
        w.write_lsb(1, 1);  // BFINAL=1
        w.write_lsb(2, 2);  // BTYPE=10 (Dynamic Huffman)
        w.write_lsb(0, 5);  // HLIT=257
        w.write_lsb(0, 5);  // HDIST=1
        w.write_lsb(15, 4); // HCLEN=19
        for &sym in &CL_ORDER {
            w.write_lsb(if matches!(sym, 0 | 2 | 3 | 18) { 2 } else { 0 }, 3);
        }
        // CL codes: 0->00, 2->01, 3->10, 18->11.
        w.write_msb(0b11, 2); w.write_lsb(86, 7);  // 0..97: 97 zeros
        w.write_msb(0b01, 2); w.write_msb(0b01, 2); w.write_msb(0b01, 2); // 'a','b','c' len 2
        w.write_msb(0b10, 2); // 'd' len 3
        w.write_msb(0b11, 2); w.write_lsb(127, 7); // 138 zeros
        w.write_msb(0b11, 2); w.write_lsb(6, 7);   // 17 zeros -> reaches 256
        w.write_msb(0b10, 2); // EOB(256) len 3
        w.write_msb(0b00, 2); // dist 0 len 0

        // Litlen codes: 'a'->00, 'b'->01, 'c'->10, 'd'->110, EOB->111.
        for (code, bits) in [(0b00, 2), (0b01, 2), (0b10, 2), (0b110, 3), (0b00, 2), (0b111, 3)] {
            w.write_msb(code, bits);
        }
        assert_eq!(decode_deflate_raw(&w.finish(), &DecoderLimits::default()).unwrap(), b"abcda");
    }

    #[test]
    fn test_decompression_bomb_refusal_deflate_and_zstd_rle() {
        let strict = DecoderLimits { max_output_bytes: 16 * 1024, max_expansion_ratio: 20 };
        let bomb_deflate = build_deflate_fixed_repeat(b'Z', 200);
        assert_eq!(decode_content(ContentEncoding::Deflate, &bomb_deflate, &strict), Err(DecodeError::BombDetected));

        let mut zstd_bomb = Vec::new();
        zstd_bomb.extend_from_slice(&ZSTD_MAGIC.to_le_bytes());
        zstd_bomb.push((2 << 6) | (1 << 5));
        zstd_bomb.extend_from_slice(&(10_000_000u32).to_le_bytes());
        let bh: u32 = (100_000u32 << 3) | (1 << 1) | 1;
        zstd_bomb.extend_from_slice(&[bh as u8, (bh >> 8) as u8, (bh >> 16) as u8, 0x00]);
        assert_eq!(decode_content(ContentEncoding::Zstd, &zstd_bomb, &strict), Err(DecodeError::BombDetected));
    }

    #[test]
    fn test_brotli_and_zstd_frame_validation_and_roundtrip() {
        let payload = b"Brotli & Zstandard framing verification payload 0123456789!";
        let limits = DecoderLimits::default();

        let br = encode_brotli_uncompressed(payload);
        assert_eq!(decode_content(ContentEncoding::Brotli, &br, &limits).unwrap(), payload);
        assert_eq!(decode_content(ContentEncoding::Brotli, &[], &limits), Err(DecodeError::TruncatedInput));

        let zst = encode_zstd_raw(payload, true);
        assert_eq!(decode_content(ContentEncoding::Zstd, &zst, &limits).unwrap(), payload);

        let mut bad_magic = zst.clone();
        bad_magic[0] ^= 0xFF;
        assert_eq!(decode_content(ContentEncoding::Zstd, &bad_magic, &limits), Err(DecodeError::InvalidMagic));

        let mut bad_cksum = zst;
        let last = bad_cksum.len() - 1;
        bad_cksum[last] ^= 0x55;
        assert_eq!(decode_content(ContentEncoding::Zstd, &bad_cksum, &limits), Err(DecodeError::ChecksumMismatch));
    }

    #[test]
    fn test_range_header_parsing_and_416_detection() {
        let specs = parse_range_header("bytes=0-499, 500-, -200").unwrap();
        assert_eq!(resolve_byte_ranges(&specs, 1000).unwrap(), vec![
            ByteRange { start: 0, end: 499 },
            ByteRange { start: 500, end: 999 },
            ByteRange { start: 800, end: 999 },
        ]);
        let clamp = parse_range_header("bytes=900-5000").unwrap();
        assert_eq!(resolve_byte_ranges(&clamp, 1000).unwrap(), vec![ByteRange { start: 900, end: 999 }]);

        assert_eq!(resolve_byte_ranges(&parse_range_header("bytes=1000-1500").unwrap(), 1000), Err(RangeError::Unsatisfiable));
        assert_eq!(resolve_byte_ranges(&parse_range_header("bytes=-0").unwrap(), 1000), Err(RangeError::Unsatisfiable));
        assert_eq!(resolve_byte_ranges(&specs, 0), Err(RangeError::Unsatisfiable));

        let cr = ContentRange::Satisfied { range: ByteRange { start: 0, end: 499 }, complete_length: Some(1000) };
        assert_eq!(format_content_range(&cr), "bytes 0-499/1000");
        assert_eq!(parse_content_range("bytes 0-499/1000").unwrap(), cr);
        assert_eq!(format_content_range(&ContentRange::Unsatisfied { complete_length: 1000 }), "bytes */1000");
        assert_eq!(parse_content_range("bytes */1000").unwrap(), ContentRange::Unsatisfied { complete_length: 1000 });
    }

    #[test]
    fn test_range_assembler_out_of_order_206_reassembly() {
        let full = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut asm = RangeAssembler::new(None, 1024);

        asm.insert_chunk(&parse_content_range("bytes 24-35/36").unwrap(), &full[24..36]).unwrap();
        assert!(!asm.is_complete());
        assert_eq!(asm.missing_ranges(), vec![ByteRange { start: 0, end: 23 }]);

        asm.insert_chunk(&parse_content_range("bytes 0-11/36").unwrap(), &full[0..12]).unwrap();
        assert_eq!(asm.missing_ranges(), vec![ByteRange { start: 12, end: 23 }]);
        assert_eq!(asm.read_at(4, 4), Some(&b"4567"[..]));
        assert_eq!(asm.read_at(10, 5), None);

        asm.insert_chunk(&parse_content_range("bytes 10-25/36").unwrap(), &full[10..26]).unwrap();
        assert!(asm.is_complete());
        assert!(asm.missing_ranges().is_empty());
        assert_eq!(asm.received_bytes(), 36);
        assert_eq!(asm.assemble().unwrap(), full);
    }

    #[test]
    fn test_cache_control_no_store_refusal() {
        let mut cache = HttpCache::new(64 * 1024);
        let resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "private, no-store, max-age=3600".into()), ("ETag".into(), "\"v1\"".into())],
            b"secret-banking-data".to_vec(),
            1000,
        );
        assert!(resp.cache_control.no_store);
        assert!(!cache.store("https://bank.example/account", &[], resp, 1000));
        assert!(cache.is_empty());
        assert_eq!(cache.lookup("https://bank.example/account", &[], 1001), CacheLookup::Miss);
    }

    #[test]
    fn test_cache_max_age_freshness_and_stale_while_revalidate() {
        let mut cache = HttpCache::new(64 * 1024);
        let resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=60, stale-while-revalidate=30".into()), ("ETag".into(), "\"abc\"".into())],
            b"cached-page".to_vec(),
            1000,
        );
        assert!(cache.store("https://example.com/news", &[], resp, 1000));

        match cache.lookup("https://example.com/news", &[], 1059) {
            CacheLookup::Fresh { response, current_age_secs } => {
                assert_eq!(response.body, b"cached-page");
                assert_eq!(current_age_secs, 59);
            }
            other => panic!("expected Fresh, got {:?}", other),
        }
        match cache.lookup("https://example.com/news", &[], 1075) {
            CacheLookup::StaleWhileRevalidate { response, etag, .. } => {
                assert_eq!(response.body, b"cached-page");
                assert_eq!(etag.as_deref(), Some("\"abc\""));
            }
            other => panic!("expected StaleWhileRevalidate, got {:?}", other),
        }
        assert!(matches!(cache.lookup("https://example.com/news", &[], 1095), CacheLookup::RevalidateWithEtag { .. }));
    }

    #[test]
    fn test_cache_etag_304_revalidation() {
        let mut cache = HttpCache::new(64 * 1024);
        let resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=10, must-revalidate".into()), ("ETag".into(), "\"etag-v1\"".into())],
            b"immutable-body-bytes".to_vec(),
            500,
        );
        assert!(cache.store("https://example.com/app.js", &[], resp, 500));

        let lookup = cache.lookup("https://example.com/app.js", &[], 520);
        assert_eq!(lookup.conditional_request_headers(), vec![("If-None-Match".into(), "\"etag-v1\"".into())]);

        let refreshed = cache
            .revalidate_304("https://example.com/app.js", &[], &[("Cache-Control".into(), "max-age=120".into())], 520)
            .unwrap();
        assert_eq!(refreshed.body, b"immutable-body-bytes");
        assert!(matches!(cache.lookup("https://example.com/app.js", &[], 600), CacheLookup::Fresh { current_age_secs: 80, .. }));
    }

    #[test]
    fn test_cache_vary_header_isolation() {
        let mut cache = HttpCache::new(64 * 1024);
        let url = "https://example.com/doc";
        let req_gz = vec![("Accept-Encoding".into(), "gzip".into())];
        let req_br = vec![("Accept-Encoding".into(), "br".into())];

        let mk = |body: &[u8]| CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=300".into()), ("Vary".into(), "Accept-Encoding".into())],
            body.to_vec(),
            100,
        );
        assert!(cache.store(url, &req_gz, mk(b"gzip-variant"), 100));
        assert!(cache.store(url, &req_br, mk(b"br-variant"), 100));
        assert_eq!(cache.len(), 2);

        match cache.lookup(url, &req_gz, 110) {
            CacheLookup::Fresh { response, .. } => assert_eq!(response.body, b"gzip-variant"),
            other => panic!("expected gzip Fresh, got {:?}", other),
        }
        match cache.lookup(url, &req_br, 110) {
            CacheLookup::Fresh { response, .. } => assert_eq!(response.body, b"br-variant"),
            other => panic!("expected br Fresh, got {:?}", other),
        }
        assert_eq!(cache.lookup(url, &[], 110), CacheLookup::Miss);
    }

    #[test]
    fn test_cache_lru_eviction_enforces_byte_cap() {
        let mut cache = HttpCache::new(280);
        let mk = |fill: u8| CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=300".into())],
            vec![fill; 100],
            10,
        );
        assert!(cache.store("https://a.test/1", &[], mk(1), 10));
        assert!(cache.store("https://a.test/2", &[], mk(2), 11));
        assert!(matches!(cache.lookup("https://a.test/1", &[], 12), CacheLookup::Fresh { .. }));
        assert!(cache.store("https://a.test/3", &[], mk(3), 13));
        assert!(cache.current_bytes() <= 280);
        assert_eq!(cache.evictions(), 1);
        assert!(matches!(cache.lookup("https://a.test/1", &[], 14), CacheLookup::Fresh { .. }));
        assert_eq!(cache.lookup("https://a.test/2", &[], 14), CacheLookup::Miss);
        assert!(matches!(cache.lookup("https://a.test/3", &[], 14), CacheLookup::Fresh { .. }));
    }

    #[test]
    fn test_content_encoding_chain_and_shared_cache_s_maxage() {
        let payload = b"stacked encoding test payload";
        let zst_over_gz = encode_zstd_raw(&encode_gzip_stored(payload), true);
        let chain = parse_content_encoding_header("gzip, zstd").unwrap();
        assert_eq!(decode_content_chain(&chain, &zst_over_gz, &DecoderLimits::default()).unwrap(), payload);

        let mut shared = HttpCache::new_shared(4096);
        let priv_resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "private, max-age=600".into())],
            b"user-private".to_vec(),
            100,
        );
        assert!(!shared.store("https://cdn.test/me", &[], priv_resp, 100));

        let pub_resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "public, max-age=10, s-maxage=120".into())],
            b"cdn-asset".to_vec(),
            100,
        );
        assert!(shared.store("https://cdn.test/logo", &[], pub_resp, 100));
        assert!(matches!(shared.lookup("https://cdn.test/logo", &[], 180), CacheLookup::Fresh { .. }));
    }

    #[test]
    fn shared_cache_refuses_authenticated_responses_without_permission() {
        let auth = vec![("Authorization".to_string(), "Bearer secret".to_string())];
        let mut shared = HttpCache::new_shared(4096);
        let resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=600".into())],
            b"account".to_vec(),
            100,
        );
        assert!(!shared.store("https://api.test/me", &auth, resp, 100));
        assert!(!matches!(shared.lookup("https://api.test/me", &[], 120), CacheLookup::Fresh { .. }));
        let ok = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "public, max-age=600".into())],
            b"shared".to_vec(),
            100,
        );
        assert!(shared.store("https://api.test/pub", &auth, ok, 100));
        // A private cache may keep it.
        let mut private = HttpCache::new(4096);
        let resp = CachedResponse::from_response(200, vec![("Cache-Control".into(), "max-age=600".into())], b"a".to_vec(), 100);
        assert!(private.store("https://api.test/me", &auth, resp, 100));
    }

    #[test]
    fn shared_cache_evicts_when_304_makes_response_private() {
        let mut shared = HttpCache::new_shared(4096);
        let resp = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=60".into()), ("ETag".into(), "\"v1\"".into())],
            b"page".to_vec(),
            100,
        );
        assert!(shared.store("https://cdn.test/p", &[], resp, 100));
        let r = shared.revalidate_304("https://cdn.test/p", &[], &[("Cache-Control".into(), "private, max-age=600".into())], 200);
        assert!(r.is_none());
        assert!(!matches!(shared.lookup("https://cdn.test/p", &[], 210), CacheLookup::Fresh { .. }));
    }

    #[test]
    fn test_cache_picks_newest_matching_vary_entry_for_lookup_and_revalidation() {
        let mut cache = HttpCache::new(64 * 1024);
        let url = "https://example.com/doc";
        let req_gz = vec![("Accept-Encoding".into(), "gzip".into())];
        let old = CachedResponse::from_response(
            200,
            vec![("Cache-Control".into(), "max-age=300".into()), ("ETag".into(), "\"old\"".into())],
            b"old-no-vary".to_vec(),
            100,
        );
        let new = CachedResponse::from_response(
            200,
            vec![
                ("Cache-Control".into(), "max-age=300".into()),
                ("Vary".into(), "Accept-Encoding".into()),
                ("ETag".into(), "\"new\"".into()),
            ],
            b"new-gzip".to_vec(),
            200,
        );
        assert!(cache.store(url, &[], old, 100));
        assert!(cache.store(url, &req_gz, new, 200));
        // Both entries match a gzip request; the newer one wins (the old code took the
        // lexicographically first key, the empty Vary list).
        match cache.lookup(url, &req_gz, 210) {
            CacheLookup::Fresh { response, .. } => assert_eq!(response.body, b"new-gzip"),
            other => panic!("expected Fresh new-gzip, got {:?}", other),
        }
        let refreshed = cache
            .revalidate_304(url, &req_gz, &[("Cache-Control".into(), "max-age=600".into())], 220)
            .unwrap();
        assert_eq!(refreshed.body, b"new-gzip");
        // A request without the header only matches the old entry.
        match cache.lookup(url, &[], 230) {
            CacheLookup::Fresh { response, .. } => assert_eq!(response.body, b"old-no-vary"),
            other => panic!("expected Fresh old, got {:?}", other),
        }
    }
}
