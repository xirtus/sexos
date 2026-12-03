// SPDX-License-Identifier: GPL-3.0-only
//! Full RFC 7541 HPACK Dynamic Table & Appendix B Canonical Huffman Codec.
//!
//! Pure `#![no_std]` + `alloc` implementation featuring:
//! - [`DynamicTable`]: FIFO-evicting dynamic header table with exact RFC 7541 §4.1
//!   `name.len() + value.len() + 32` byte accounting and §4.2 dynamic size updates.
//! - [`huffman_encode`] / [`huffman_decode`] (plus zero-alloc `*_into` variants):
//!   RFC 7541 Appendix B canonical Huffman coding with compile-time canonical decode
//!   tables, strict §5.2 EOS padding validation, EOS-in-data rejection, and
//!   zero-panic malformed input handling.
//! - [`HpackEncoder`] / [`HpackDecoder`]: Stateful RFC 7541 header block codec
//!   integrating the static table, dynamic table, and Huffman string literals.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::h2_h3_mux::{hpack_static_get, hpack_static_lookup, HpackStaticMatch, HPACK_STATIC_TABLE};

/// Per-entry overhead in RFC 7541 §4.1 dynamic table size accounting (32 octets).
pub const HPACK_ENTRY_OVERHEAD: usize = 32;

/// RFC 7541 / RFC 9113 default `SETTINGS_HEADER_TABLE_SIZE` (4096 octets).
pub const DEFAULT_DYNAMIC_TABLE_SIZE: usize = 4096;

/// Number of entries in the RFC 7541 Appendix A static table.
pub const STATIC_TABLE_LEN: usize = HPACK_STATIC_TABLE.len();

/// Symbol index reserved for EOS in RFC 7541 Appendix B.
const HUFFMAN_EOS_SYMBOL: u16 = 256;

/// RFC 7541 Appendix B Huffman table: `(code, bit_len)` for octets `0..=255` and EOS (`256`).
pub const HUFFMAN_CODES: [(u32, u8); 257] = [
    (0x1ff8, 13), (0x7fffd8, 23), (0xfffffe2, 28), (0xfffffe3, 28),
    (0xfffffe4, 28), (0xfffffe5, 28), (0xfffffe6, 28), (0xfffffe7, 28),
    (0xfffffe8, 28), (0xffffea, 24), (0x3ffffffc, 30), (0xfffffe9, 28),
    (0xfffffea, 28), (0x3ffffffd, 30), (0xfffffeb, 28), (0xfffffec, 28),
    (0xfffffed, 28), (0xfffffee, 28), (0xfffffef, 28), (0xffffff0, 28),
    (0xffffff1, 28), (0xffffff2, 28), (0x3ffffffe, 30), (0xffffff3, 28),
    (0xffffff4, 28), (0xffffff5, 28), (0xffffff6, 28), (0xffffff7, 28),
    (0xffffff8, 28), (0xffffff9, 28), (0xffffffa, 28), (0xffffffb, 28),
    (0x14, 6), (0x3f8, 10), (0x3f9, 10), (0xffa, 12),
    (0x1ff9, 13), (0x15, 6), (0xf8, 8), (0x7fa, 11),
    (0x3fa, 10), (0x3fb, 10), (0xf9, 8), (0x7fb, 11),
    (0xfa, 8), (0x16, 6), (0x17, 6), (0x18, 6),
    (0x0, 5), (0x1, 5), (0x2, 5), (0x19, 6),
    (0x1a, 6), (0x1b, 6), (0x1c, 6), (0x1d, 6),
    (0x1e, 6), (0x1f, 6), (0x5c, 7), (0xfb, 8),
    (0x7ffc, 15), (0x20, 6), (0xffb, 12), (0x3fc, 10),
    (0x1ffa, 13), (0x21, 6), (0x5d, 7), (0x5e, 7),
    (0x5f, 7), (0x60, 7), (0x61, 7), (0x62, 7),
    (0x63, 7), (0x64, 7), (0x65, 7), (0x66, 7),
    (0x67, 7), (0x68, 7), (0x69, 7), (0x6a, 7),
    (0x6b, 7), (0x6c, 7), (0x6d, 7), (0x6e, 7),
    (0x6f, 7), (0x70, 7), (0x71, 7), (0x72, 7),
    (0xfc, 8), (0x73, 7), (0xfd, 8), (0x1ffb, 13),
    (0x7fff0, 19), (0x1ffc, 13), (0x3ffc, 14), (0x22, 6),
    (0x7ffd, 15), (0x3, 5), (0x23, 6), (0x4, 5),
    (0x24, 6), (0x5, 5), (0x25, 6), (0x26, 6),
    (0x27, 6), (0x6, 5), (0x74, 7), (0x75, 7),
    (0x28, 6), (0x29, 6), (0x2a, 6), (0x7, 5),
    (0x2b, 6), (0x76, 7), (0x2c, 6), (0x8, 5),
    (0x9, 5), (0x2d, 6), (0x77, 7), (0x78, 7),
    (0x79, 7), (0x7a, 7), (0x7b, 7), (0x7ffe, 15),
    (0x7fc, 11), (0x3ffd, 14), (0x1ffd, 13), (0xffffffc, 28),
    (0xfffe6, 20), (0x3fffd2, 22), (0xfffe7, 20), (0xfffe8, 20),
    (0x3fffd3, 22), (0x3fffd4, 22), (0x3fffd5, 22), (0x7fffd9, 23),
    (0x3fffd6, 22), (0x7fffda, 23), (0x7fffdb, 23), (0x7fffdc, 23),
    (0x7fffdd, 23), (0x7fffde, 23), (0xffffeb, 24), (0x7fffdf, 23),
    (0xffffec, 24), (0xffffed, 24), (0x3fffd7, 22), (0x7fffe0, 23),
    (0xffffee, 24), (0x7fffe1, 23), (0x7fffe2, 23), (0x7fffe3, 23),
    (0x7fffe4, 23), (0x1fffdc, 21), (0x3fffd8, 22), (0x7fffe5, 23),
    (0x3fffd9, 22), (0x7fffe6, 23), (0x7fffe7, 23), (0xffffef, 24),
    (0x3fffda, 22), (0x1fffdd, 21), (0xfffe9, 20), (0x3fffdb, 22),
    (0x3fffdc, 22), (0x7fffe8, 23), (0x7fffe9, 23), (0x1fffde, 21),
    (0x7fffea, 23), (0x3fffdd, 22), (0x3fffde, 22), (0xfffff0, 24),
    (0x1fffdf, 21), (0x3fffdf, 22), (0x7fffeb, 23), (0x7fffec, 23),
    (0x1fffe0, 21), (0x1fffe1, 21), (0x3fffe0, 22), (0x1fffe2, 21),
    (0x7fffed, 23), (0x3fffe1, 22), (0x7fffee, 23), (0x7fffef, 23),
    (0xfffea, 20), (0x3fffe2, 22), (0x3fffe3, 22), (0x3fffe4, 22),
    (0x7ffff0, 23), (0x3fffe5, 22), (0x3fffe6, 22), (0x7ffff1, 23),
    (0x3ffffe0, 26), (0x3ffffe1, 26), (0xfffeb, 20), (0x7fff1, 19),
    (0x3fffe7, 22), (0x7ffff2, 23), (0x3fffe8, 22), (0x1ffffec, 25),
    (0x3ffffe2, 26), (0x3ffffe3, 26), (0x3ffffe4, 26), (0x7ffffde, 27),
    (0x7ffffdf, 27), (0x3ffffe5, 26), (0xfffff1, 24), (0x1ffffed, 25),
    (0x7fff2, 19), (0x1fffe3, 21), (0x3ffffe6, 26), (0x7ffffe0, 27),
    (0x7ffffe1, 27), (0x3ffffe7, 26), (0x7ffffe2, 27), (0xfffff2, 24),
    (0x1fffe4, 21), (0x1fffe5, 21), (0x3ffffe8, 26), (0x3ffffe9, 26),
    (0xffffffd, 28), (0x7ffffe3, 27), (0x7ffffe4, 27), (0x7ffffe5, 27),
    (0xfffec, 20), (0xfffff3, 24), (0xfffed, 20), (0x1fffe6, 21),
    (0x3fffe9, 22), (0x1fffe7, 21), (0x1fffe8, 21), (0x7ffff3, 23),
    (0x3fffea, 22), (0x3fffeb, 22), (0x1ffffee, 25), (0x1ffffef, 25),
    (0xfffff4, 24), (0xfffff5, 24), (0x3ffffea, 26), (0x7ffff4, 23),
    (0x3ffffeb, 26), (0x7ffffe6, 27), (0x3ffffec, 26), (0x3ffffed, 26),
    (0x7ffffe7, 27), (0x7ffffe8, 27), (0x7ffffe9, 27), (0x7ffffea, 27),
    (0x7ffffeb, 27), (0xffffffe, 28), (0x7ffffec, 27), (0x7ffffed, 27),
    (0x7ffffee, 27), (0x7ffffef, 27), (0x7fffff0, 27), (0x3ffffee, 26),
    (0x3fffffff, 30),
];

/// Compile-time canonical Huffman decode lookup tables (zero heap, O(1) per bit length).
struct CanonicalDecodeTable {
    first_code: [u32; 31],
    count: [u16; 31],
    offset: [u16; 31],
    symbols: [u16; 257],
}

const fn build_canonical_decode_table() -> CanonicalDecodeTable {
    let mut first_code = [u32::MAX; 31];
    let mut count = [0u16; 31];
    let mut offset = [0u16; 31];
    let mut symbols = [0u16; 257];

    // Pass 1: count symbols per bit length and find the minimum code for each length.
    let mut sym = 0usize;
    while sym < 257 {
        let (code, len) = HUFFMAN_CODES[sym];
        let l = len as usize;
        count[l] += 1;
        if code < first_code[l] {
            first_code[l] = code;
        }
        sym += 1;
    }

    // Pass 2: compute prefix-sum offsets into `symbols`.
    let mut running = 0u16;
    let mut l = 0usize;
    while l <= 30 {
        offset[l] = running;
        running += count[l];
        l += 1;
    }

    // Pass 3: place each symbol directly at `offset[len] + (code - first_code[len])`.
    sym = 0;
    while sym < 257 {
        let (code, len) = HUFFMAN_CODES[sym];
        let l = len as usize;
        let slot = (offset[l] as usize) + ((code - first_code[l]) as usize);
        symbols[slot] = sym as u16;
        sym += 1;
    }

    CanonicalDecodeTable {
        first_code,
        count,
        offset,
        symbols,
    }
}

static CANONICAL_DECODE: CanonicalDecodeTable = build_canonical_decode_table();

/// Errors returned by RFC 7541 Huffman and HPACK dynamic codecs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HpackError {
    /// Input ended unexpectedly while decoding an integer, string, or header block.
    Truncated,
    /// RFC 7541 §5.1 variable-length integer overflow or excessive continuation bytes.
    IntegerOverflow,
    /// RFC 7541 §5.2 Huffman string contained the EOS symbol (256).
    HuffmanEosInData,
    /// RFC 7541 §5.2 Huffman padding was >7 bits or not all-ones (MSB of EOS).
    HuffmanInvalidPadding,
    /// RFC 7541 §5.2 bit sequence did not match any canonical Huffman code.
    HuffmanInvalidCode,
    /// Header table index was 0 or out of bounds of `static + dynamic`.
    InvalidIndex(usize),
    /// Dynamic table size update appeared after a header field or exceeded `SETTINGS_HEADER_TABLE_SIZE`.
    InvalidTableSizeUpdate(usize),
    /// Decoded output exceeded the caller-configured byte/list limit.
    LimitExceeded,
}

// ============================================================================
// RFC 7541 Appendix B Canonical Huffman Encoder & Decoder
// ============================================================================

/// Returns the exact byte length of `input` when Huffman-encoded per RFC 7541 Appendix B.
#[inline]
pub fn huffman_encoded_len(input: &[u8]) -> usize {
    let mut total_bits = 0usize;
    for &b in input {
        total_bits += HUFFMAN_CODES[b as usize].1 as usize;
    }
    total_bits.div_ceil(8)
}

/// Encodes `input` using the RFC 7541 Appendix B Huffman code, appending to `out`.
///
/// Pads any trailing partial octet with the most significant bits of EOS (all `1` bits).
pub fn huffman_encode_into(input: &[u8], out: &mut Vec<u8>) {
    out.reserve(huffman_encoded_len(input));
    let mut acc: u64 = 0;
    let mut bits: u32 = 0;

    for &b in input {
        let (code, len) = HUFFMAN_CODES[b as usize];
        acc = (acc << len) | (code as u64);
        bits += len as u32;
        while bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }

    if bits > 0 {
        let pad_bits = 8 - bits;
        let pad_mask = (1u8 << pad_bits) - 1;
        out.push(((acc as u8) << pad_bits) | pad_mask);
    }
}

/// Encodes `input` using the RFC 7541 Appendix B Huffman code into a newly allocated `Vec<u8>`.
pub fn huffman_encode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(huffman_encoded_len(input));
    huffman_encode_into(input, &mut out);
    out
}

/// Decodes RFC 7541 Appendix B Huffman-encoded bytes into `out`, enforcing `max_out_len`.
///
/// Strictly validates RFC 7541 §5.2:
/// - Rejects any occurrence of the 30-bit EOS symbol in the payload.
/// - Rejects trailing padding strictly longer than 7 bits.
/// - Rejects trailing padding containing any `0` bit (must be MSB of EOS, i.e. all `1`s).
/// - Never panics on any malformed or arbitrary byte slice.
pub fn huffman_decode_into(
    input: &[u8],
    out: &mut Vec<u8>,
    max_out_len: usize,
) -> Result<(), HpackError> {
    let start_len = out.len();
    let mut acc: u64 = 0;
    let mut bits: u32 = 0;

    for &byte in input {
        acc = (acc << 8) | (byte as u64);
        bits += 8;

        'decode_sym: while bits >= 5 {
            let max_len = bits.min(30) as usize;
            for len in 5..=max_len {
                let count = CANONICAL_DECODE.count[len];
                if count == 0 {
                    continue;
                }
                let shift = bits - (len as u32);
                let mask = (1u64 << len) - 1;
                let code = ((acc >> shift) & mask) as u32;
                let first = CANONICAL_DECODE.first_code[len];
                if code >= first {
                    let delta = code - first;
                    if delta < (count as u32) {
                        let slot = (CANONICAL_DECODE.offset[len] as usize) + (delta as usize);
                        let sym = CANONICAL_DECODE.symbols[slot];
                        if sym == HUFFMAN_EOS_SYMBOL {
                            return Err(HpackError::HuffmanEosInData);
                        }
                        if out.len() - start_len >= max_out_len {
                            return Err(HpackError::LimitExceeded);
                        }
                        out.push(sym as u8);
                        bits -= len as u32;
                        acc &= if bits == 0 { 0 } else { (1u64 << bits) - 1 };
                        continue 'decode_sym;
                    }
                }
            }
            if bits >= 30 {
                return Err(HpackError::HuffmanInvalidCode);
            }
            break;
        }
    }

    // RFC 7541 §5.2: padding must be <= 7 bits and consist solely of 1-bits (MSB of EOS).
    if bits > 7 {
        return Err(HpackError::HuffmanInvalidPadding);
    }
    if bits > 0 {
        let expected_eos_pad = (1u64 << bits) - 1;
        let rem = acc & expected_eos_pad;
        if rem != expected_eos_pad {
            return Err(HpackError::HuffmanInvalidPadding);
        }
    }

    Ok(())
}

/// Decodes RFC 7541 Appendix B Huffman-encoded bytes into a newly allocated `Vec<u8>`.
pub fn huffman_decode(input: &[u8]) -> Result<Vec<u8>, HpackError> {
    // Worst-case expansion is 8/5 = 1.6x (5-bit symbols), capped conservatively.
    let mut out = Vec::with_capacity(input.len().saturating_mul(2));
    huffman_decode_into(input, &mut out, usize::MAX)?;
    Ok(out)
}

// ============================================================================
// RFC 7541 §4 HPACK Dynamic Table
// ============================================================================

/// Result of looking up `(name, value)` across the combined static + dynamic tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HpackTableMatch {
    /// Both name and value matched 1-based HPACK index (`1..=61` static, `62..` dynamic).
    Exact(usize),
    /// Only the header name matched 1-based HPACK index.
    NameOnly(usize),
    /// Neither static nor dynamic table contained the header name.
    None,
}

/// RFC 7541 §4 FIFO Dynamic Header Table with exact `name.len() + value.len() + 32` accounting.
#[derive(Clone, Debug)]
pub struct DynamicTable {
    /// Front (`index 0`) is the newest entry (HPACK index 62); back is the oldest (evicted first).
    entries: VecDeque<(Vec<u8>, Vec<u8>)>,
    current_size: usize,
    max_size: usize,
    evictions: u64,
}

impl DynamicTable {
    /// Creates an empty dynamic table with the given maximum octet size.
    pub fn new(max_size: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            current_size: 0,
            max_size,
            evictions: 0,
        }
    }

    /// Creates an empty dynamic table with the RFC 7541 default size (4096 octets).
    pub fn with_default_size() -> Self {
        Self::new(DEFAULT_DYNAMIC_TABLE_SIZE)
    }

    /// Computes the RFC 7541 §4.1 size of a single header entry: `name.len() + value.len() + 32`.
    #[inline]
    pub fn entry_size(name: &[u8], value: &[u8]) -> usize {
        name.len()
            .saturating_add(value.len())
            .saturating_add(HPACK_ENTRY_OVERHEAD)
    }

    /// Number of entries currently stored in the dynamic table.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the dynamic table holds no entries.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Current occupied size in RFC 7541 octets.
    #[inline]
    pub fn current_size(&self) -> usize {
        self.current_size
    }

    /// Current maximum allowed size in RFC 7541 octets.
    #[inline]
    pub fn max_size(&self) -> usize {
        self.max_size
    }

    /// Total number of FIFO entry evictions performed over this table's lifetime.
    #[inline]
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// Evicts oldest entries (FIFO from back) until `current_size <= target_size`.
    fn evict_to(&mut self, target_size: usize) {
        while self.current_size > target_size {
            if let Some((n, v)) = self.entries.pop_back() {
                let sz = Self::entry_size(&n, &v);
                self.current_size = self.current_size.saturating_sub(sz);
                self.evictions = self.evictions.saturating_add(1);
            } else {
                self.current_size = 0;
                break;
            }
        }
    }

    /// Inserts a new `(name, value)` at the front of the dynamic table (HPACK index 62).
    ///
    /// Per RFC 7541 §4.4:
    /// - Evicts oldest entries in FIFO order to make room for the new entry.
    /// - If the entry alone exceeds `max_size`, all existing entries are evicted and
    ///   the table remains empty; returns `false` (not an error).
    /// - Otherwise inserts the entry and returns `true`.
    pub fn insert(&mut self, name: Vec<u8>, value: Vec<u8>) -> bool {
        let sz = Self::entry_size(&name, &value);
        if sz > self.max_size {
            self.evict_to(0);
            return false;
        }
        let target = self.max_size - sz;
        self.evict_to(target);
        self.entries.push_front((name, value));
        self.current_size += sz;
        true
    }

    /// Updates the dynamic table maximum size (RFC 7541 §4.2), evicting oldest entries as needed.
    pub fn set_max_size(&mut self, new_max_size: usize) {
        self.max_size = new_max_size;
        self.evict_to(new_max_size);
    }

    /// Removes all entries from the dynamic table.
    pub fn clear(&mut self) {
        self.evict_to(0);
    }

    /// Looks up a 0-based entry in the dynamic table (`0` = newest / HPACK index 62).
    #[inline]
    pub fn get(&self, dynamic_index: usize) -> Option<(&[u8], &[u8])> {
        self.entries
            .get(dynamic_index)
            .map(|(n, v)| (n.as_slice(), v.as_slice()))
    }

    /// Looks up a 1-based HPACK index across the combined static (1..=61) + dynamic (62..) space.
    pub fn get_hpack(&self, index: usize) -> Option<(&[u8], &[u8])> {
        if index == 0 {
            return None;
        }
        if index <= STATIC_TABLE_LEN {
            let (n, v) = hpack_static_get(index as u8)?;
            return Some((n.as_bytes(), v.as_bytes()));
        }
        self.get(index - STATIC_TABLE_LEN - 1)
    }

    /// Searches static + dynamic tables for an exact `(name, value)` match, or else a `name`-only match.
    pub fn lookup(&self, name: &[u8], value: &[u8]) -> HpackTableMatch {
        let mut name_only: Option<usize> = None;

        if let (Ok(ns), Ok(vs)) = (core::str::from_utf8(name), core::str::from_utf8(value)) {
            match hpack_static_lookup(ns, vs) {
                HpackStaticMatch::Exact(idx) => return HpackTableMatch::Exact(idx as usize),
                HpackStaticMatch::NameOnly(idx) => name_only = Some(idx as usize),
                HpackStaticMatch::None => {}
            }
        }

        for (i, (en, ev)) in self.entries.iter().enumerate() {
            if en.as_slice() == name {
                let hpack_idx = STATIC_TABLE_LEN + 1 + i;
                if ev.as_slice() == value {
                    return HpackTableMatch::Exact(hpack_idx);
                }
                if name_only.is_none() {
                    name_only = Some(hpack_idx);
                }
            }
        }

        match name_only {
            Some(idx) => HpackTableMatch::NameOnly(idx),
            None => HpackTableMatch::None,
        }
    }

    /// Iterates over dynamic entries from newest (index 62) to oldest.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> {
        self.entries
            .iter()
            .map(|(n, v)| (n.as_slice(), v.as_slice()))
    }
}

// ============================================================================
// RFC 7541 Integer & String Primitives + Stateful Encoder / Decoder
// ============================================================================

fn encode_int(out: &mut Vec<u8>, prefix_bits: u8, prefix_mask: u8, value: usize) {
    let max_prefix = (1usize << prefix_bits) - 1;
    if value < max_prefix {
        out.push(prefix_mask | (value as u8));
        return;
    }
    out.push(prefix_mask | (max_prefix as u8));
    let mut rem = value - max_prefix;
    while rem >= 128 {
        out.push(((rem & 0x7f) as u8) | 0x80);
        rem >>= 7;
    }
    out.push(rem as u8);
}

fn decode_int(input: &[u8], pos: &mut usize, prefix_bits: u8) -> Result<usize, HpackError> {
    let first_byte = *input.get(*pos).ok_or(HpackError::Truncated)?;
    *pos += 1;
    let max_prefix = (1usize << prefix_bits) - 1;
    let first = (first_byte as usize) & max_prefix;
    if first < max_prefix {
        return Ok(first);
    }

    let mut value = max_prefix;
    let mut shift = 0u32;
    loop {
        let b = *input.get(*pos).ok_or(HpackError::Truncated)?;
        *pos += 1;
        if shift > 28 {
            return Err(HpackError::IntegerOverflow);
        }
        let add = ((b & 0x7f) as usize)
            .checked_shl(shift)
            .ok_or(HpackError::IntegerOverflow)?;
        value = value.checked_add(add).ok_or(HpackError::IntegerOverflow)?;
        if (b & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

fn encode_string(out: &mut Vec<u8>, bytes: &[u8], use_huffman: bool) {
    if use_huffman {
        let hlen = huffman_encoded_len(bytes);
        if hlen < bytes.len() {
            encode_int(out, 7, 0x80, hlen);
            huffman_encode_into(bytes, out);
            return;
        }
    }
    encode_int(out, 7, 0x00, bytes.len());
    out.extend_from_slice(bytes);
}

fn decode_string(input: &[u8], pos: &mut usize, max_len: usize) -> Result<Vec<u8>, HpackError> {
    let first = *input.get(*pos).ok_or(HpackError::Truncated)?;
    let is_huffman = (first & 0x80) != 0;
    let raw_len = decode_int(input, pos, 7)?;
    let end = pos.checked_add(raw_len).ok_or(HpackError::Truncated)?;
    let raw = input.get(*pos..end).ok_or(HpackError::Truncated)?;
    *pos = end;

    if is_huffman {
        let mut out = Vec::with_capacity(raw.len().saturating_mul(2).min(max_len));
        huffman_decode_into(raw, &mut out, max_len)?;
        Ok(out)
    } else {
        if raw.len() > max_len {
            return Err(HpackError::LimitExceeded);
        }
        Ok(raw.to_vec())
    }
}

/// Indexing policy for literal header fields encoded by [`HpackEncoder`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexingMode {
    /// RFC 7541 §6.2.1: Literal Header Field with Incremental Indexing (adds to dynamic table).
    Incremental,
    /// RFC 7541 §6.2.2: Literal Header Field without Indexing.
    WithoutIndexing,
    /// RFC 7541 §6.2.3: Literal Header Field Never Indexed (sensitive headers like `authorization`).
    NeverIndexed,
}

/// Stateful RFC 7541 HPACK Encoder with dynamic table & canonical Huffman compression.
#[derive(Clone, Debug)]
pub struct HpackEncoder {
    table: DynamicTable,
    use_huffman: bool,
    /// Pending dynamic table size update(s) to emit at the start of the next header block:
    /// `Some((min_size, final_size))` per RFC 7541 §4.2.
    pending_resize: Option<(usize, usize)>,
}

impl HpackEncoder {
    /// Creates a new encoder with the given initial dynamic table size and Huffman preference.
    pub fn new(max_table_size: usize, use_huffman: bool) -> Self {
        Self {
            table: DynamicTable::new(max_table_size),
            use_huffman,
            pending_resize: None,
        }
    }

    /// Creates a new encoder with RFC 7541 defaults (4096-byte dynamic table, Huffman enabled).
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_DYNAMIC_TABLE_SIZE, true)
    }

    /// Accesses the encoder's dynamic table.
    #[inline]
    pub fn dynamic_table(&self) -> &DynamicTable {
        &self.table
    }

    /// Schedules a dynamic table maximum size update (RFC 7541 §4.2 / §6.3).
    pub fn set_max_table_size(&mut self, new_max_size: usize) {
        self.table.set_max_size(new_max_size);
        self.pending_resize = match self.pending_resize {
            None => Some((new_max_size, new_max_size)),
            Some((min_seen, _)) => Some((min_seen.min(new_max_size), new_max_size)),
        };
    }

    fn flush_pending_resizes(&mut self, out: &mut Vec<u8>) {
        if let Some((min_size, final_size)) = self.pending_resize.take() {
            if min_size < final_size {
                encode_int(out, 5, 0x20, min_size);
            }
            encode_int(out, 5, 0x20, final_size);
        }
    }

    /// Encodes a single header field with explicit [`IndexingMode`].
    pub fn encode_field(
        &mut self,
        name: &[u8],
        value: &[u8],
        mode: IndexingMode,
        out: &mut Vec<u8>,
    ) {
        self.flush_pending_resizes(out);

        if mode != IndexingMode::NeverIndexed {
            match self.table.lookup(name, value) {
                HpackTableMatch::Exact(idx) => {
                    encode_int(out, 7, 0x80, idx);
                    return;
                }
                HpackTableMatch::NameOnly(idx) => {
                    let (prefix_bits, prefix_mask) = match mode {
                        IndexingMode::Incremental => (6, 0x40),
                        IndexingMode::WithoutIndexing => (4, 0x00),
                        IndexingMode::NeverIndexed => (4, 0x10),
                    };
                    encode_int(out, prefix_bits, prefix_mask, idx);
                    encode_string(out, value, self.use_huffman);
                    if mode == IndexingMode::Incremental {
                        self.table.insert(name.to_vec(), value.to_vec());
                    }
                    return;
                }
                HpackTableMatch::None => {}
            }
        }

        let (prefix_bits, prefix_mask) = match mode {
            IndexingMode::Incremental => (6, 0x40),
            IndexingMode::WithoutIndexing => (4, 0x00),
            IndexingMode::NeverIndexed => (4, 0x10),
        };
        if mode == IndexingMode::NeverIndexed {
            if let HpackTableMatch::Exact(idx) | HpackTableMatch::NameOnly(idx) =
                self.table.lookup(name, value)
            {
                encode_int(out, prefix_bits, prefix_mask, idx);
                encode_string(out, value, self.use_huffman);
                return;
            }
        }

        encode_int(out, prefix_bits, prefix_mask, 0);
        encode_string(out, name, self.use_huffman);
        encode_string(out, value, self.use_huffman);
        if mode == IndexingMode::Incremental {
            self.table.insert(name.to_vec(), value.to_vec());
        }
    }

    /// Encodes a slice of `(name, value)` byte headers using incremental indexing.
    pub fn encode_headers(&mut self, headers: &[(&[u8], &[u8])], out: &mut Vec<u8>) {
        self.flush_pending_resizes(out);
        for &(name, value) in headers {
            self.encode_field(name, value, IndexingMode::Incremental, out);
        }
    }
}

/// Stateful RFC 7541 HPACK Decoder with dynamic table & strict validation.
#[derive(Clone, Debug)]
pub struct HpackDecoder {
    table: DynamicTable,
    /// Upper bound negotiated via `SETTINGS_HEADER_TABLE_SIZE`.
    protocol_max_size: usize,
    /// Upper bound on total decoded header list size (`sum(name + value + 32)`).
    max_header_list_size: usize,
}

impl HpackDecoder {
    /// Creates a new decoder with the given `SETTINGS_HEADER_TABLE_SIZE` and header list limit.
    pub fn new(protocol_max_size: usize, max_header_list_size: usize) -> Self {
        Self {
            table: DynamicTable::new(protocol_max_size),
            protocol_max_size,
            max_header_list_size,
        }
    }

    /// Creates a decoder with RFC 7541 defaults (4096-byte table, 64 KiB header list limit).
    pub fn with_defaults() -> Self {
        Self::new(DEFAULT_DYNAMIC_TABLE_SIZE, 65_536)
    }

    /// Accesses the decoder's dynamic table.
    #[inline]
    pub fn dynamic_table(&self) -> &DynamicTable {
        &self.table
    }

    /// Updates `SETTINGS_HEADER_TABLE_SIZE` enforced on peer dynamic table size updates.
    pub fn set_protocol_max_size(&mut self, max_size: usize) {
        self.protocol_max_size = max_size;
        if self.table.max_size() > max_size {
            self.table.set_max_size(max_size);
        }
    }

    /// Decodes a complete RFC 7541 header block, updating the dynamic table in place.
    pub fn decode(&mut self, input: &[u8]) -> Result<Vec<(Vec<u8>, Vec<u8>)>, HpackError> {
        let mut headers = Vec::new();
        let mut pos = 0usize;
        let mut list_size = 0usize;
        let mut allow_size_update = true;

        while pos < input.len() {
            let first = input[pos];

            if (first & 0x80) != 0 {
                // Indexed Header Field Representation (§6.1)
                allow_size_update = false;
                let idx = decode_int(input, &mut pos, 7)?;
                let (name, value) = self
                    .table
                    .get_hpack(idx)
                    .ok_or(HpackError::InvalidIndex(idx))?;
                let entry_sz = DynamicTable::entry_size(name, value);
                list_size = list_size.saturating_add(entry_sz);
                if list_size > self.max_header_list_size {
                    return Err(HpackError::LimitExceeded);
                }
                headers.push((name.to_vec(), value.to_vec()));
            } else if (first & 0xe0) == 0x20 {
                // Dynamic Table Size Update (§6.3)
                if !allow_size_update {
                    return Err(HpackError::InvalidTableSizeUpdate(0));
                }
                let new_size = decode_int(input, &mut pos, 5)?;
                if new_size > self.protocol_max_size {
                    return Err(HpackError::InvalidTableSizeUpdate(new_size));
                }
                self.table.set_max_size(new_size);
            } else {
                // Literal Header Field (§6.2.1 / §6.2.2 / §6.2.3)
                allow_size_update = false;
                let (prefix_bits, incremental) = if (first & 0x40) != 0 {
                    (6u8, true)
                } else {
                    (4u8, false)
                };
                let name_idx = decode_int(input, &mut pos, prefix_bits)?;
                let name = if name_idx == 0 {
                    decode_string(input, &mut pos, self.max_header_list_size)?
                } else {
                    let (n, _) = self
                        .table
                        .get_hpack(name_idx)
                        .ok_or(HpackError::InvalidIndex(name_idx))?;
                    n.to_vec()
                };
                let value = decode_string(input, &mut pos, self.max_header_list_size)?;

                let entry_sz = DynamicTable::entry_size(&name, &value);
                list_size = list_size.saturating_add(entry_sz);
                if list_size > self.max_header_list_size {
                    return Err(HpackError::LimitExceeded);
                }

                if incremental {
                    self.table.insert(name.clone(), value.clone());
                }
                headers.push((name, value));
            }
        }

        Ok(headers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn from_hex(s: &str) -> Vec<u8> {
        let compact: alloc::string::String = s.split_whitespace().collect();
        assert_eq!(compact.len() % 2, 0);
        (0..compact.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&compact[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn rfc7541_appendix_c_huffman_vectors_encode_and_decode() {
        // RFC 7541 Appendix C.4.1: "www.example.com"
        let www_hex = from_hex("f1e3 c2e5 f23a 6ba0 ab90 f4ff");
        assert_eq!(huffman_encode(b"www.example.com"), www_hex);
        assert_eq!(huffman_decode(&www_hex).unwrap(), b"www.example.com");

        // RFC 7541 Appendix C.4.2: "no-cache"
        let nocache_hex = from_hex("a8eb 1064 9cbf");
        assert_eq!(huffman_encode(b"no-cache"), nocache_hex);
        assert_eq!(huffman_decode(&nocache_hex).unwrap(), b"no-cache");

        // RFC 7541 Appendix C.4.3: "custom-key" & "custom-value"
        let key_hex = from_hex("25a8 49e9 5ba9 7d7f");
        assert_eq!(huffman_encode(b"custom-key"), key_hex);
        assert_eq!(huffman_decode(&key_hex).unwrap(), b"custom-key");

        let val_hex = from_hex("25a8 49e9 5bb8 e8b4 bf");
        assert_eq!(huffman_encode(b"custom-value"), val_hex);
        assert_eq!(huffman_decode(&val_hex).unwrap(), b"custom-value");
    }

    #[test]
    fn huffman_roundtrips_all_256_octets_and_empty() {
        assert_eq!(huffman_encode(b""), Vec::<u8>::new());
        assert_eq!(huffman_decode(b"").unwrap(), Vec::<u8>::new());

        let all_bytes: Vec<u8> = (0..=255u8).collect();
        let encoded = huffman_encode(&all_bytes);
        let decoded = huffman_decode(&encoded).unwrap();
        assert_eq!(decoded, all_bytes);
    }

    #[test]
    fn huffman_rejects_invalid_eos_padding_and_eos_symbol_without_panicking() {
        // Non-ones padding: '0' is 00000 (5 bits), followed by 000 (invalid zero padding).
        assert_eq!(
            huffman_decode(&[0x00]),
            Err(HpackError::HuffmanInvalidPadding)
        );
        // '0' (00000) followed by 110 (not all-ones EOS prefix).
        assert_eq!(
            huffman_decode(&[0x06]),
            Err(HpackError::HuffmanInvalidPadding)
        );
        // '0' (00000) followed by 111 (valid 3-bit EOS padding).
        assert_eq!(huffman_decode(&[0x07]).unwrap(), b"0");

        // Padding strictly longer than 7 bits (8 ones).
        assert_eq!(
            huffman_decode(&[0xff]),
            Err(HpackError::HuffmanInvalidPadding)
        );
        // Valid "no-cache" followed by an extra 0xff byte (8+ bits of padding).
        let mut overpadded = huffman_encode(b"no-cache");
        overpadded.push(0xff);
        assert_eq!(
            huffman_decode(&overpadded),
            Err(HpackError::HuffmanInvalidPadding)
        );

        // Explicit 30-bit EOS symbol (0x3fffffff) inside stream.
        assert_eq!(
            huffman_decode(&[0xff, 0xff, 0xff, 0xff]),
            Err(HpackError::HuffmanEosInData)
        );

        // Truncated multi-byte sequence.
        assert_eq!(
            huffman_decode(&[0xfe]),
            Err(HpackError::HuffmanInvalidPadding)
        );
    }

    #[test]
    fn dynamic_table_fifo_eviction_accounting_and_resize() {
        // Entry size = name.len() + value.len() + 32.
        // ("a", "1") => 1 + 1 + 32 = 34 bytes.
        let mut table = DynamicTable::new(100);
        assert_eq!(DynamicTable::entry_size(b"a", b"1"), 34);

        assert!(table.insert(b"a".to_vec(), b"1".to_vec()));
        assert!(table.insert(b"b".to_vec(), b"2".to_vec()));
        assert_eq!(table.len(), 2);
        assert_eq!(table.current_size(), 68);
        assert_eq!(table.get(0), Some((&b"b"[..], &b"2"[..])));
        assert_eq!(table.get(1), Some((&b"a"[..], &b"1"[..])));
        assert_eq!(table.get_hpack(62), Some((&b"b"[..], &b"2"[..])));
        assert_eq!(table.get_hpack(63), Some((&b"a"[..], &b"1"[..])));

        // Adding ("c", "3") = 34 bytes -> 68 + 34 = 102 > 100 -> evicts oldest ("a", "1").
        assert!(table.insert(b"c".to_vec(), b"3".to_vec()));
        assert_eq!(table.len(), 2);
        assert_eq!(table.current_size(), 68);
        assert_eq!(table.evictions(), 1);
        assert_eq!(table.get(0), Some((&b"c"[..], &b"3"[..])));
        assert_eq!(table.get(1), Some((&b"b"[..], &b"2"[..])));

        // Dynamic table resize down to 40 bytes -> evicts ("b", "2"), keeps ("c", "3").
        table.set_max_size(40);
        assert_eq!(table.len(), 1);
        assert_eq!(table.current_size(), 34);
        assert_eq!(table.evictions(), 2);
        assert_eq!(table.get(0), Some((&b"c"[..], &b"3"[..])));

        // RFC 7541 §4.4: inserting an entry larger than max_size empties the table without error.
        assert!(!table.insert(b"oversized-name".to_vec(), b"oversized-value".to_vec()));
        assert!(table.is_empty());
        assert_eq!(table.current_size(), 0);
        assert_eq!(table.evictions(), 3);
    }

    #[test]
    fn stateful_hpack_encoder_decoder_roundtrip_with_dynamic_resize() {
        let mut enc = HpackEncoder::new(256, true);
        let mut dec = HpackDecoder::new(256, 65_536);

        let req1: &[(&[u8], &[u8])] = &[
            (b":method", b"GET"),
            (b":scheme", b"https"),
            (b":path", b"/api/v1/feed"),
            (b":authority", b"www.example.com"),
            (b"cache-control", b"no-cache"),
            (b"custom-key", b"custom-value"),
        ];
        let mut block1 = Vec::new();
        enc.encode_headers(req1, &mut block1);
        let decoded1 = dec.decode(&block1).unwrap();
        assert_eq!(
            decoded1,
            req1.iter()
                .map(|(k, v)| (k.to_vec(), v.to_vec()))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            enc.dynamic_table().current_size(),
            dec.dynamic_table().current_size()
        );

        // Second request reuses dynamic table entries (much smaller wire block).
        let mut block2 = Vec::new();
        enc.encode_headers(req1, &mut block2);
        assert!(block2.len() < block1.len());
        assert_eq!(dec.decode(&block2).unwrap(), decoded1);

        // Resize dynamic table down to 128 bytes and verify wire size update synchronizes tables.
        enc.set_max_table_size(128);
        let mut block3 = Vec::new();
        enc.encode_headers(
            &[(b":method", b"POST"), (b"x-session", b"abc123")],
            &mut block3,
        );
        let decoded3 = dec.decode(&block3).unwrap();
        assert_eq!(
            decoded3,
            vec![
                (b":method".to_vec(), b"POST".to_vec()),
                (b"x-session".to_vec(), b"abc123".to_vec()),
            ]
        );
        assert_eq!(dec.dynamic_table().max_size(), 128);
        assert!(dec.dynamic_table().current_size() <= 128);

        // Size update exceeding SETTINGS_HEADER_TABLE_SIZE must fail.
        assert_eq!(
            dec.decode(&[0x3f, 0xe2, 0x1f]),
            Err(HpackError::InvalidTableSizeUpdate(4097))
        );
    }

    #[test]
    fn rfc7541_c4_wire_blocks_decode_identically() {
        let mut dec = HpackDecoder::new(4096, 65_536);

        let h1 = dec
            .decode(&from_hex("8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff"))
            .unwrap();
        assert_eq!(h1[3], (b":authority".to_vec(), b"www.example.com".to_vec()));
        assert_eq!(dec.dynamic_table().current_size(), 57);

        let h2 = dec
            .decode(&from_hex("8286 84be 5886 a8eb 1064 9cbf"))
            .unwrap();
        assert_eq!(h2[3], (b":authority".to_vec(), b"www.example.com".to_vec()));
        assert_eq!(h2[4], (b"cache-control".to_vec(), b"no-cache".to_vec()));
        assert_eq!(dec.dynamic_table().current_size(), 110);

        let h3 = dec
            .decode(&from_hex(
                "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
            ))
            .unwrap();
        assert_eq!(h3[4], (b"custom-key".to_vec(), b"custom-value".to_vec()));
        assert_eq!(dec.dynamic_table().current_size(), 164);
    }
}
