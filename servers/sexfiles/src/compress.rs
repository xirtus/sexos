// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` LZ4-lite block compressor and decompressor for `sexfiles`.
//!
//! Design properties:
//! - Bounded fixed-size stack hash table (`HASH_TABLE_SIZE = 1024`, 4 KiB) with
//!   zero recursion and zero panics on arbitrary or malformed inputs.
//! - Automatic incompressible-block bypass: when compressed output does not beat
//!   the configured compression ratio threshold (or is `>= input.len()`), the
//!   block is emitted with `FLAG_RAW` so random or already-compressed media
//!   pays zero payload expansion overhead.
//! - Strict bounds checking on decompression against both the declared
//!   uncompressed length in the header and the caller's `max_out_len` ceiling.
//!
//! Wire format:
//! ```text
//! +----------+----------------------+--------------------------------+
//! | flags:u8 | orig_len:u32 (LE)    | payload (raw or LZ4-lite)      |
//! +----------+----------------------+--------------------------------+
//! ```
//! `flags` high nibble is `0xA0` (`HEADER_MAGIC`); low nibble is `0x00`
//! (`FLAG_RAW`) or `0x01` (`FLAG_LZ4_LITE`).

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Fixed 5-byte block header: 1-byte flags + 4-byte LE uncompressed length.
pub const HEADER_LEN: usize = 5;

const HEADER_MAGIC_MASK: u8 = 0xF0;
const HEADER_MAGIC: u8 = 0xA0;
const HEADER_MODE_MASK: u8 = 0x0F;

/// Mode nibble for verbatim raw-stored (incompressible bypass) blocks.
pub const FLAG_RAW: u8 = 0x00;
/// Mode nibble for LZ4-lite compressed blocks.
pub const FLAG_LZ4_LITE: u8 = 0x01;

const HASH_LOG: usize = 10;
/// Bounded hash table entry count (1024 × `u32` = 4 KiB stack footprint).
pub const HASH_TABLE_SIZE: usize = 1 << HASH_LOG;
const EMPTY_SLOT: u32 = u32::MAX;

const MIN_MATCH: usize = 4;
const MAX_OFFSET: usize = u16::MAX as usize;
const LAST_LITERALS: usize = 5;
const MFLIMIT: usize = 12;

/// Default maximum compressed-to-raw ratio in permille (950 = 95.0%).
/// Blocks that do not save at least 5% automatically fall back to `FLAG_RAW`.
pub const DEFAULT_MAX_RATIO_PERMILLE: u16 = 950;

/// Storage mode selected for an encoded block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockMode {
    /// Stored verbatim without expansion (incompressible bypass).
    Raw,
    /// Compressed with LZ4-lite token stream.
    Lz4Lite,
}

/// Configuration for block compression and incompressible bypass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompressConfig {
    /// Maximum allowed ratio of compressed payload length to input length,
    /// expressed in permille (`1..=1000`). If `compressed * 1000 > input * max_ratio_permille`
    /// or `compressed >= input`, the block is stored raw.
    pub max_ratio_permille: u16,
}

impl Default for CompressConfig {
    fn default() -> Self {
        Self {
            max_ratio_permille: DEFAULT_MAX_RATIO_PERMILLE,
        }
    }
}

/// Errors returned by compression and decompression routines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressError {
    /// Input is too large to encode in the 32-bit length header.
    InputTooLarge,
    /// Caller-supplied output buffer is too small.
    OutputTooSmall,
    /// Encoded block is shorter than `HEADER_LEN` or truncated mid-stream.
    TruncatedInput,
    /// Header magic or mode flags are invalid.
    InvalidHeader,
    /// Declared uncompressed length exceeds caller's `max_out_len`.
    ExceedsMaxOutLen,
    /// Back-reference offset is zero or points before the start of output.
    InvalidOffset,
    /// Token literal or match length overflows or exceeds declared output size.
    OutputOverflow,
    /// Decompressed byte count does not match the header's declared length.
    LengthMismatch,
}

/// Computes the exact worst-case encoded size for `input_len` bytes.
/// Because incompressible blocks bypass to `FLAG_RAW`, the encoded output never
/// exceeds `HEADER_LEN + input_len`.
#[inline]
pub const fn max_encoded_len(input_len: usize) -> Option<usize> {
    input_len.checked_add(HEADER_LEN)
}

/// Inspects the header of an encoded block and returns `(BlockMode, orig_len)`.
pub fn parse_header(encoded: &[u8]) -> Result<(BlockMode, usize), CompressError> {
    if encoded.len() < HEADER_LEN {
        return Err(CompressError::TruncatedInput);
    }
    let flags = encoded[0];
    if (flags & HEADER_MAGIC_MASK) != HEADER_MAGIC {
        return Err(CompressError::InvalidHeader);
    }
    let mode = match flags & HEADER_MODE_MASK {
        FLAG_RAW => BlockMode::Raw,
        FLAG_LZ4_LITE => BlockMode::Lz4Lite,
        _ => return Err(CompressError::InvalidHeader),
    };
    let orig_len = u32::from_le_bytes([encoded[1], encoded[2], encoded[3], encoded[4]]) as usize;
    Ok((mode, orig_len))
}

/// Returns `true` if the encoded block used the raw incompressible bypass.
pub fn is_raw_block(encoded: &[u8]) -> Result<bool, CompressError> {
    let (mode, _) = parse_header(encoded)?;
    Ok(mode == BlockMode::Raw)
}

/// Returns the declared uncompressed length from an encoded block's header.
pub fn declared_uncompressed_len(encoded: &[u8]) -> Result<usize, CompressError> {
    let (_, orig_len) = parse_header(encoded)?;
    Ok(orig_len)
}

#[inline]
fn read_u32_le(src: &[u8], pos: usize) -> u32 {
    u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]])
}

#[inline]
fn hash4(val: u32) -> usize {
    (val.wrapping_mul(2_654_435_761u32) >> (32 - HASH_LOG)) as usize
}

/// Emits an LZ4-style extended length (`>= 15`) into `out`, advancing `*out_pos`.
/// Returns `false` if `out` does not have enough capacity.
#[inline]
fn write_extra_len(mut rem: usize, out: &mut [u8], out_pos: &mut usize) -> bool {
    while rem >= 255 {
        if *out_pos >= out.len() {
            return false;
        }
        out[*out_pos] = 255;
        *out_pos += 1;
        rem -= 255;
    }
    if *out_pos >= out.len() {
        return false;
    }
    out[*out_pos] = rem as u8;
    *out_pos += 1;
    true
}

/// Attempts LZ4-lite compression into `payload_out`, stopping immediately if the
/// output would exceed `limit` bytes. Returns `Some(written)` on success or
/// `None` if incompressible / exceeds `limit`.
fn compress_lz4_payload(src: &[u8], payload_out: &mut [u8], limit: usize) -> Option<usize> {
    let src_len = src.len();
    if src_len < MFLIMIT || limit == 0 {
        return None;
    }
    let out_cap = payload_out.len().min(limit);
    let out = &mut payload_out[..out_cap];

    let mut table = [EMPTY_SLOT; HASH_TABLE_SIZE];
    let mut anchor: usize = 0;
    let mut op: usize = 0;

    let mf_limit = src_len - MFLIMIT;
    let match_limit = src_len - LAST_LITERALS;

    // Seed hash table at position 0 and start searching from position 1.
    table[hash4(read_u32_le(src, 0))] = 0;
    let mut ip: usize = 1;

    while ip <= mf_limit {
        let mut step: usize = 1;
        let mut search_misses: usize = 1 << 6;

        loop {
            if ip > mf_limit {
                break;
            }
            let h = hash4(read_u32_le(src, ip));
            let candidate = table[h];
            table[h] = ip as u32;

            if candidate != EMPTY_SLOT {
                let c = candidate as usize;
                let dist = ip - c;
                if dist > 0 && dist <= MAX_OFFSET && read_u32_le(src, c) == read_u32_le(src, ip) {
                    let match_pos = c;
                    // Found a 4-byte match. Emit sequence.
                    let lit_len = ip - anchor;
                    if op >= out.len() {
                        return None;
                    }
                    let token_pos = op;
                    op += 1;

                    let lit_nibble = if lit_len >= 15 {
                        if !write_extra_len(lit_len - 15, out, &mut op) {
                            return None;
                        }
                        15u8
                    } else {
                        lit_len as u8
                    };

                    if op.checked_add(lit_len)? > out.len() {
                        return None;
                    }
                    out[op..op + lit_len].copy_from_slice(&src[anchor..anchor + lit_len]);
                    op += lit_len;

                    // Write 16-bit LE offset.
                    if op.checked_add(2)? > out.len() {
                        return None;
                    }
                    let off_le = (dist as u16).to_le_bytes();
                    out[op] = off_le[0];
                    out[op + 1] = off_le[1];
                    op += 2;

                    // Extend match greedily up to `match_limit`.
                    let mut mlen = MIN_MATCH;
                    while ip + mlen < match_limit && src[match_pos + mlen] == src[ip + mlen] {
                        mlen += 1;
                    }

                    let match_code = mlen - MIN_MATCH;
                    let match_nibble = if match_code >= 15 {
                        if !write_extra_len(match_code - 15, out, &mut op) {
                            return None;
                        }
                        15u8
                    } else {
                        match_code as u8
                    };

                    out[token_pos] = (lit_nibble << 4) | match_nibble;

                    ip += mlen;
                    anchor = ip;

                    // Update hash table for the position right before the new anchor.
                    if ip <= mf_limit && ip >= 2 {
                        table[hash4(read_u32_le(src, ip - 2))] = (ip - 2) as u32;
                    }
                    break;
                }
            }

            // Adaptive skip on incompressible runs to stay fast.
            ip += step;
            search_misses += 1;
            step = search_misses >> 6;
        }
    }

    // Emit trailing literals (no match).
    let last_lit = src_len - anchor;
    if op >= out.len() {
        return None;
    }
    let token_pos = op;
    op += 1;
    let lit_nibble = if last_lit >= 15 {
        if !write_extra_len(last_lit - 15, out, &mut op) {
            return None;
        }
        15u8
    } else {
        last_lit as u8
    };
    out[token_pos] = lit_nibble << 4;

    if op.checked_add(last_lit)? > out.len() {
        return None;
    }
    out[op..op + last_lit].copy_from_slice(&src[anchor..src_len]);
    op += last_lit;

    Some(op)
}

/// Computes the maximum acceptable compressed payload length under `cfg`.
/// Always strictly less than `input_len` so compressed output never expands.
#[inline]
fn payload_budget(input_len: usize, cfg: CompressConfig) -> usize {
    if input_len <= 1 {
        return 0;
    }
    let permille = cfg.max_ratio_permille.clamp(1, 1000) as u64;
    let scaled = ((input_len as u64).saturating_mul(permille) / 1000) as usize;
    scaled.min(input_len - 1)
}

/// Compresses `input` into caller-supplied `out` using `cfg`.
///
/// If LZ4-lite cannot shrink the payload within the configured ratio budget,
/// writes a `FLAG_RAW` header followed by verbatim `input` bytes.
/// `out` must have at least `HEADER_LEN + input.len()` bytes.
pub fn compress_into(
    input: &[u8],
    out: &mut [u8],
    cfg: CompressConfig,
) -> Result<usize, CompressError> {
    if input.len() > u32::MAX as usize {
        return Err(CompressError::InputTooLarge);
    }
    let needed = max_encoded_len(input.len()).ok_or(CompressError::InputTooLarge)?;
    if out.len() < needed {
        return Err(CompressError::OutputTooSmall);
    }

    let orig_le = (input.len() as u32).to_le_bytes();
    out[1..5].copy_from_slice(&orig_le);

    let budget = payload_budget(input.len(), cfg);
    if budget > 0 {
        if let Some(payload_len) = compress_lz4_payload(input, &mut out[HEADER_LEN..], budget) {
            out[0] = HEADER_MAGIC | FLAG_LZ4_LITE;
            return Ok(HEADER_LEN + payload_len);
        }
    }

    // Incompressible bypass: store verbatim payload.
    out[0] = HEADER_MAGIC | FLAG_RAW;
    out[HEADER_LEN..HEADER_LEN + input.len()].copy_from_slice(input);
    Ok(HEADER_LEN + input.len())
}

/// Compresses `input` into a freshly allocated `Vec<u8>` using default settings.
pub fn compress_block(input: &[u8]) -> Result<Vec<u8>, CompressError> {
    compress_block_with_config(input, CompressConfig::default())
}

/// Compresses `input` into a freshly allocated `Vec<u8>` using `cfg`.
pub fn compress_block_with_config(
    input: &[u8],
    cfg: CompressConfig,
) -> Result<Vec<u8>, CompressError> {
    let cap = max_encoded_len(input.len()).ok_or(CompressError::InputTooLarge)?;
    let mut out = vec![0u8; cap];
    let written = compress_into(input, &mut out, cfg)?;
    out.truncate(written);
    Ok(out)
}

/// Reads an LZ4 extended length byte sequence with overflow and bounds checks.
#[inline]
fn read_extra_len(
    payload: &[u8],
    ip: &mut usize,
    base: usize,
    limit: usize,
) -> Result<usize, CompressError> {
    let mut total = base;
    loop {
        if *ip >= payload.len() {
            return Err(CompressError::TruncatedInput);
        }
        let b = payload[*ip] as usize;
        *ip += 1;
        total = total.checked_add(b).ok_or(CompressError::OutputOverflow)?;
        if total > limit {
            return Err(CompressError::OutputOverflow);
        }
        if b != 255 {
            return Ok(total);
        }
    }
}

/// Decompresses `encoded` into `out`, enforcing `max_out_len` strictly.
/// Returns the number of uncompressed bytes written.
pub fn decompress_into(
    encoded: &[u8],
    out: &mut [u8],
    max_out_len: usize,
) -> Result<usize, CompressError> {
    let (mode, orig_len) = parse_header(encoded)?;
    if orig_len > max_out_len {
        return Err(CompressError::ExceedsMaxOutLen);
    }
    if out.len() < orig_len {
        return Err(CompressError::OutputTooSmall);
    }

    let payload = &encoded[HEADER_LEN..];
    match mode {
        BlockMode::Raw => {
            if payload.len() < orig_len {
                return Err(CompressError::TruncatedInput);
            }
            if payload.len() != orig_len {
                return Err(CompressError::LengthMismatch);
            }
            out[..orig_len].copy_from_slice(payload);
            Ok(orig_len)
        }
        BlockMode::Lz4Lite => {
            let mut ip: usize = 0;
            let mut op: usize = 0;

            while ip < payload.len() {
                let token = payload[ip];
                ip += 1;

                // 1. Literals
                let mut lit_len = (token >> 4) as usize;
                if lit_len == 15 {
                    lit_len = read_extra_len(payload, &mut ip, 15, orig_len - op)?;
                }
                if lit_len > payload.len() - ip {
                    return Err(CompressError::TruncatedInput);
                }
                let next_op = op.checked_add(lit_len).ok_or(CompressError::OutputOverflow)?;
                if next_op > orig_len {
                    return Err(CompressError::OutputOverflow);
                }
                out[op..next_op].copy_from_slice(&payload[ip..ip + lit_len]);
                ip += lit_len;
                op = next_op;

                // End of block: last sequence has no match.
                if ip == payload.len() {
                    break;
                }

                // 2. Match offset (2 bytes LE)
                if payload.len() - ip < 2 {
                    return Err(CompressError::TruncatedInput);
                }
                let offset = u16::from_le_bytes([payload[ip], payload[ip + 1]]) as usize;
                ip += 2;
                if offset == 0 || offset > op {
                    return Err(CompressError::InvalidOffset);
                }

                // 3. Match length
                let mut match_len = ((token & 0x0F) as usize) + MIN_MATCH;
                if (token & 0x0F) == 15 {
                    match_len = read_extra_len(payload, &mut ip, match_len, orig_len - op)?;
                }
                let next_op = op
                    .checked_add(match_len)
                    .ok_or(CompressError::OutputOverflow)?;
                if next_op > orig_len {
                    return Err(CompressError::OutputOverflow);
                }

                // Byte-by-byte copy preserves overlapping RLE matches safely.
                let mut src_idx = op - offset;
                let mut dst_idx = op;
                while dst_idx < next_op {
                    out[dst_idx] = out[src_idx];
                    src_idx += 1;
                    dst_idx += 1;
                }
                op = next_op;
            }

            if op != orig_len {
                return Err(CompressError::LengthMismatch);
            }
            Ok(op)
        }
    }
}

/// Decompresses `encoded` into a freshly allocated `Vec<u8>`, enforcing `max_out_len`.
pub fn decompress_block(encoded: &[u8], max_out_len: usize) -> Result<Vec<u8>, CompressError> {
    let (_, orig_len) = parse_header(encoded)?;
    if orig_len > max_out_len {
        return Err(CompressError::ExceedsMaxOutLen);
    }
    let mut out = vec![0u8; orig_len];
    let written = decompress_into(encoded, &mut out, max_out_len)?;
    out.truncate(written);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lcg_incompressible(len: usize, mut seed: u64) -> Vec<u8> {
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            buf.push((seed >> 33) as u8);
        }
        buf
    }

    #[test]
    fn round_trip_repetitive_4k_block_compresses_well() {
        let mut src = Vec::with_capacity(4096);
        for i in 0..256 {
            src.extend_from_slice(b"SexFiles-LZ4-EXT");
            if i % 16 == 0 {
                src.push(i as u8);
            }
        }
        let encoded = compress_block(&src).expect("compress");
        assert!(!is_raw_block(&encoded).unwrap(), "expected LZ4-lite mode");
        assert!(
            encoded.len() < src.len() / 4,
            "expected >4x compression, got {} vs {}",
            encoded.len(),
            src.len()
        );
        let decoded = decompress_block(&encoded, 65536).expect("decompress");
        assert_eq!(decoded, src);
    }

    #[test]
    fn round_trip_overlapping_rle_and_long_matches() {
        // All-zero 16 KiB extent exercises long match lengths (>255) and offset == 1 overlap.
        let src = vec![0x5Au8; 16 * 1024];
        let encoded = compress_block(&src).expect("compress");
        assert!(!is_raw_block(&encoded).unwrap());
        assert!(encoded.len() < 128, "expected tiny RLE output, got {}", encoded.len());
        let decoded = decompress_block(&encoded, 16 * 1024).expect("decompress");
        assert_eq!(decoded, src);
    }

    #[test]
    fn round_trip_empty_and_tiny_inputs() {
        for len in 0..=20 {
            let src: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let encoded = compress_block(&src).expect("compress");
            assert_eq!(declared_uncompressed_len(&encoded).unwrap(), len);
            let decoded = decompress_block(&encoded, 64).expect("decompress");
            assert_eq!(decoded, src);
        }
    }

    #[test]
    fn incompressible_random_block_uses_raw_bypass_with_zero_payload_expansion() {
        let random = lcg_incompressible(4096, 0xCAFE_BABE_DEAD_BEEF);
        let encoded = compress_block(&random).expect("compress");
        assert!(is_raw_block(&encoded).unwrap(), "random data must bypass to RAW");
        assert_eq!(
            encoded.len(),
            HEADER_LEN + random.len(),
            "raw bypass must add zero payload expansion"
        );
        let decoded = decompress_block(&encoded, 4096).expect("decompress");
        assert_eq!(decoded, random);
    }

    #[test]
    fn decompress_enforces_max_out_len_strictly() {
        let src = vec![0x42u8; 4096];
        let encoded = compress_block(&src).expect("compress");
        assert_eq!(
            decompress_block(&encoded, 4095),
            Err(CompressError::ExceedsMaxOutLen)
        );
        assert_eq!(decompress_block(&encoded, 4096).unwrap().len(), 4096);
    }

    #[test]
    fn rejects_truncated_and_corrupted_streams_without_panic() {
        // Too short for header.
        assert_eq!(decompress_block(&[], 1024), Err(CompressError::TruncatedInput));
        assert_eq!(
            decompress_block(&[0xA0, 1, 0, 0], 1024),
            Err(CompressError::TruncatedInput)
        );

        // Bad magic & bad mode.
        assert_eq!(
            decompress_block(&[0x00, 0, 0, 0, 0], 1024),
            Err(CompressError::InvalidHeader)
        );
        assert_eq!(
            decompress_block(&[0xA2, 0, 0, 0, 0], 1024),
            Err(CompressError::InvalidHeader)
        );

        // Raw block truncated or with trailing garbage.
        assert_eq!(
            decompress_block(&[HEADER_MAGIC | FLAG_RAW, 4, 0, 0, 0, 1, 2], 1024),
            Err(CompressError::TruncatedInput)
        );
        assert_eq!(
            decompress_block(&[HEADER_MAGIC | FLAG_RAW, 2, 0, 0, 0, 1, 2, 3], 1024),
            Err(CompressError::LengthMismatch)
        );

        // Truncated LZ4-lite stream at every prefix length.
        let src = b"ABCD_ABCD_ABCD_ABCD_ABCD_ABCD_ABCD_ABCD_1234567890".to_vec();
        let encoded = compress_block(&src).unwrap();
        assert!(!is_raw_block(&encoded).unwrap());
        for cut in 0..encoded.len() {
            let res = decompress_block(&encoded[..cut], 1024);
            assert!(res.is_err(), "truncated prefix of len {cut} must fail");
        }

        // Zero match offset.
        let zero_off = [
            HEADER_MAGIC | FLAG_LZ4_LITE,
            8, 0, 0, 0,    // orig_len = 8
            0x40,          // 4 literals, match_len = 4
            b'a', b'b', b'c', b'd',
            0x00, 0x00,    // invalid offset = 0
        ];
        assert_eq!(
            decompress_block(&zero_off, 1024),
            Err(CompressError::InvalidOffset)
        );

        // Out-of-bounds match offset (> current output pos).
        let oob_off = [
            HEADER_MAGIC | FLAG_LZ4_LITE,
            8, 0, 0, 0,
            0x40,
            b'a', b'b', b'c', b'd',
            0x05, 0x00,    // offset 5 > op 4
        ];
        assert_eq!(
            decompress_block(&oob_off, 1024),
            Err(CompressError::InvalidOffset)
        );

        // Match overflow past declared orig_len.
        let overflow_match = [
            HEADER_MAGIC | FLAG_LZ4_LITE,
            6, 0, 0, 0,    // orig_len = 6
            0x40,          // 4 literals + 4 match = 8 > 6
            b'a', b'b', b'c', b'd',
            0x04, 0x00,
        ];
        assert_eq!(
            decompress_block(&overflow_match, 1024),
            Err(CompressError::OutputOverflow)
        );
    }

    #[test]
    fn compress_into_rejects_undersized_output_buffer() {
        let src = b"hello world";
        let mut small = [0u8; HEADER_LEN + 5];
        assert_eq!(
            compress_into(src, &mut small, CompressConfig::default()),
            Err(CompressError::OutputTooSmall)
        );
    }

    #[test]
    fn round_trip_long_literal_run_followed_by_compressible_tail() {
        let mut src = lcg_incompressible(320, 0x1234_5678_9ABC_DEF0);
        src.extend_from_slice(&vec![0xCCu8; 2048]);
        let encoded = compress_block(&src).expect("compress");
        assert!(!is_raw_block(&encoded).unwrap(), "mixed block should compress");
        let decoded = decompress_block(&encoded, 4096).expect("decompress");
        assert_eq!(decoded, src);
    }

    #[test]
    fn malformed_corrupted_streams_never_panic() {
        let src = b"SexFiles-extent-data-repeated-SexFiles-extent-data-repeated-12345678".to_vec();
        let encoded = compress_block(&src).unwrap();
        // Flip every byte with multiple masks and verify decompress_block never panics.
        for pos in 0..encoded.len() {
            for mask in [0x01u8, 0x0F, 0x80, 0xFF] {
                let mut mutated = encoded.clone();
                mutated[pos] ^= mask;
                let _ = decompress_block(&mutated, 4096);
            }
        }
    }
}
