// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork binary delta patcher for verified `hotswap` artifact updates.
//!
//! Pure `#![no_std]` + `alloc` module implementing:
//! - Standard FIPS 180-4 SHA-256 (`sha256`) with zero external crate dependencies.
//! - Compact binary delta format (`SXDP` header + `Copy` / `Add` / `Insert` op stream)
//!   with LEB128 varint encoding.
//! - Exact pre-image (`source_sha256`) and post-image (`target_sha256`) verification
//!   plus strict target-size bounds before committing a `hotswap` artifact.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Binary delta header magic (`SXDP` = SexOS Delta Patch).
pub const DELTA_MAGIC: [u8; 4] = *b"SXDP";

/// Current wire format version.
pub const DELTA_FORMAT_VERSION: u16 = 1;

/// Fixed byte length of the serialized `DeltaHeader`:
/// 4 (magic) + 2 (version) + 32 (source_sha256) + 32 (target_sha256) + 8 (source_size) + 8 (target_size) = 86 bytes.
pub const DELTA_HEADER_BYTES: usize = 86;

/// Default maximum reconstructed `hotswap` artifact size (64 MiB).
pub const DEFAULT_MAX_TARGET_BYTES: usize = 64 * 1024 * 1024;

/// Minimum exact match length to emit a `Copy` op.
const MIN_COPY_LEN: usize = 8;

/// Hash table slot count (power of two) for fast source anchor indexing.
const HASH_TABLE_BITS: usize = 13;
const HASH_TABLE_SIZE: usize = 1 << HASH_TABLE_BITS;
const HASH_TABLE_MASK: usize = HASH_TABLE_SIZE - 1;

const OP_TAG_COPY: u8 = 0x01;
const OP_TAG_ADD: u8 = 0x02;
const OP_TAG_INSERT: u8 = 0x03;

/// Errors returned while decoding or applying a `DeltaPatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaError {
    /// Header did not start with `SXDP`.
    InvalidMagic,
    /// Unsupported wire format version.
    UnsupportedVersion(u16),
    /// Encoded buffer shorter than the fixed header.
    TruncatedHeader,
    /// Encoded op stream ended unexpectedly or contained an invalid varint.
    TruncatedOpStream,
    /// Encountered an unrecognized operation tag byte.
    UnknownOpTag(u8),
    /// Source binary SHA-256 did not match `header.source_sha256`.
    SourceHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    /// Source binary byte length did not match `header.source_size`.
    SourceSizeMismatch { expected: u64, actual: usize },
    /// Reconstructed target binary SHA-256 did not match `header.target_sha256`.
    TargetHashMismatch {
        expected: [u8; 32],
        actual: [u8; 32],
    },
    /// A `Copy` or `Add` op referenced bytes outside the source image.
    SourceOutOfBounds {
        offset: usize,
        len: usize,
        source_len: usize,
    },
    /// Header or op stream attempted to produce more bytes than `max_target_bytes`.
    TargetSizeExceeded { max_allowed: usize, requested: u64 },
    /// Reconstructed output length did not exactly match `header.target_size`.
    TargetSizeMismatch { expected: usize, actual: usize },
    /// Arithmetic overflow while computing offsets or lengths.
    Overflow,
}

impl fmt::Display for DeltaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMagic => f.write_str("invalid SXDP delta magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported SXDP delta version {}", v),
            Self::TruncatedHeader => f.write_str("truncated SXDP delta header"),
            Self::TruncatedOpStream => f.write_str("truncated SXDP delta op stream"),
            Self::UnknownOpTag(tag) => write!(f, "unknown SXDP op tag 0x{:02x}", tag),
            Self::SourceHashMismatch { .. } => f.write_str("source binary SHA-256 mismatch"),
            Self::SourceSizeMismatch { expected, actual } => {
                write!(f, "source size mismatch: expected {}, got {}", expected, actual)
            }
            Self::TargetHashMismatch { .. } => f.write_str("target binary SHA-256 mismatch"),
            Self::SourceOutOfBounds {
                offset,
                len,
                source_len,
            } => write!(
                f,
                "delta op out of source bounds: {}..{} (source len {})",
                offset,
                offset.saturating_add(*len),
                source_len
            ),
            Self::TargetSizeExceeded {
                max_allowed,
                requested,
            } => write!(
                f,
                "target size {} exceeds strict hotswap bound {}",
                requested, max_allowed
            ),
            Self::TargetSizeMismatch { expected, actual } => {
                write!(f, "target size mismatch: expected {}, got {}", expected, actual)
            }
            Self::Overflow => f.write_str("integer overflow in delta patch"),
        }
    }
}

/// Fixed header describing the pre-image and post-image of a `DeltaPatch`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeltaHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub source_sha256: [u8; 32],
    pub target_sha256: [u8; 32],
    pub source_size: u64,
    pub target_size: u64,
}

impl DeltaHeader {
    /// Serializes the header in canonical little-endian byte order.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.magic);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.source_sha256);
        out.extend_from_slice(&self.target_sha256);
        out.extend_from_slice(&self.source_size.to_le_bytes());
        out.extend_from_slice(&self.target_size.to_le_bytes());
    }

    /// Parses and validates a fixed `SXDP` header from `bytes`.
    pub fn decode(bytes: &[u8]) -> Result<Self, DeltaError> {
        if bytes.len() < DELTA_HEADER_BYTES {
            return Err(DeltaError::TruncatedHeader);
        }
        let mut magic = [0u8; 4];
        magic.copy_from_slice(&bytes[0..4]);
        if magic != DELTA_MAGIC {
            return Err(DeltaError::InvalidMagic);
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        if version != DELTA_FORMAT_VERSION {
            return Err(DeltaError::UnsupportedVersion(version));
        }
        let mut source_sha256 = [0u8; 32];
        source_sha256.copy_from_slice(&bytes[6..38]);
        let mut target_sha256 = [0u8; 32];
        target_sha256.copy_from_slice(&bytes[38..70]);
        let source_size = u64::from_le_bytes([
            bytes[70], bytes[71], bytes[72], bytes[73], bytes[74], bytes[75], bytes[76], bytes[77],
        ]);
        let target_size = u64::from_le_bytes([
            bytes[78], bytes[79], bytes[80], bytes[81], bytes[82], bytes[83], bytes[84], bytes[85],
        ]);
        Ok(Self {
            magic,
            version,
            source_sha256,
            target_sha256,
            source_size,
            target_size,
        })
    }
}

/// Compact delta operation transforming a source binary into a target binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeltaOp {
    /// Copy `len` identical bytes from `source[src_off..src_off + len]`.
    Copy { src_off: usize, len: usize },
    /// Add `diff[i]` (wrapping mod 256) to `source[src_off + i]` for each byte in `diff`.
    Add { src_off: usize, diff: Vec<u8> },
    /// Emit literal new bytes not present in the source image.
    Insert(Vec<u8>),
}

/// Summary metrics for a `DeltaPatch`, useful for reporting compression savings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeltaStats {
    pub raw_target_bytes: usize,
    pub encoded_patch_bytes: usize,
    pub copy_ops: usize,
    pub copy_bytes: usize,
    pub add_ops: usize,
    pub add_bytes: usize,
    pub insert_ops: usize,
    pub insert_bytes: usize,
}

impl DeltaStats {
    /// Net bytes saved compared to transmitting the full target binary.
    pub fn savings_bytes(&self) -> usize {
        self.raw_target_bytes.saturating_sub(self.encoded_patch_bytes)
    }

    /// Integer percentage (0..=100) of bandwidth saved relative to `raw_target_bytes`.
    pub fn savings_percent(&self) -> u32 {
        if self.raw_target_bytes == 0 {
            return 0;
        }
        ((self.savings_bytes() as u64 * 100) / self.raw_target_bytes as u64) as u32
    }
}

/// Verified binary delta patch with `SXDP` header and compact op stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeltaPatch {
    pub header: DeltaHeader,
    pub ops: Vec<DeltaOp>,
}

/// A fully verified reconstructed binary ready for atomic `hotswap` commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotswapArtifact {
    pub bytes: Vec<u8>,
    pub source_sha256: [u8; 32],
    pub target_sha256: [u8; 32],
    pub encoded_patch_bytes: usize,
}

impl DeltaPatch {
    /// Serializes this delta patch into its compact `SXDP` wire representation.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(DELTA_HEADER_BYTES + self.ops.len() * 8);
        self.header.encode(&mut out);
        encode_varint(self.ops.len() as u64, &mut out);
        for op in &self.ops {
            match op {
                DeltaOp::Copy { src_off, len } => {
                    out.push(OP_TAG_COPY);
                    encode_varint(*src_off as u64, &mut out);
                    encode_varint(*len as u64, &mut out);
                }
                DeltaOp::Add { src_off, diff } => {
                    out.push(OP_TAG_ADD);
                    encode_varint(*src_off as u64, &mut out);
                    encode_varint(diff.len() as u64, &mut out);
                    out.extend_from_slice(diff);
                }
                DeltaOp::Insert(lit) => {
                    out.push(OP_TAG_INSERT);
                    encode_varint(lit.len() as u64, &mut out);
                    out.extend_from_slice(lit);
                }
            }
        }
        out
    }

    /// Decodes a `DeltaPatch` from its `SXDP` wire representation with strict bounds checks.
    pub fn decode(bytes: &[u8]) -> Result<Self, DeltaError> {
        let header = DeltaHeader::decode(bytes)?;
        let mut cursor = DELTA_HEADER_BYTES;
        let op_count = decode_varint_usize(bytes, &mut cursor)?;

        // Bound pre-allocation so a malicious varint cannot trigger OOM.
        let remaining = bytes.len().saturating_sub(cursor);
        if op_count > remaining {
            return Err(DeltaError::TruncatedOpStream);
        }

        let mut ops = Vec::with_capacity(op_count.min(4096));
        for _ in 0..op_count {
            if cursor >= bytes.len() {
                return Err(DeltaError::TruncatedOpStream);
            }
            let tag = bytes[cursor];
            cursor += 1;
            match tag {
                OP_TAG_COPY => {
                    let src_off = decode_varint_usize(bytes, &mut cursor)?;
                    let len = decode_varint_usize(bytes, &mut cursor)?;
                    ops.push(DeltaOp::Copy { src_off, len });
                }
                OP_TAG_ADD => {
                    let src_off = decode_varint_usize(bytes, &mut cursor)?;
                    let len = decode_varint_usize(bytes, &mut cursor)?;
                    let end = cursor.checked_add(len).ok_or(DeltaError::Overflow)?;
                    if end > bytes.len() {
                        return Err(DeltaError::TruncatedOpStream);
                    }
                    let diff = bytes[cursor..end].to_vec();
                    cursor = end;
                    ops.push(DeltaOp::Add { src_off, diff });
                }
                OP_TAG_INSERT => {
                    let len = decode_varint_usize(bytes, &mut cursor)?;
                    let end = cursor.checked_add(len).ok_or(DeltaError::Overflow)?;
                    if end > bytes.len() {
                        return Err(DeltaError::TruncatedOpStream);
                    }
                    let lit = bytes[cursor..end].to_vec();
                    cursor = end;
                    ops.push(DeltaOp::Insert(lit));
                }
                other => return Err(DeltaError::UnknownOpTag(other)),
            }
        }

        if cursor != bytes.len() {
            return Err(DeltaError::TruncatedOpStream);
        }

        Ok(Self { header, ops })
    }

    /// Computes size and op-mix statistics for this patch.
    pub fn stats(&self) -> DeltaStats {
        let mut copy_ops = 0usize;
        let mut copy_bytes = 0usize;
        let mut add_ops = 0usize;
        let mut add_bytes = 0usize;
        let mut insert_ops = 0usize;
        let mut insert_bytes = 0usize;

        for op in &self.ops {
            match op {
                DeltaOp::Copy { len, .. } => {
                    copy_ops += 1;
                    copy_bytes += *len;
                }
                DeltaOp::Add { diff, .. } => {
                    add_ops += 1;
                    add_bytes += diff.len();
                }
                DeltaOp::Insert(lit) => {
                    insert_ops += 1;
                    insert_bytes += lit.len();
                }
            }
        }

        DeltaStats {
            raw_target_bytes: self.header.target_size as usize,
            encoded_patch_bytes: self.encode().len(),
            copy_ops,
            copy_bytes,
            add_ops,
            add_bytes,
            insert_ops,
            insert_bytes,
        }
    }
}

/// Computes a compact binary `DeltaPatch` transforming `source` into `target`.
///
/// Uses an anchor hash table over 8-byte windows of `source` to emit:
/// - `DeltaOp::Copy` for exact matching runs (`>= 8` bytes),
/// - `DeltaOp::Add` for short aligned in-place modifications (relative to the previous
///   source cursor) where bytes stay close to the source image,
/// - `DeltaOp::Insert` for newly added literal runs.
pub fn compute_delta(source: &[u8], target: &[u8]) -> DeltaPatch {
    let header = DeltaHeader {
        magic: DELTA_MAGIC,
        version: DELTA_FORMAT_VERSION,
        source_sha256: sha256(source),
        target_sha256: sha256(target),
        source_size: source.len() as u64,
        target_size: target.len() as u64,
    };

    if target.is_empty() {
        return DeltaPatch {
            header,
            ops: Vec::new(),
        };
    }

    if source.len() < MIN_COPY_LEN {
        return DeltaPatch {
            header,
            ops: vec![DeltaOp::Insert(target.to_vec())],
        };
    }

    // Build a compact open-addressed anchor table mapping 8-byte source windows to offsets.
    // Using u32::MAX as empty sentinel keeps stack/heap footprint small (32 KiB).
    let mut table = vec![u32::MAX; HASH_TABLE_SIZE];
    let limit = source.len() - MIN_COPY_LEN;
    let mut s_idx = 0usize;
    while s_idx <= limit {
        let h = hash_window(&source[s_idx..s_idx + MIN_COPY_LEN]);
        table[h] = s_idx as u32;
        s_idx += 1;
    }

    let mut ops: Vec<DeltaOp> = Vec::new();
    let mut pending_lit: Vec<u8> = Vec::new();
    let mut t_pos = 0usize;
    let mut last_src_end = 0usize;

    while t_pos < target.len() {
        let mut best_copy: Option<(usize, usize)> = None;

        if t_pos + MIN_COPY_LEN <= target.len() {
            // Fast path: check sequential continuation at `last_src_end` first to avoid hash collisions.
            let mut candidate_off: Option<usize> = None;
            if last_src_end + MIN_COPY_LEN <= source.len()
                && source[last_src_end..last_src_end + MIN_COPY_LEN]
                    == target[t_pos..t_pos + MIN_COPY_LEN]
            {
                candidate_off = Some(last_src_end);
            } else {
                let h = hash_window(&target[t_pos..t_pos + MIN_COPY_LEN]);
                let cand = table[h];
                if cand != u32::MAX {
                    let s_off = cand as usize;
                    if s_off + MIN_COPY_LEN <= source.len()
                        && source[s_off..s_off + MIN_COPY_LEN]
                            == target[t_pos..t_pos + MIN_COPY_LEN]
                    {
                        candidate_off = Some(s_off);
                    }
                }
            }

            if let Some(s_off) = candidate_off {
                let mut m = MIN_COPY_LEN;
                while s_off + m < source.len()
                    && t_pos + m < target.len()
                    && source[s_off + m] == target[t_pos + m]
                {
                    m += 1;
                }
                best_copy = Some((s_off, m));
            }
        }

        if let Some((src_off, len)) = best_copy {
            if !pending_lit.is_empty() {
                flush_pending(&mut ops, &mut pending_lit, source, last_src_end);
            }
            push_copy(&mut ops, src_off, len);
            last_src_end = src_off + len;
            t_pos += len;
        } else {
            pending_lit.push(target[t_pos]);
            t_pos += 1;
        }
    }

    if !pending_lit.is_empty() {
        flush_pending(&mut ops, &mut pending_lit, source, last_src_end);
    }

    DeltaPatch { header, ops }
}

/// Decides whether a pending mismatch run should be emitted as an in-place `Add` op
/// (when aligned with `source[src_cursor..]` and compactly bounded) or as a literal `Insert`.
fn flush_pending(ops: &mut Vec<DeltaOp>, pending: &mut Vec<u8>, source: &[u8], src_cursor: usize) {
    let len = pending.len();
    if len == 0 {
        return;
    }
    if len <= 64 && src_cursor + len <= source.len() {
        let mut diff = Vec::with_capacity(len);
        let mut small_or_zero = 0usize;
        for i in 0..len {
            let d = pending[i].wrapping_sub(source[src_cursor + i]);
            if d == 0 || d <= 16 || d >= 240 {
                small_or_zero += 1;
            }
            diff.push(d);
        }
        if small_or_zero > 0 {
            ops.push(DeltaOp::Add {
                src_off: src_cursor,
                diff,
            });
            pending.clear();
            return;
        }
    }
    let lit = core::mem::take(pending);
    if let Some(DeltaOp::Insert(prev)) = ops.last_mut() {
        prev.extend_from_slice(&lit);
    } else {
        ops.push(DeltaOp::Insert(lit));
    }
}

fn push_copy(ops: &mut Vec<DeltaOp>, src_off: usize, len: usize) {
    if let Some(DeltaOp::Copy {
        src_off: prev_off,
        len: prev_len,
    }) = ops.last_mut()
    {
        if *prev_off + *prev_len == src_off {
            *prev_len += len;
            return;
        }
    }
    ops.push(DeltaOp::Copy { src_off, len });
}

/// Applies `patch` to `source` with the default strict target-size bound (`64 MiB`).
///
/// Enforces exact pre-image (`source_sha256`) and post-image (`target_sha256`) verification
/// before returning the reconstructed binary.
pub fn apply_delta(source: &[u8], patch: &DeltaPatch) -> Result<Vec<u8>, DeltaError> {
    apply_delta_bounded(source, patch, DEFAULT_MAX_TARGET_BYTES)
}

/// Applies `patch` to `source` with a caller-specified strict `max_target_bytes` bound.
pub fn apply_delta_bounded(
    source: &[u8],
    patch: &DeltaPatch,
    max_target_bytes: usize,
) -> Result<Vec<u8>, DeltaError> {
    if patch.header.magic != DELTA_MAGIC {
        return Err(DeltaError::InvalidMagic);
    }
    if patch.header.version != DELTA_FORMAT_VERSION {
        return Err(DeltaError::UnsupportedVersion(patch.header.version));
    }
    if patch.header.target_size > max_target_bytes as u64 {
        return Err(DeltaError::TargetSizeExceeded {
            max_allowed: max_target_bytes,
            requested: patch.header.target_size,
        });
    }
    if patch.header.source_size != source.len() as u64 {
        return Err(DeltaError::SourceSizeMismatch {
            expected: patch.header.source_size,
            actual: source.len(),
        });
    }

    // Verify exact pre-image SHA-256 before executing any delta op.
    let actual_source_hash = sha256(source);
    if actual_source_hash != patch.header.source_sha256 {
        return Err(DeltaError::SourceHashMismatch {
            expected: patch.header.source_sha256,
            actual: actual_source_hash,
        });
    }

    let expected_target_size =
        usize::try_from(patch.header.target_size).map_err(|_| DeltaError::Overflow)?;
    let mut out = Vec::with_capacity(expected_target_size);

    for op in &patch.ops {
        match op {
            DeltaOp::Copy { src_off, len } => {
                let src_end = src_off.checked_add(*len).ok_or(DeltaError::Overflow)?;
                if src_end > source.len() {
                    return Err(DeltaError::SourceOutOfBounds {
                        offset: *src_off,
                        len: *len,
                        source_len: source.len(),
                    });
                }
                let next_len = out.len().checked_add(*len).ok_or(DeltaError::Overflow)?;
                if next_len > expected_target_size || next_len > max_target_bytes {
                    return Err(DeltaError::TargetSizeExceeded {
                        max_allowed: expected_target_size.min(max_target_bytes),
                        requested: next_len as u64,
                    });
                }
                out.extend_from_slice(&source[*src_off..src_end]);
            }
            DeltaOp::Add { src_off, diff } => {
                let len = diff.len();
                let src_end = src_off.checked_add(len).ok_or(DeltaError::Overflow)?;
                if src_end > source.len() {
                    return Err(DeltaError::SourceOutOfBounds {
                        offset: *src_off,
                        len,
                        source_len: source.len(),
                    });
                }
                let next_len = out.len().checked_add(len).ok_or(DeltaError::Overflow)?;
                if next_len > expected_target_size || next_len > max_target_bytes {
                    return Err(DeltaError::TargetSizeExceeded {
                        max_allowed: expected_target_size.min(max_target_bytes),
                        requested: next_len as u64,
                    });
                }
                for (i, &delta_b) in diff.iter().enumerate() {
                    out.push(source[*src_off + i].wrapping_add(delta_b));
                }
            }
            DeltaOp::Insert(lit) => {
                let next_len = out.len().checked_add(lit.len()).ok_or(DeltaError::Overflow)?;
                if next_len > expected_target_size || next_len > max_target_bytes {
                    return Err(DeltaError::TargetSizeExceeded {
                        max_allowed: expected_target_size.min(max_target_bytes),
                        requested: next_len as u64,
                    });
                }
                out.extend_from_slice(lit);
            }
        }
    }

    if out.len() != expected_target_size {
        return Err(DeltaError::TargetSizeMismatch {
            expected: expected_target_size,
            actual: out.len(),
        });
    }

    // Verify exact post-image SHA-256 before committing the reconstructed artifact.
    let actual_target_hash = sha256(&out);
    if actual_target_hash != patch.header.target_sha256 {
        return Err(DeltaError::TargetHashMismatch {
            expected: patch.header.target_sha256,
            actual: actual_target_hash,
        });
    }

    Ok(out)
}

/// Decodes a wire-encoded `SXDP` patch, applies it to `source` under `max_target_bytes`,
/// and returns a verified `HotswapArtifact` ready for atomic commit.
pub fn apply_delta_bytes(
    source: &[u8],
    encoded_patch: &[u8],
    max_target_bytes: usize,
) -> Result<HotswapArtifact, DeltaError> {
    let patch = DeltaPatch::decode(encoded_patch)?;
    let bytes = apply_delta_bounded(source, &patch, max_target_bytes)?;
    Ok(HotswapArtifact {
        bytes,
        source_sha256: patch.header.source_sha256,
        target_sha256: patch.header.target_sha256,
        encoded_patch_bytes: encoded_patch.len(),
    })
}

fn hash_window(window: &[u8]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in window {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    ((h ^ (h >> 32)) as usize) & HASH_TABLE_MASK
}

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn decode_varint_usize(bytes: &[u8], cursor: &mut usize) -> Result<usize, DeltaError> {
    let mut acc: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        if *cursor >= bytes.len() || shift >= 64 {
            return Err(DeltaError::TruncatedOpStream);
        }
        let b = bytes[*cursor];
        *cursor += 1;
        let low = (b & 0x7F) as u64;
        if shift == 63 && low > 1 {
            return Err(DeltaError::Overflow);
        }
        acc |= low << shift;
        if (b & 0x80) == 0 {
            break;
        }
        shift += 7;
    }
    usize::try_from(acc).map_err(|_| DeltaError::Overflow)
}

// ---- Pure-Rust FIPS 180-4 SHA-256 ----

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Computes the standard FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let mut chunks = data.chunks_exact(64);
    for block in &mut chunks {
        sha256_compress(&mut state, block);
    }

    let rem = chunks.remainder();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut pad = [0u8; 128];
    pad[..rem.len()].copy_from_slice(rem);
    pad[rem.len()] = 0x80;

    let pad_len = if rem.len() < 56 { 64 } else { 128 };
    pad[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut state, &pad[..64]);
    if pad_len == 128 {
        sha256_compress(&mut state, &pad[64..128]);
    }

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_compress(state: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        w[i] = u32::from_be_bytes([
            block[i * 4],
            block[i * 4 + 1],
            block[i * 4 + 2],
            block[i * 4 + 3],
        ]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;

    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> alloc::string::String {
        const LUT: &[u8; 16] = b"0123456789abcdef";
        let mut s = alloc::string::String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push(LUT[(b >> 4) as usize] as char);
            s.push(LUT[(b & 0xF) as usize] as char);
        }
        s
    }

    fn make_synthetic_binary(len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        let mut x: u32 = 0x1357_9bdf;
        for i in 0..len {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            out.push(((x >> 24) as u8) ^ ((i & 0xFF) as u8));
        }
        out
    }

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn delta_round_trip_achieves_high_compression_savings() {
        let source = make_synthetic_binary(32 * 1024);
        let mut target = source.clone();

        // Simulate small in-place binary patches (e.g., relocation / version bump) + appended payload.
        target[1024] = target[1024].wrapping_add(3);
        target[1025] = target[1025].wrapping_add(1);
        target[8192] = target[8192].wrapping_sub(2);
        target[20000..20004].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        target.extend_from_slice(b"sexos-patchwork-hotswap-v2-tail-metadata");

        let patch = compute_delta(&source, &target);
        assert_eq!(patch.header.magic, DELTA_MAGIC);
        assert_eq!(patch.header.source_sha256, sha256(&source));
        assert_eq!(patch.header.target_sha256, sha256(&target));
        assert_eq!(patch.header.target_size, target.len() as u64);

        let stats = patch.stats();
        assert!(stats.copy_ops >= 3, "expected Copy ops for unchanged spans");
        assert!(stats.add_ops >= 1, "expected Add op for small in-place edits");
        assert!(stats.insert_ops >= 1, "expected Insert op for appended tail");
        assert!(
            stats.savings_percent() >= 95,
            "expected >=95% compression savings, got {}% (raw={}, patch={})",
            stats.savings_percent(),
            stats.raw_target_bytes,
            stats.encoded_patch_bytes
        );

        let encoded = patch.encode();
        let artifact =
            apply_delta_bytes(&source, &encoded, DEFAULT_MAX_TARGET_BYTES).expect("apply succeeds");
        assert_eq!(artifact.bytes, target);
        assert_eq!(artifact.target_sha256, sha256(&target));
        assert_eq!(artifact.encoded_patch_bytes, encoded.len());
    }

    #[test]
    fn delta_rejects_corrupted_source_sha256() {
        let source = make_synthetic_binary(4096);
        let mut target = source.clone();
        target[500] ^= 0x05;

        let patch = compute_delta(&source, &target);

        let mut corrupted_source = source.clone();
        corrupted_source[123] ^= 0xFF;

        let err = apply_delta(&corrupted_source, &patch)
            .expect_err("corrupted source image must fail pre-image SHA-256 check");
        assert!(matches!(err, DeltaError::SourceHashMismatch { .. }));
    }

    #[test]
    fn delta_rejects_corrupted_patch_and_target_sha256() {
        let source = make_synthetic_binary(4096);
        let mut target = source.clone();
        target[777] = target[777].wrapping_add(4);
        target.extend_from_slice(b"new-footer-bytes");

        let mut patch = compute_delta(&source, &target);
        // Flip one byte inside the op stream so reconstructed output differs from header target_sha256.
        let mut mutated = false;
        for op in &mut patch.ops {
            if let DeltaOp::Insert(lit) = op {
                lit[0] ^= 0x01;
                mutated = true;
                break;
            }
        }
        assert!(mutated);

        let err = apply_delta(&source, &patch)
            .expect_err("corrupted patch payload must fail post-image SHA-256 check");
        assert!(matches!(err, DeltaError::TargetHashMismatch { .. }));

        // Also verify corrupted header target hash is rejected even with intact ops.
        let mut bad_header_patch = compute_delta(&source, &target);
        bad_header_patch.header.target_sha256[0] ^= 0x80;
        let err2 = apply_delta(&source, &bad_header_patch)
            .expect_err("tampered target_sha256 must be rejected");
        assert!(matches!(err2, DeltaError::TargetHashMismatch { .. }));
    }

    #[test]
    fn delta_enforces_strict_target_size_bounds_and_wire_validation() {
        let source = make_synthetic_binary(2048);
        let target = make_synthetic_binary(2048);
        let patch = compute_delta(&source, &target);

        // Enforce strict caller cap smaller than target_size.
        let err = apply_delta_bounded(&source, &patch, 1024)
            .expect_err("target exceeding max_target_bytes must be rejected");
        assert_eq!(
            err,
            DeltaError::TargetSizeExceeded {
                max_allowed: 1024,
                requested: 2048,
            }
        );

        // Reject invalid magic.
        let mut encoded = patch.encode();
        encoded[0] = b'X';
        assert_eq!(DeltaPatch::decode(&encoded), Err(DeltaError::InvalidMagic));

        // Reject truncated header.
        assert_eq!(
            DeltaPatch::decode(&encoded[..12]),
            Err(DeltaError::TruncatedHeader)
        );

        // Reject out-of-bounds source copy.
        let oob_patch = DeltaPatch {
            header: DeltaHeader {
                magic: DELTA_MAGIC,
                version: DELTA_FORMAT_VERSION,
                source_sha256: sha256(&source),
                target_sha256: sha256(&target),
                source_size: source.len() as u64,
                target_size: target.len() as u64,
            },
            ops: vec![DeltaOp::Copy {
                src_off: source.len() - 4,
                len: 16,
            }],
        };
        assert!(matches!(
            apply_delta(&source, &oob_patch),
            Err(DeltaError::SourceOutOfBounds { .. })
        ));
    }

    #[test]
    fn delta_handles_empty_and_identical_binaries() {
        let empty: &[u8] = &[];
        let p_empty = compute_delta(empty, empty);
        assert_eq!(apply_delta(empty, &p_empty).unwrap(), empty);

        let same = make_synthetic_binary(8192);
        let p_same = compute_delta(&same, &same);
        assert_eq!(p_same.ops, vec![DeltaOp::Copy { src_off: 0, len: 8192 }]);
        let encoded = p_same.encode();
        assert!(encoded.len() < 128, "identical binary patch should be tiny");
        assert_eq!(apply_delta(&same, &p_same).unwrap(), same);
    }
}
