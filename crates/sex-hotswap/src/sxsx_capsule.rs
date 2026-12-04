// SPDX-License-Identifier: GPL-3.0-only
//! Server live-hotswap protocol model (`SXSX` v1 state capsule + quiesce/drain/replay gate).
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency
//! implementation of SexOS's live-hotswap state transfer and IPC gating core:
//!
//! - **`SXSX` v1 Binary Capsule Codec:**
//!   - Fixed 72-byte little-endian header (`SXSX_MAGIC = *b"SXSX"`, version `1`,
//!     `service_id`, `pd_id`, `generation_epoch`, `writer_schema_ver`,
//!     `min_reader_schema_ver`, 32-byte `capability_mask_hash`, `section_count`).
//!   - Length-prefixed TLV `SxsxSection` records (`tag: u16`, `reserved: u16`,
//!     `len: u32`, `payload: [u8; len]`).
//!   - Pure-Rust FIPS 180-4 SHA-256 integrity trailer covering the entire
//!     serialized header and TLV body.
//!   - Strict bounds enforcement: `MAX_CAPSULE_BYTES = 16 MiB`, schema
//!     compatibility (`reader_ver >= min_reader_schema_ver`), constant-time
//!     `capability_mask_hash` verification (a new generation cannot claim a
//!     different capability set), and strict trailing-bytes rejection.
//!
//! - **Quiesce / Drain / Hold / Replay Gate (`QuiesceGate`):**
//!   - Deterministic phase machine:
//!     `Running -> Draining -> Quiesced -> Hydrating -> Running`
//!     with instant failure recovery `Hydrating -> RollingBack -> Running`.
//!   - During `Draining`, waits up to `max_drain_us` (default `2_000 us`) for
//!     in-flight requests to complete while buffering newly arriving IPC calls
//!     in a bounded FIFO `held_queue` (never returning `PEER_RESTARTED` unless
//!     the bounded queue overflows).
//!   - During `Quiesced` -> `Hydrating`, validates the exported `SxsxCapsule`,
//!     enforces exact `capability_mask_hash` equality, atomically swaps the
//!     active ELF identity, and hydrates the new generation.
//!   - On commit or rollback, replays all `HeldIpcCall`s in FIFO order, each
//!     once; calls are refused only when the bounded held queue overflows.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Four-byte magic prefix for SexOS live-hotswap state capsules.
pub const SXSX_MAGIC: [u8; 4] = *b"SXSX";

/// Wire format version 1 of the `SXSX` capsule protocol.
pub const SXSX_VERSION_V1: u16 = 1;

/// Fixed byte length of the serialized `SxsxHeader`.
pub const SXSX_HEADER_LEN: usize = 72;

/// Fixed byte length of each TLV section header (`tag: u16`, `reserved: u16`, `len: u32`).
pub const SXSX_TLV_HEADER_LEN: usize = 8;

/// Byte length of a FIPS 180-4 SHA-256 digest.
pub const SHA256_DIGEST_LEN: usize = 32;

/// Maximum permitted wire size of a complete `SXSX` capsule (16 MiB).
pub const MAX_CAPSULE_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum drain window in microseconds (`2_000 us` = 2 ms).
pub const DEFAULT_MAX_DRAIN_US: u64 = 2_000;

/// Default bounded capacity of the FIFO held-IPC queue.
pub const DEFAULT_MAX_HELD_CALLS: usize = 4_096;

/// Domain separation prefix for canonical capability-set hashing.
const CAP_HASH_DOMAIN: &[u8] = b"SXSX-CAP-V1\0";

// ============================================================================
// Pure-Rust FIPS 180-4 SHA-256 (integer-only, +soft-float safe, no_std)
// ============================================================================

const SHA256_H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5,
    0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5,
    0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3,
    0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174,
    0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc,
    0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da,
    0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967,
    0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
    0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85,
    0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3,
    0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070,
    0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5,
    0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208,
    0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7, 0xc671_78f2,
];

/// Incremental FIPS 180-4 SHA-256 hasher.
#[derive(Clone, Debug)]
pub struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    /// Creates a new SHA-256 hasher initialized to FIPS 180-4 IVs.
    pub const fn new() -> Self {
        Self {
            state: SHA256_H0,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    /// Feeds bytes into the hasher.
    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buffer_len > 0 {
            let need = 64 - self.buffer_len;
            if data.len() < need {
                self.buffer[self.buffer_len..self.buffer_len + data.len()].copy_from_slice(data);
                self.buffer_len += data.len();
                return;
            }
            self.buffer[self.buffer_len..64].copy_from_slice(&data[..need]);
            let block = self.buffer;
            compress_block(&mut self.state, &block);
            self.buffer_len = 0;
            data = &data[need..];
        }

        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            compress_block(&mut self.state, &block);
            data = &data[64..];
        }

        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    /// Finalizes the digest and returns the 32-byte SHA-256 output.
    pub fn finalize(mut self) -> [u8; SHA256_DIGEST_LEN] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            for b in &mut self.buffer[self.buffer_len..64] {
                *b = 0;
            }
            let block = self.buffer;
            compress_block(&mut self.state, &block);
            self.buffer = [0u8; 64];
            self.buffer_len = 0;
        } else {
            for b in &mut self.buffer[self.buffer_len..56] {
                *b = 0;
            }
        }

        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.buffer;
        compress_block(&mut self.state, &final_block);

        let mut out = [0u8; SHA256_DIGEST_LEN];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

fn compress_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let off = i * 4;
        w[i] = u32::from_be_bytes([
            block[off],
            block[off + 1],
            block[off + 2],
            block[off + 3],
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

    let mut a = state[0];
    let mut b = state[1];
    let mut c = state[2];
    let mut d = state[3];
    let mut e = state[4];
    let mut f = state[5];
    let mut g = state[6];
    let mut h = state[7];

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

/// Computes the FIPS 180-4 SHA-256 digest of a byte slice.
pub fn sha256(data: &[u8]) -> [u8; SHA256_DIGEST_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize()
}

/// Computes a canonical 32-byte `capability_mask_hash` over a server's exact
/// capability descriptor set.
///
/// The input slice is sorted and deduplicated before hashing with domain
/// separation (`SXSX-CAP-V1\0`) so that order-independent equality holds while
/// any added, removed, or widened capability produces a distinct digest.
pub fn hash_capability_set(capabilities: &[u64]) -> [u8; SHA256_DIGEST_LEN] {
    let mut canonical: Vec<u64> = capabilities.to_vec();
    canonical.sort_unstable();
    canonical.dedup();

    let mut hasher = Sha256::new();
    hasher.update(CAP_HASH_DOMAIN);
    hasher.update(&(canonical.len() as u64).to_le_bytes());
    for cap in canonical {
        hasher.update(&cap.to_le_bytes());
    }
    hasher.finalize()
}

/// Constant-time comparison of two 32-byte digests.
pub fn ct_eq_32(a: &[u8; SHA256_DIGEST_LEN], b: &[u8; SHA256_DIGEST_LEN]) -> bool {
    let mut diff = 0u8;
    for i in 0..SHA256_DIGEST_LEN {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ============================================================================
// SXSX v1 Binary Capsule Codec
// ============================================================================

/// Errors returned during `SXSX` v1 capsule encoding or decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapsuleError {
    /// Capsule exceeds `MAX_CAPSULE_BYTES` (16 MiB).
    CapsuleTooLarge { size: usize, max: usize },
    /// Input buffer is shorter than the minimum header + SHA-256 trailer size,
    /// or truncated mid-section.
    TruncatedCapsule { actual: usize, needed: usize },
    /// Trailing SHA-256 digest did not match the computed digest.
    IntegrityCheckFailed,
    /// First four bytes were not `SXSX_MAGIC` (`*b"SXSX"`).
    InvalidMagic([u8; 4]),
    /// Wire version is not `SXSX_VERSION_V1`.
    UnsupportedVersion(u16),
    /// Non-zero reserved flags field in header or TLV record.
    UnsupportedFlags(u16),
    /// Importing server's schema version is older than `min_reader_schema_ver`.
    IncompatibleSchema { reader_ver: u32, min_required: u32 },
    /// Capsule `capability_mask_hash` did not match the expected server capability set.
    CapabilityInflationMismatch {
        expected: [u8; SHA256_DIGEST_LEN],
        actual: [u8; SHA256_DIGEST_LEN],
    },
    /// Number of sections exceeds `u32::MAX` or section payload exceeds `u32::MAX`.
    CountOverflow,
    /// Unparsed trailing bytes remain between the final TLV section and the SHA-256 trailer.
    TrailingBytes { count: usize },
}

/// Fixed-layout `SXSX` v1 capsule header (72 bytes on the wire).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxsxHeader {
    /// Must equal `SXSX_MAGIC` (`*b"SXSX"`).
    pub magic: [u8; 4],
    /// Wire format version (must equal `SXSX_VERSION_V1`).
    pub version: u16,
    /// Reserved flags (must be `0` in v1).
    pub flags: u16,
    /// Stable logical service identifier.
    pub service_id: u64,
    /// Protection domain identifier of the service.
    pub pd_id: u32,
    /// Monotonic hotswap generation epoch of the exporting server.
    pub generation_epoch: u64,
    /// Schema version written by the exporting server.
    pub writer_schema_ver: u32,
    /// Minimum schema version required by the importing server.
    pub min_reader_schema_ver: u32,
    /// SHA-256 hash of the server's exact capability set (zero capability inflation).
    pub capability_mask_hash: [u8; SHA256_DIGEST_LEN],
    /// Number of TLV `SxsxSection` records following the header.
    pub section_count: u32,
}

impl SxsxHeader {
    /// Constructs a valid `SXSX` v1 header with zero sections.
    pub const fn new(
        service_id: u64,
        pd_id: u32,
        generation_epoch: u64,
        writer_schema_ver: u32,
        min_reader_schema_ver: u32,
        capability_mask_hash: [u8; SHA256_DIGEST_LEN],
    ) -> Self {
        Self {
            magic: SXSX_MAGIC,
            version: SXSX_VERSION_V1,
            flags: 0,
            service_id,
            pd_id,
            generation_epoch,
            writer_schema_ver,
            min_reader_schema_ver,
            capability_mask_hash,
            section_count: 0,
        }
    }

    /// Checks whether a reader at `reader_ver` can decode this capsule.
    pub const fn check_schema_compat(&self, reader_ver: u32) -> Result<(), CapsuleError> {
        if reader_ver < self.min_reader_schema_ver {
            Err(CapsuleError::IncompatibleSchema {
                reader_ver,
                min_required: self.min_reader_schema_ver,
            })
        } else {
            Ok(())
        }
    }

    /// Verifies in constant time that this header carries the exact expected
    /// capability-set digest.
    pub fn verify_capability_mask_hash(
        &self,
        expected: &[u8; SHA256_DIGEST_LEN],
    ) -> Result<(), CapsuleError> {
        if ct_eq_32(&self.capability_mask_hash, expected) {
            Ok(())
        } else {
            Err(CapsuleError::CapabilityInflationMismatch {
                expected: *expected,
                actual: self.capability_mask_hash,
            })
        }
    }
}

/// A single TLV state section carried inside an `SxsxCapsule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxsxSection {
    /// Application-defined section tag.
    pub tag: u16,
    /// Raw section state bytes.
    pub payload: Vec<u8>,
}

impl SxsxSection {
    /// Creates a new TLV section.
    pub fn new(tag: u16, payload: Vec<u8>) -> Self {
        Self { tag, payload }
    }
}

/// Complete `SXSX` v1 state transfer capsule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxsxCapsule {
    /// Fixed capsule metadata header.
    pub header: SxsxHeader,
    /// Ordered list of TLV state sections.
    pub sections: Vec<SxsxSection>,
}

impl SxsxCapsule {
    /// Creates an empty `SXSX` v1 capsule for a service generation.
    pub fn new(
        service_id: u64,
        pd_id: u32,
        generation_epoch: u64,
        writer_schema_ver: u32,
        min_reader_schema_ver: u32,
        capability_mask_hash: [u8; SHA256_DIGEST_LEN],
    ) -> Self {
        Self {
            header: SxsxHeader::new(
                service_id,
                pd_id,
                generation_epoch,
                writer_schema_ver,
                min_reader_schema_ver,
                capability_mask_hash,
            ),
            sections: Vec::new(),
        }
    }

    /// Appends a TLV section and updates `header.section_count`.
    pub fn push_section(&mut self, tag: u16, payload: Vec<u8>) -> Result<(), CapsuleError> {
        let next_count = self
            .sections
            .len()
            .checked_add(1)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(CapsuleError::CountOverflow)?;
        if u32::try_from(payload.len()).is_err() {
            return Err(CapsuleError::CountOverflow);
        }
        self.sections.push(SxsxSection { tag, payload });
        self.header.section_count = next_count;
        Ok(())
    }

    /// Returns the first TLV section matching `tag`, if present.
    pub fn find_section(&self, tag: u16) -> Option<&SxsxSection> {
        self.sections.iter().find(|s| s.tag == tag)
    }

    /// Computes the exact serialized byte length including header, TLV records,
    /// and the 32-byte SHA-256 trailer.
    pub fn encoded_len(&self) -> Result<usize, CapsuleError> {
        let mut total = SXSX_HEADER_LEN;
        for sec in &self.sections {
            total = total
                .checked_add(SXSX_TLV_HEADER_LEN)
                .and_then(|n| n.checked_add(sec.payload.len()))
                .ok_or(CapsuleError::CapsuleTooLarge {
                    size: usize::MAX,
                    max: MAX_CAPSULE_BYTES,
                })?;
        }
        total = total
            .checked_add(SHA256_DIGEST_LEN)
            .ok_or(CapsuleError::CapsuleTooLarge {
                size: usize::MAX,
                max: MAX_CAPSULE_BYTES,
            })?;
        Ok(total)
    }
}

/// Encodes an `SxsxCapsule` into the `SXSX` v1 wire format with a trailing
/// FIPS 180-4 SHA-256 integrity digest.
pub fn encode_capsule(capsule: &SxsxCapsule) -> Result<Vec<u8>, CapsuleError> {
    if capsule.header.magic != SXSX_MAGIC {
        return Err(CapsuleError::InvalidMagic(capsule.header.magic));
    }
    if capsule.header.version != SXSX_VERSION_V1 {
        return Err(CapsuleError::UnsupportedVersion(capsule.header.version));
    }
    if capsule.header.flags != 0 {
        return Err(CapsuleError::UnsupportedFlags(capsule.header.flags));
    }

    let section_count =
        u32::try_from(capsule.sections.len()).map_err(|_| CapsuleError::CountOverflow)?;
    for sec in &capsule.sections {
        if u32::try_from(sec.payload.len()).is_err() {
            return Err(CapsuleError::CountOverflow);
        }
    }

    let total_len = capsule.encoded_len()?;
    if total_len > MAX_CAPSULE_BYTES {
        return Err(CapsuleError::CapsuleTooLarge {
            size: total_len,
            max: MAX_CAPSULE_BYTES,
        });
    }

    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&capsule.header.magic);
    out.extend_from_slice(&capsule.header.version.to_le_bytes());
    out.extend_from_slice(&capsule.header.flags.to_le_bytes());
    out.extend_from_slice(&capsule.header.service_id.to_le_bytes());
    out.extend_from_slice(&capsule.header.pd_id.to_le_bytes());
    out.extend_from_slice(&capsule.header.generation_epoch.to_le_bytes());
    out.extend_from_slice(&capsule.header.writer_schema_ver.to_le_bytes());
    out.extend_from_slice(&capsule.header.min_reader_schema_ver.to_le_bytes());
    out.extend_from_slice(&capsule.header.capability_mask_hash);
    out.extend_from_slice(&section_count.to_le_bytes());

    for sec in &capsule.sections {
        out.extend_from_slice(&sec.tag.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(sec.payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&sec.payload);
    }

    let digest = sha256(&out);
    out.extend_from_slice(&digest);
    Ok(out)
}

/// Decodes and verifies an `SXSX` v1 capsule from wire bytes.
///
/// Enforces:
/// 1. `bytes.len() <= MAX_CAPSULE_BYTES` (16 MiB).
/// 2. Minimum frame length (`72 + 32 = 104` bytes).
/// 3. Constant-time FIPS 180-4 SHA-256 verification over `[0..len - 32]`.
/// 4. Magic (`SXSX`), version (`1`), and zero reserved flags.
/// 5. Schema compatibility (`reader_schema_ver >= min_reader_schema_ver`).
/// 6. Exact `capability_mask_hash` equality against `expected_capability_mask_hash`
///    (a new generation cannot claim a different capability set).
/// 7. Exact TLV bounds and zero unparsed trailing bytes.
pub fn decode_capsule(
    bytes: &[u8],
    reader_schema_ver: u32,
    expected_capability_mask_hash: &[u8; SHA256_DIGEST_LEN],
) -> Result<SxsxCapsule, CapsuleError> {
    let capsule = decode_capsule_unverified_caps(bytes, reader_schema_ver)?;
    capsule
        .header
        .verify_capability_mask_hash(expected_capability_mask_hash)?;
    Ok(capsule)
}

/// Decodes and integrity-verifies an `SXSX` v1 capsule without comparing
/// `capability_mask_hash` against an expected digest.
///
/// Intended for offline inspection or diagnostic tooling; live hotswap paths
/// must always use [`decode_capsule`].
pub fn decode_capsule_unverified_caps(
    bytes: &[u8],
    reader_schema_ver: u32,
) -> Result<SxsxCapsule, CapsuleError> {
    if bytes.len() > MAX_CAPSULE_BYTES {
        return Err(CapsuleError::CapsuleTooLarge {
            size: bytes.len(),
            max: MAX_CAPSULE_BYTES,
        });
    }

    let min_len = SXSX_HEADER_LEN + SHA256_DIGEST_LEN;
    if bytes.len() < min_len {
        return Err(CapsuleError::TruncatedCapsule {
            actual: bytes.len(),
            needed: min_len,
        });
    }

    let body_end = bytes.len() - SHA256_DIGEST_LEN;
    let body = &bytes[..body_end];
    let mut trailer = [0u8; SHA256_DIGEST_LEN];
    trailer.copy_from_slice(&bytes[body_end..]);

    let computed = sha256(body);
    if !ct_eq_32(&computed, &trailer) {
        return Err(CapsuleError::IntegrityCheckFailed);
    }

    let mut magic = [0u8; 4];
    magic.copy_from_slice(&body[0..4]);
    if magic != SXSX_MAGIC {
        return Err(CapsuleError::InvalidMagic(magic));
    }

    let version = u16::from_le_bytes([body[4], body[5]]);
    if version != SXSX_VERSION_V1 {
        return Err(CapsuleError::UnsupportedVersion(version));
    }

    let flags = u16::from_le_bytes([body[6], body[7]]);
    if flags != 0 {
        return Err(CapsuleError::UnsupportedFlags(flags));
    }

    let service_id = u64::from_le_bytes([
        body[8], body[9], body[10], body[11], body[12], body[13], body[14], body[15],
    ]);
    let pd_id = u32::from_le_bytes([body[16], body[17], body[18], body[19]]);
    let generation_epoch = u64::from_le_bytes([
        body[20], body[21], body[22], body[23], body[24], body[25], body[26], body[27],
    ]);
    let writer_schema_ver = u32::from_le_bytes([body[28], body[29], body[30], body[31]]);
    let min_reader_schema_ver = u32::from_le_bytes([body[32], body[33], body[34], body[35]]);

    let mut capability_mask_hash = [0u8; SHA256_DIGEST_LEN];
    capability_mask_hash.copy_from_slice(&body[36..68]);

    let section_count = u32::from_le_bytes([body[68], body[69], body[70], body[71]]);

    let header = SxsxHeader {
        magic,
        version,
        flags,
        service_id,
        pd_id,
        generation_epoch,
        writer_schema_ver,
        min_reader_schema_ver,
        capability_mask_hash,
        section_count,
    };

    header.check_schema_compat(reader_schema_ver)?;

    let mut cursor = SXSX_HEADER_LEN;
    let max_possible_sections = (body_end - SXSX_HEADER_LEN) / SXSX_TLV_HEADER_LEN;
    if (section_count as usize) > max_possible_sections {
        return Err(CapsuleError::TruncatedCapsule {
            actual: body_end,
            needed: SXSX_HEADER_LEN
                .saturating_add((section_count as usize).saturating_mul(SXSX_TLV_HEADER_LEN)),
        });
    }

    let mut sections = Vec::with_capacity(section_count as usize);
    for _ in 0..section_count {
        let next_hdr_end = cursor
            .checked_add(SXSX_TLV_HEADER_LEN)
            .ok_or(CapsuleError::TruncatedCapsule {
                actual: body_end,
                needed: usize::MAX,
            })?;
        if next_hdr_end > body_end {
            return Err(CapsuleError::TruncatedCapsule {
                actual: body_end,
                needed: next_hdr_end,
            });
        }

        let tag = u16::from_le_bytes([body[cursor], body[cursor + 1]]);
        let reserved = u16::from_le_bytes([body[cursor + 2], body[cursor + 3]]);
        if reserved != 0 {
            return Err(CapsuleError::UnsupportedFlags(reserved));
        }
        let payload_len = u32::from_le_bytes([
            body[cursor + 4],
            body[cursor + 5],
            body[cursor + 6],
            body[cursor + 7],
        ]) as usize;
        cursor = next_hdr_end;

        let payload_end = cursor
            .checked_add(payload_len)
            .ok_or(CapsuleError::TruncatedCapsule {
                actual: body_end,
                needed: usize::MAX,
            })?;
        if payload_end > body_end {
            return Err(CapsuleError::TruncatedCapsule {
                actual: body_end,
                needed: payload_end,
            });
        }

        let payload = body[cursor..payload_end].to_vec();
        cursor = payload_end;
        sections.push(SxsxSection { tag, payload });
    }

    if cursor != body_end {
        return Err(CapsuleError::TrailingBytes {
            count: body_end - cursor,
        });
    }

    Ok(SxsxCapsule { header, sections })
}

// ============================================================================
// Quiesce / Drain / Hold / Replay Gate
// ============================================================================

/// Lifecycle phase of a [`QuiesceGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatePhase {
    /// Normal operation: incoming IPC calls dispatch immediately.
    Running,
    /// Waiting for in-flight requests to finish while holding new IPC calls.
    Draining,
    /// Zero in-flight requests; ready to export capsule and swap server ELF.
    Quiesced,
    /// New server generation is hydrating from the verified `SxsxCapsule`.
    Hydrating,
    /// Hydration or post-swap health check failed; restoring prior generation.
    RollingBack,
}

/// An incoming IPC call buffered by the gate during a live hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldIpcCall {
    /// Gate-assigned strictly monotonic FIFO sequence number.
    pub seq: u64,
    /// Calling protection domain identifier.
    pub caller_pd_id: u32,
    /// Caller's IPC request correlation identifier.
    pub call_id: u64,
    /// Service-specific IPC opcode.
    pub opcode: u32,
    /// Monotonic microsecond timestamp when the call was held.
    pub enqueued_us: u64,
    /// Raw IPC message payload.
    pub payload: Vec<u8>,
}

/// Identity and capability digest of an active or candidate server generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerGeneration {
    /// Logical service identifier.
    pub service_id: u64,
    /// Protection domain identifier.
    pub pd_id: u32,
    /// Monotonic generation counter.
    pub generation_epoch: u64,
    /// Supported state capsule schema version.
    pub schema_ver: u32,
    /// SHA-256 digest of the server's exact capability set.
    pub capability_mask_hash: [u8; SHA256_DIGEST_LEN],
    /// SHA-256 digest of the server's loaded ELF image.
    pub elf_digest: [u8; SHA256_DIGEST_LEN],
}

/// Target ELF and schema parameters for a live hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwapTarget {
    /// SHA-256 digest of the replacement server ELF image.
    pub target_elf_digest: [u8; SHA256_DIGEST_LEN],
    /// Schema version supported by the replacement server ELF.
    pub target_schema_ver: u32,
    /// Capability-set hash declared by the replacement server ELF.
    /// Must exactly match the active server's `capability_mask_hash`.
    pub target_capability_mask_hash: [u8; SHA256_DIGEST_LEN],
}

/// Outcome of submitting an incoming IPC call to [`QuiesceGate::on_ipc_call`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpcIngressDecision {
    /// Gate is `Running`; dispatch immediately to the active generation.
    DispatchNow {
        call_id: u64,
        generation_epoch: u64,
    },
    /// Gate is in a hotswap transition; call is safely held in the FIFO queue.
    Held {
        seq: u64,
        queue_depth: usize,
    },
}

/// Result returned when rolling back a failed hotswap to the prior generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackResult {
    /// Restored server generation metadata.
    pub restored_generation: ServerGeneration,
    /// Prior serialized `SXSX` v1 capsule bytes for re-hydrating the prior server.
    pub prior_capsule_bytes: Vec<u8>,
    /// All held IPC calls in FIFO order, for replay.
    pub replayed_calls: Vec<HeldIpcCall>,
    /// Failure reason code that triggered the rollback.
    pub failure_reason_code: u32,
}

/// Cumulative telemetry counters tracked by [`QuiesceGate`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HotswapStats {
    /// Total number of hotswaps committed to `Running`.
    pub total_swaps_committed: u64,
    /// Total number of failed hotswaps rolled back cleanly.
    pub total_rollbacks: u64,
    /// Total number of IPC calls buffered across all hotswaps.
    pub total_calls_held: u64,
    /// Total number of held IPC calls replayed cleanly.
    pub total_calls_replayed: u64,
    /// Total number of calls rejected with `QueueOverflow` (`PEER_RESTARTED`).
    pub total_queue_overflows: u64,
    /// Duration of the most recent drain window in microseconds.
    pub last_drain_duration_us: u64,
    /// High-water mark of `held_queue.len()`.
    pub peak_held_depth: usize,
}

/// Errors returned by [`QuiesceGate`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateError {
    /// Operation is invalid in the gate's current [`GatePhase`].
    InvalidPhase { expected: GatePhase, actual: GatePhase },
    /// Bounded `held_queue` reached capacity (the only condition returning `PEER_RESTARTED`).
    QueueOverflow { capacity: usize },
    /// In-flight requests did not drain within `max_drain_us`.
    DrainTimeout {
        elapsed_us: u64,
        max_drain_us: u64,
        remaining_in_flight: usize,
    },
    /// Completed `call_id` was not tracked as in-flight.
    UnknownInFlightCall { call_id: u64 },
    /// Incoming `call_id` is already active in-flight.
    DuplicateInFlightCall { call_id: u64 },
    /// Capsule codec verification error.
    Capsule(CapsuleError),
    /// Exported capsule `service_id` or `pd_id` does not match the active server.
    ServiceIdentityMismatch {
        expected_service_id: u64,
        actual_service_id: u64,
    },
    /// Exported capsule `generation_epoch` does not match the active generation.
    GenerationMismatch { expected: u64, actual: u64 },
    /// Replacement ELF attempted capability inflation (mismatched `capability_mask_hash`).
    CapabilityInflationRefused,
    /// Post-swap health check failed; gate transitioned to `RollingBack`.
    HealthCheckFailed { reason_code: u32 },
    /// Internal invariant error: rollback snapshot missing.
    NoRollbackSnapshot,
}

impl From<CapsuleError> for GateError {
    fn from(err: CapsuleError) -> Self {
        Self::Capsule(err)
    }
}

#[derive(Clone, Debug)]
struct RollbackSnapshot {
    prior_generation: ServerGeneration,
    prior_capsule_bytes: Vec<u8>,
}

/// Zero-drop live-hotswap Quiesce / Drain / Hold / Replay gate.
#[derive(Clone, Debug)]
pub struct QuiesceGate {
    phase: GatePhase,
    active: ServerGeneration,
    pending: Option<ServerGeneration>,
    rollback: Option<RollbackSnapshot>,
    last_failure_reason: Option<u32>,
    in_flight: Vec<u64>,
    held_queue: VecDeque<HeldIpcCall>,
    next_seq: u64,
    max_drain_us: u64,
    max_held_calls: usize,
    drain_started_us: u64,
    stats: HotswapStats,
}

impl QuiesceGate {
    /// Creates a new `QuiesceGate` in [`GatePhase::Running`].
    pub fn new(active: ServerGeneration, max_drain_us: u64, max_held_calls: usize) -> Self {
        Self {
            phase: GatePhase::Running,
            active,
            pending: None,
            rollback: None,
            last_failure_reason: None,
            in_flight: Vec::new(),
            held_queue: VecDeque::new(),
            next_seq: 1,
            max_drain_us,
            max_held_calls,
            drain_started_us: 0,
            stats: HotswapStats::default(),
        }
    }

    /// Creates a new `QuiesceGate` using [`DEFAULT_MAX_DRAIN_US`] (`2_000 us`)
    /// and [`DEFAULT_MAX_HELD_CALLS`] (`4_096`).
    pub fn with_defaults(active: ServerGeneration) -> Self {
        Self::new(active, DEFAULT_MAX_DRAIN_US, DEFAULT_MAX_HELD_CALLS)
    }

    /// Returns the current [`GatePhase`].
    pub const fn phase(&self) -> GatePhase {
        self.phase
    }

    /// Returns the currently active [`ServerGeneration`].
    pub const fn active_generation(&self) -> &ServerGeneration {
        &self.active
    }

    /// Returns the pending candidate [`ServerGeneration`] during `Hydrating`.
    pub const fn pending_generation(&self) -> Option<&ServerGeneration> {
        self.pending.as_ref()
    }

    /// Returns the number of currently in-flight IPC requests.
    pub fn in_flight_count(&self) -> usize {
        self.in_flight.len()
    }

    /// Returns the number of IPC calls currently held in the FIFO queue.
    pub fn held_count(&self) -> usize {
        self.held_queue.len()
    }

    /// Returns cumulative hotswap statistics.
    pub const fn stats(&self) -> HotswapStats {
        self.stats
    }

    /// Handles an incoming IPC call according to the current [`GatePhase`].
    ///
    /// - In `Running`: tracks `call_id` as in-flight and returns `DispatchNow`.
    /// - In `Draining | Quiesced | Hydrating | RollingBack`: appends the call to
    ///   the bounded FIFO `held_queue` and returns `Held`, never returning
    ///   `PEER_RESTARTED` unless `held_queue` overflows.
    pub fn on_ipc_call(
        &mut self,
        caller_pd_id: u32,
        call_id: u64,
        opcode: u32,
        payload: Vec<u8>,
        now_us: u64,
    ) -> Result<IpcIngressDecision, GateError> {
        match self.phase {
            GatePhase::Running => {
                if self.in_flight.contains(&call_id) {
                    return Err(GateError::DuplicateInFlightCall { call_id });
                }
                self.in_flight.push(call_id);
                Ok(IpcIngressDecision::DispatchNow {
                    call_id,
                    generation_epoch: self.active.generation_epoch,
                })
            }
            GatePhase::Draining
            | GatePhase::Quiesced
            | GatePhase::Hydrating
            | GatePhase::RollingBack => {
                if self.held_queue.len() >= self.max_held_calls {
                    self.stats.total_queue_overflows =
                        self.stats.total_queue_overflows.saturating_add(1);
                    return Err(GateError::QueueOverflow {
                        capacity: self.max_held_calls,
                    });
                }

                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);

                self.held_queue.push_back(HeldIpcCall {
                    seq,
                    caller_pd_id,
                    call_id,
                    opcode,
                    enqueued_us: now_us,
                    payload,
                });

                self.stats.total_calls_held = self.stats.total_calls_held.saturating_add(1);
                let depth = self.held_queue.len();
                if depth > self.stats.peak_held_depth {
                    self.stats.peak_held_depth = depth;
                }

                Ok(IpcIngressDecision::Held {
                    seq,
                    queue_depth: depth,
                })
            }
        }
    }

    /// Marks an in-flight IPC request as completed.
    ///
    /// If the gate is `Draining` and this was the final in-flight request, the
    /// gate automatically transitions to `Quiesced`.
    pub fn on_ipc_complete(&mut self, call_id: u64, now_us: u64) -> Result<GatePhase, GateError> {
        let pos = self
            .in_flight
            .iter()
            .position(|&id| id == call_id)
            .ok_or(GateError::UnknownInFlightCall { call_id })?;
        self.in_flight.swap_remove(pos);

        if self.phase == GatePhase::Draining && self.in_flight.is_empty() {
            self.stats.last_drain_duration_us = now_us.saturating_sub(self.drain_started_us);
            self.phase = GatePhase::Quiesced;
        }
        Ok(self.phase)
    }

    /// Begins quiescing the active server for a live hotswap.
    ///
    /// Transitions immediately to `Quiesced` if no requests are in-flight;
    /// otherwise enters `Draining`.
    pub fn begin_quiesce(&mut self, now_us: u64) -> Result<GatePhase, GateError> {
        if self.phase != GatePhase::Running {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Running,
                actual: self.phase,
            });
        }
        self.drain_started_us = now_us;
        if self.in_flight.is_empty() {
            self.stats.last_drain_duration_us = 0;
            self.phase = GatePhase::Quiesced;
        } else {
            self.phase = GatePhase::Draining;
        }
        Ok(self.phase)
    }

    /// Checks drain progress at monotonic timestamp `now_us`.
    ///
    /// Returns `Ok(GatePhase::Quiesced)` once all in-flight calls have drained,
    /// `Ok(GatePhase::Draining)` while still within `max_drain_us`, or
    /// `Err(GateError::DrainTimeout)` once `elapsed_us >= max_drain_us`.
    pub fn poll_drain(&mut self, now_us: u64) -> Result<GatePhase, GateError> {
        if self.phase != GatePhase::Draining {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Draining,
                actual: self.phase,
            });
        }

        let elapsed_us = now_us.saturating_sub(self.drain_started_us);
        if self.in_flight.is_empty() {
            self.stats.last_drain_duration_us = elapsed_us;
            self.phase = GatePhase::Quiesced;
            return Ok(GatePhase::Quiesced);
        }

        if elapsed_us >= self.max_drain_us {
            return Err(GateError::DrainTimeout {
                elapsed_us,
                max_drain_us: self.max_drain_us,
                remaining_in_flight: self.in_flight.len(),
            });
        }

        Ok(GatePhase::Draining)
    }

    /// Aborts a timed-out or cancelled drain, returning the gate to `Running`
    /// and draining all held IPC calls in exact FIFO order so zero callers are dropped.
    pub fn abort_drain_and_replay(&mut self) -> Result<Vec<HeldIpcCall>, GateError> {
        if self.phase != GatePhase::Draining && self.phase != GatePhase::Quiesced {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Draining,
                actual: self.phase,
            });
        }
        self.phase = GatePhase::Running;
        Ok(self.drain_held_fifo())
    }

    /// Validates the exported `SXSX` v1 state capsule, enforces zero capability
    /// inflation, records a rollback snapshot, stages the replacement server ELF
    /// generation, and transitions `Quiesced -> Hydrating`.
    pub fn begin_hydrate(
        &mut self,
        exported_capsule_bytes: Vec<u8>,
        target: SwapTarget,
    ) -> Result<SxsxCapsule, GateError> {
        if self.phase != GatePhase::Quiesced {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Quiesced,
                actual: self.phase,
            });
        }

        // Enforce zero capability inflation on the replacement ELF before decoding/swapping.
        if !ct_eq_32(
            &self.active.capability_mask_hash,
            &target.target_capability_mask_hash,
        ) {
            return Err(GateError::CapabilityInflationRefused);
        }

        // Verify SHA-256 integrity, schema compatibility, and capsule capability hash.
        let capsule = decode_capsule(
            &exported_capsule_bytes,
            target.target_schema_ver,
            &self.active.capability_mask_hash,
        )?;

        if capsule.header.service_id != self.active.service_id {
            return Err(GateError::ServiceIdentityMismatch {
                expected_service_id: self.active.service_id,
                actual_service_id: capsule.header.service_id,
            });
        }
        if capsule.header.generation_epoch != self.active.generation_epoch {
            return Err(GateError::GenerationMismatch {
                expected: self.active.generation_epoch,
                actual: capsule.header.generation_epoch,
            });
        }

        let next_epoch = self.active.generation_epoch.saturating_add(1);
        let candidate = ServerGeneration {
            service_id: self.active.service_id,
            pd_id: self.active.pd_id,
            generation_epoch: next_epoch,
            schema_ver: target.target_schema_ver,
            capability_mask_hash: self.active.capability_mask_hash,
            elf_digest: target.target_elf_digest,
        };

        self.rollback = Some(RollbackSnapshot {
            prior_generation: self.active.clone(),
            prior_capsule_bytes: exported_capsule_bytes,
        });
        self.pending = Some(candidate);
        self.last_failure_reason = None;
        self.phase = GatePhase::Hydrating;

        Ok(capsule)
    }

    /// Commits a hydrated server generation after its post-swap health check.
    ///
    /// - If `health_ok` is `true`: atomically promotes the new generation,
    ///   transitions `Hydrating -> Running`, and returns all `HeldIpcCall`s in
    ///   exact FIFO order with zero duplicates.
    /// - If `health_ok` is `false`: transitions `Hydrating -> RollingBack` and
    ///   returns `Err(GateError::HealthCheckFailed)` so the caller can invoke
    ///   [`QuiesceGate::complete_rollback_and_replay`].
    pub fn commit_swap_and_replay(&mut self, health_ok: bool) -> Result<Vec<HeldIpcCall>, GateError> {
        if self.phase != GatePhase::Hydrating {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Hydrating,
                actual: self.phase,
            });
        }

        if !health_ok {
            const HEALTH_CHECK_FAIL_CODE: u32 = 1;
            self.last_failure_reason = Some(HEALTH_CHECK_FAIL_CODE);
            self.phase = GatePhase::RollingBack;
            return Err(GateError::HealthCheckFailed {
                reason_code: HEALTH_CHECK_FAIL_CODE,
            });
        }

        let new_gen = self.pending.take().ok_or(GateError::NoRollbackSnapshot)?;
        self.active = new_gen;
        self.rollback = None;
        self.stats.total_swaps_committed = self.stats.total_swaps_committed.saturating_add(1);
        self.phase = GatePhase::Running;

        Ok(self.drain_held_fifo())
    }

    /// Signals that the new server failed to hydrate the `SxsxCapsule` and
    /// transitions `Hydrating -> RollingBack`.
    pub fn fail_hydrate(&mut self, reason_code: u32) -> Result<GatePhase, GateError> {
        if self.phase != GatePhase::Hydrating {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::Hydrating,
                actual: self.phase,
            });
        }
        self.last_failure_reason = Some(reason_code);
        self.phase = GatePhase::RollingBack;
        Ok(self.phase)
    }

    /// Completes an instant rollback from `RollingBack` back to `Running`,
    /// restoring the prior server generation and returning both the intact
    /// prior capsule bytes and every held IPC call in exact FIFO order.
    pub fn complete_rollback_and_replay(&mut self) -> Result<RollbackResult, GateError> {
        if self.phase != GatePhase::RollingBack {
            return Err(GateError::InvalidPhase {
                expected: GatePhase::RollingBack,
                actual: self.phase,
            });
        }

        let snapshot = self.rollback.take().ok_or(GateError::NoRollbackSnapshot)?;
        self.pending = None;
        self.active = snapshot.prior_generation.clone();
        self.stats.total_rollbacks = self.stats.total_rollbacks.saturating_add(1);
        self.phase = GatePhase::Running;

        let replayed_calls = self.drain_held_fifo();
        let failure_reason_code = self.last_failure_reason.take().unwrap_or(0);

        Ok(RollbackResult {
            restored_generation: snapshot.prior_generation,
            prior_capsule_bytes: snapshot.prior_capsule_bytes,
            replayed_calls,
            failure_reason_code,
        })
    }

    /// Drains `held_queue` in FIFO order, registers each call as in flight, and
    /// updates replay counters.
    fn drain_held_fifo(&mut self) -> Vec<HeldIpcCall> {
        let count = self.held_queue.len();
        let mut out = Vec::with_capacity(count);
        while let Some(call) = self.held_queue.pop_front() {
            // Replayed calls are dispatched now, so they count as in flight: a
            // later quiesce must wait for them, and their completions must match.
            if !self.in_flight.contains(&call.call_id) {
                self.in_flight.push(call.call_id);
            }
            out.push(call);
        }
        self.stats.total_calls_replayed = self
            .stats
            .total_calls_replayed
            .saturating_add(out.len() as u64);
        out
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_cap_hash() -> [u8; SHA256_DIGEST_LEN] {
        hash_capability_set(&[0x0001_0001, 0x0002_0004, 0x0005_0009])
    }

    fn sample_generation(epoch: u64, elf_seed: u8) -> ServerGeneration {
        ServerGeneration {
            service_id: 0x5345_585F_0000_0042,
            pd_id: 7,
            generation_epoch: epoch,
            schema_ver: 2,
            capability_mask_hash: sample_cap_hash(),
            elf_digest: sha256(&[elf_seed; 16]),
        }
    }

    fn build_sample_capsule(gen: &ServerGeneration, min_reader_ver: u32) -> SxsxCapsule {
        let mut cap = SxsxCapsule::new(
            gen.service_id,
            gen.pd_id,
            gen.generation_epoch,
            gen.schema_ver,
            min_reader_ver,
            gen.capability_mask_hash,
        );
        cap.push_section(0x0001, b"session-table-v2".to_vec())
            .expect("push section 1");
        cap.push_section(0x0002, vec![0xDE, 0xAD, 0xBE, 0xEF, 0x42])
            .expect("push section 2");
        cap
    }

    #[test]
    fn sha256_fips_180_4_known_answer_vectors() {
        // Empty input ""
        let empty = sha256(b"");
        let expected_empty: [u8; 32] = [
            0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14,
            0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
            0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c,
            0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
        ];
        assert_eq!(empty, expected_empty);

        // "abc"
        let abc = sha256(b"abc");
        let expected_abc: [u8; 32] = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea,
            0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22, 0x23,
            0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c,
            0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(abc, expected_abc);

        // Multi-block 448-bit NIST vector
        let msg = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        let multi = sha256(msg);
        let expected_multi: [u8; 32] = [
            0x24, 0x8d, 0x6a, 0x61, 0xd2, 0x06, 0x38, 0xb8,
            0xe5, 0xc0, 0x26, 0x93, 0x0c, 0x3e, 0x60, 0x39,
            0xa3, 0x3c, 0xe4, 0x59, 0x64, 0xff, 0x21, 0x67,
            0xf6, 0xec, 0xed, 0xd4, 0x19, 0xdb, 0x06, 0xc1,
        ];
        assert_eq!(multi, expected_multi);

        // Incremental hashing matches one-shot
        let mut inc = Sha256::new();
        inc.update(&msg[..17]);
        inc.update(&msg[17..41]);
        inc.update(&msg[41..]);
        assert_eq!(inc.finalize(), expected_multi);
    }

    #[test]
    fn sxsx_capsule_v1_encode_decode_roundtrip() {
        let gen = sample_generation(12, 0xAA);
        let capsule = build_sample_capsule(&gen, 1);

        let wire = encode_capsule(&capsule).expect("encode should succeed");
        assert_eq!(wire.len(), capsule.encoded_len().unwrap());
        assert_eq!(&wire[0..4], &SXSX_MAGIC);

        let decoded = decode_capsule(&wire, 2, &gen.capability_mask_hash)
            .expect("decode should succeed");
        assert_eq!(decoded, capsule);
        assert_eq!(decoded.header.section_count, 2);
        assert_eq!(
            decoded.find_section(0x0001).unwrap().payload,
            b"session-table-v2"
        );
        assert_eq!(
            decoded.find_section(0x0002).unwrap().payload,
            vec![0xDE, 0xAD, 0xBE, 0xEF, 0x42]
        );
    }

    #[test]
    fn sxsx_capsule_single_bit_tamper_refused() {
        let gen = sample_generation(3, 0x11);
        let capsule = build_sample_capsule(&gen, 1);
        let wire = encode_capsule(&capsule).expect("encode");

        // 1. Flip 1 bit in header (service_id byte)
        let mut bad_header = wire.clone();
        bad_header[10] ^= 0x01;
        assert_eq!(
            decode_capsule(&bad_header, 2, &gen.capability_mask_hash),
            Err(CapsuleError::IntegrityCheckFailed)
        );

        // 2. Flip 1 bit in TLV payload
        let mut bad_payload = wire.clone();
        let mid = SXSX_HEADER_LEN + SXSX_TLV_HEADER_LEN + 3;
        bad_payload[mid] ^= 0x80;
        assert_eq!(
            decode_capsule(&bad_payload, 2, &gen.capability_mask_hash),
            Err(CapsuleError::IntegrityCheckFailed)
        );

        // 3. Flip 1 bit in SHA-256 trailer
        let mut bad_trailer = wire.clone();
        let last = bad_trailer.len() - 1;
        bad_trailer[last] ^= 0x04;
        assert_eq!(
            decode_capsule(&bad_trailer, 2, &gen.capability_mask_hash),
            Err(CapsuleError::IntegrityCheckFailed)
        );
    }

    #[test]
    fn sxsx_capsule_schema_incompatibility_rejected() {
        let mut gen = sample_generation(5, 0x22);
        gen.schema_ver = 4;
        let capsule = build_sample_capsule(&gen, 3);
        let wire = encode_capsule(&capsule).expect("encode");

        // Reader schema 2 < min_reader_schema_ver 3 -> rejected
        assert_eq!(
            decode_capsule(&wire, 2, &gen.capability_mask_hash),
            Err(CapsuleError::IncompatibleSchema {
                reader_ver: 2,
                min_required: 3,
            })
        );

        // Reader schema 3 == min_reader_schema_ver 3 -> accepted
        assert!(decode_capsule(&wire, 3, &gen.capability_mask_hash).is_ok());

        // Reader schema 5 > min_reader_schema_ver 3 -> accepted
        assert!(decode_capsule(&wire, 5, &gen.capability_mask_hash).is_ok());
    }

    #[test]
    fn sxsx_capsule_capability_inflation_hash_mismatch_refused() {
        let base_caps = hash_capability_set(&[10, 20, 30]);
        let reordered_same_caps = hash_capability_set(&[30, 10, 20, 20]);
        let inflated_caps = hash_capability_set(&[10, 20, 30, 99]);

        assert_eq!(base_caps, reordered_same_caps);
        assert_ne!(base_caps, inflated_caps);

        let mut cap = SxsxCapsule::new(100, 4, 1, 1, 1, inflated_caps);
        cap.push_section(0x10, b"state".to_vec()).unwrap();
        let wire = encode_capsule(&cap).expect("encode");

        // Active server expects base_caps, capsule carries inflated_caps -> refused!
        assert_eq!(
            decode_capsule(&wire, 1, &base_caps),
            Err(CapsuleError::CapabilityInflationMismatch {
                expected: base_caps,
                actual: inflated_caps,
            })
        );
    }

    #[test]
    fn sxsx_capsule_bounds_and_trailing_bytes_enforced() {
        let gen = sample_generation(1, 0x33);
        let capsule = build_sample_capsule(&gen, 1);
        let wire = encode_capsule(&capsule).expect("encode");

        // Truncated capsule
        assert!(matches!(
            decode_capsule(&wire[..40], 2, &gen.capability_mask_hash),
            Err(CapsuleError::TruncatedCapsule { .. })
        ));

        // Craft a valid SHA-256 trailer over a body with 4 trailing garbage bytes
        let body_end = wire.len() - SHA256_DIGEST_LEN;
        let mut with_trailing = wire[..body_end].to_vec();
        with_trailing.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        let new_digest = sha256(&with_trailing);
        with_trailing.extend_from_slice(&new_digest);

        assert_eq!(
            decode_capsule(&with_trailing, 2, &gen.capability_mask_hash),
            Err(CapsuleError::TrailingBytes { count: 4 })
        );

        // Oversized capsule (> 16 MiB) refused on encode
        let mut huge = SxsxCapsule::new(1, 1, 1, 1, 1, gen.capability_mask_hash);
        huge.push_section(1, vec![0u8; MAX_CAPSULE_BYTES]).unwrap();
        assert!(matches!(
            encode_capsule(&huge),
            Err(CapsuleError::CapsuleTooLarge { .. })
        ));
    }

    #[test]
    fn quiesce_gate_drain_hold_and_zero_drop_fifo_replay() {
        let gen1 = sample_generation(1, 0x01);
        let mut gate = QuiesceGate::with_defaults(gen1.clone());

        // 3 in-flight calls while Running
        for cid in 101..=103 {
            let dec = gate
                .on_ipc_call(10, cid, 1, vec![cid as u8], 1_000)
                .expect("dispatch");
            assert_eq!(
                dec,
                IpcIngressDecision::DispatchNow {
                    call_id: cid,
                    generation_epoch: 1,
                }
            );
        }
        assert_eq!(gate.in_flight_count(), 3);

        // Begin quiesce -> Draining
        assert_eq!(gate.begin_quiesce(2_000).unwrap(), GatePhase::Draining);

        // 2 new IPC calls arrive during Draining -> held in FIFO queue
        let h1 = gate.on_ipc_call(21, 201, 7, b"req-1".to_vec(), 2_100).unwrap();
        let h2 = gate.on_ipc_call(22, 202, 7, b"req-2".to_vec(), 2_200).unwrap();
        assert_eq!(h1, IpcIngressDecision::Held { seq: 1, queue_depth: 1 });
        assert_eq!(h2, IpcIngressDecision::Held { seq: 2, queue_depth: 2 });

        // Complete in-flight calls; final completion transitions to Quiesced
        assert_eq!(gate.on_ipc_complete(101, 2_300).unwrap(), GatePhase::Draining);
        assert_eq!(gate.on_ipc_complete(102, 2_400).unwrap(), GatePhase::Draining);
        assert_eq!(gate.on_ipc_complete(103, 2_500).unwrap(), GatePhase::Quiesced);
        assert_eq!(gate.stats().last_drain_duration_us, 500);

        // 1 call arrives during Quiesced -> held
        let h3 = gate.on_ipc_call(23, 203, 8, b"req-3".to_vec(), 2_600).unwrap();
        assert_eq!(h3, IpcIngressDecision::Held { seq: 3, queue_depth: 3 });

        // Export capsule & begin hydrate with replacement ELF
        let exported = build_sample_capsule(&gen1, 2);
        let wire = encode_capsule(&exported).unwrap();
        let target = SwapTarget {
            target_elf_digest: sha256(b"server-elf-v2"),
            target_schema_ver: 2,
            target_capability_mask_hash: gen1.capability_mask_hash,
        };
        let hydrated = gate.begin_hydrate(wire, target.clone()).unwrap();
        assert_eq!(hydrated, exported);
        assert_eq!(gate.phase(), GatePhase::Hydrating);

        // 2 more calls arrive during Hydrating -> held
        let h4 = gate.on_ipc_call(24, 204, 9, b"req-4".to_vec(), 2_700).unwrap();
        let h5 = gate.on_ipc_call(25, 205, 9, b"req-5".to_vec(), 2_800).unwrap();
        assert_eq!(h4, IpcIngressDecision::Held { seq: 4, queue_depth: 4 });
        assert_eq!(h5, IpcIngressDecision::Held { seq: 5, queue_depth: 5 });

        // Health check passes -> commit & replay all 5 calls in exact FIFO order
        let replayed = gate.commit_swap_and_replay(true).unwrap();
        assert_eq!(gate.phase(), GatePhase::Running);
        assert_eq!(gate.active_generation().generation_epoch, 2);
        assert_eq!(gate.active_generation().elf_digest, target.target_elf_digest);
        assert_eq!(gate.held_count(), 0);

        let seqs: Vec<u64> = replayed.iter().map(|c| c.seq).collect();
        let cids: Vec<u64> = replayed.iter().map(|c| c.call_id).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
        assert_eq!(cids, vec![201, 202, 203, 204, 205]);
        assert_eq!(gate.stats().total_swaps_committed, 1);
        assert_eq!(gate.stats().total_calls_held, 5);
        assert_eq!(gate.stats().total_calls_replayed, 5);
        assert_eq!(gate.stats().total_queue_overflows, 0);
    }

    #[test]
    fn quiesce_gate_immediate_quiesce_when_idle() {
        let gen1 = sample_generation(1, 0x05);
        let mut gate = QuiesceGate::with_defaults(gen1);
        assert_eq!(gate.begin_quiesce(10_000).unwrap(), GatePhase::Quiesced);
        assert_eq!(gate.stats().last_drain_duration_us, 0);
    }

    #[test]
    fn quiesce_gate_drain_timeout_and_abort_preserves_held_calls() {
        let gen1 = sample_generation(1, 0x09);
        let mut gate = QuiesceGate::new(gen1, 2_000, 64);

        // One wedged in-flight request
        gate.on_ipc_call(1, 500, 1, vec![], 1_000).unwrap();
        assert_eq!(gate.begin_quiesce(1_500).unwrap(), GatePhase::Draining);

        // Two calls held while draining
        gate.on_ipc_call(2, 501, 2, b"a".to_vec(), 2_000).unwrap();
        gate.on_ipc_call(3, 502, 2, b"b".to_vec(), 2_500).unwrap();

        // Still within 2_000 us window
        assert_eq!(gate.poll_drain(3_499).unwrap(), GatePhase::Draining);

        // At 3_500 us (elapsed == 2_000 us) -> DrainTimeout
        assert_eq!(
            gate.poll_drain(3_500),
            Err(GateError::DrainTimeout {
                elapsed_us: 2_000,
                max_drain_us: 2_000,
                remaining_in_flight: 1,
            })
        );

        // Abort drain back to Running and replay held calls with zero drops
        let replayed = gate.abort_drain_and_replay().unwrap();
        assert_eq!(gate.phase(), GatePhase::Running);
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].call_id, 501);
        assert_eq!(replayed[1].call_id, 502);
    }

    #[test]
    fn quiesce_gate_queue_overflow_is_only_rejection_path() {
        let gen1 = sample_generation(1, 0x0B);
        let mut gate = QuiesceGate::new(gen1, 2_000, 2);

        assert_eq!(gate.begin_quiesce(100).unwrap(), GatePhase::Quiesced);
        assert!(gate.on_ipc_call(1, 1, 1, vec![], 101).is_ok());
        assert!(gate.on_ipc_call(1, 2, 1, vec![], 102).is_ok());

        // 3rd call exceeds bounded queue capacity 2 -> QueueOverflow
        assert_eq!(
            gate.on_ipc_call(1, 3, 1, vec![], 103),
            Err(GateError::QueueOverflow { capacity: 2 })
        );
        assert_eq!(gate.stats().total_queue_overflows, 1);
        assert_eq!(gate.held_count(), 2);

        // Already-held calls remain intact
        let replayed = gate.abort_drain_and_replay().unwrap();
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].call_id, 1);
        assert_eq!(replayed[1].call_id, 2);
    }

    #[test]
    fn quiesce_gate_capability_inflation_blocked_before_swap() {
        let gen1 = sample_generation(1, 0x0C);
        let mut gate = QuiesceGate::with_defaults(gen1.clone());
        assert_eq!(gate.begin_quiesce(500).unwrap(), GatePhase::Quiesced);

        let wire = encode_capsule(&build_sample_capsule(&gen1, 2)).unwrap();
        let inflated_target = SwapTarget {
            target_elf_digest: sha256(b"rogue-elf"),
            target_schema_ver: 2,
            target_capability_mask_hash: hash_capability_set(&[0xFFFF_FFFF]),
        };

        assert_eq!(
            gate.begin_hydrate(wire, inflated_target),
            Err(GateError::CapabilityInflationRefused)
        );
        // Gate remains cleanly in Quiesced and active generation untouched
        assert_eq!(gate.phase(), GatePhase::Quiesced);
        assert_eq!(gate.active_generation(), &gen1);
    }

    #[test]
    fn quiesce_gate_failed_hydrate_instant_rollback_preserves_all_callers() {
        let gen1 = sample_generation(4, 0x44);
        let mut gate = QuiesceGate::with_defaults(gen1.clone());

        assert_eq!(gate.begin_quiesce(1_000).unwrap(), GatePhase::Quiesced);
        gate.on_ipc_call(10, 901, 3, b"alpha".to_vec(), 1_010).unwrap();

        let capsule = build_sample_capsule(&gen1, 2);
        let wire = encode_capsule(&capsule).unwrap();
        let target = SwapTarget {
            target_elf_digest: sha256(b"broken-hydrate-elf"),
            target_schema_ver: 2,
            target_capability_mask_hash: gen1.capability_mask_hash,
        };

        gate.begin_hydrate(wire.clone(), target).unwrap();
        gate.on_ipc_call(11, 902, 4, b"beta".to_vec(), 1_020).unwrap();

        // New server fails hydration -> RollingBack
        assert_eq!(gate.fail_hydrate(0xE1).unwrap(), GatePhase::RollingBack);
        // Call arriving even during RollingBack is still held without dropping
        gate.on_ipc_call(12, 903, 5, b"gamma".to_vec(), 1_030).unwrap();

        let rb = gate.complete_rollback_and_replay().unwrap();
        assert_eq!(gate.phase(), GatePhase::Running);
        assert_eq!(rb.restored_generation, gen1);
        assert_eq!(gate.active_generation(), &gen1);
        assert_eq!(rb.failure_reason_code, 0xE1);
        assert_eq!(rb.prior_capsule_bytes, wire);

        // Prior capsule bytes decode cleanly for re-hydration
        let restored_cap = decode_capsule(
            &rb.prior_capsule_bytes,
            gen1.schema_ver,
            &gen1.capability_mask_hash,
        )
        .unwrap();
        assert_eq!(restored_cap, capsule);

        // All 3 held callers replayed in exact FIFO order
        let ids: Vec<u64> = rb.replayed_calls.iter().map(|c| c.call_id).collect();
        assert_eq!(ids, vec![901, 902, 903]);
        assert_eq!(gate.stats().total_rollbacks, 1);
        assert_eq!(gate.stats().total_swaps_committed, 0);
        assert_eq!(gate.stats().total_calls_replayed, 3);
    }

    #[test]
    fn quiesce_gate_failed_health_check_triggers_rollback_zero_drop() {
        let gen1 = sample_generation(9, 0x99);
        let mut gate = QuiesceGate::with_defaults(gen1.clone());

        assert_eq!(gate.begin_quiesce(5_000).unwrap(), GatePhase::Quiesced);
        let wire = encode_capsule(&build_sample_capsule(&gen1, 2)).unwrap();
        let target = SwapTarget {
            target_elf_digest: sha256(b"unhealthy-elf"),
            target_schema_ver: 2,
            target_capability_mask_hash: gen1.capability_mask_hash,
        };
        gate.begin_hydrate(wire, target).unwrap();
        gate.on_ipc_call(50, 777, 1, b"ping".to_vec(), 5_100).unwrap();

        // Post-swap health check fails -> RollingBack
        assert_eq!(
            gate.commit_swap_and_replay(false),
            Err(GateError::HealthCheckFailed { reason_code: 1 })
        );
        assert_eq!(gate.phase(), GatePhase::RollingBack);

        let rb = gate.complete_rollback_and_replay().unwrap();
        assert_eq!(gate.phase(), GatePhase::Running);
        assert_eq!(gate.active_generation().generation_epoch, 9);
        assert_eq!(rb.replayed_calls.len(), 1);
        assert_eq!(rb.replayed_calls[0].call_id, 777);
    }

    #[test]
    fn replayed_calls_are_in_flight_until_completed() {
        let gen1 = sample_generation(1, 0x20);
        let mut gate = QuiesceGate::with_defaults(gen1.clone());
        assert_eq!(gate.begin_quiesce(1_000).unwrap(), GatePhase::Quiesced);
        gate.on_ipc_call(3, 901, 1, b"held".to_vec(), 1_100).unwrap();

        let wire = encode_capsule(&build_sample_capsule(&gen1, 2)).unwrap();
        let target = SwapTarget {
            target_elf_digest: sha256(b"elf-v2"),
            target_schema_ver: 2,
            target_capability_mask_hash: gen1.capability_mask_hash,
        };
        gate.begin_hydrate(wire, target).unwrap();
        let replayed = gate.commit_swap_and_replay(true).unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!(gate.in_flight_count(), 1);

        // A new quiesce must wait for the replayed call, whose completion is known.
        assert_eq!(gate.begin_quiesce(2_000).unwrap(), GatePhase::Draining);
        assert_eq!(gate.on_ipc_complete(901, 2_100).unwrap(), GatePhase::Quiesced);
    }

    #[test]
    fn quiesce_gate_multi_generation_sequential_hotswaps() {
        let gen1 = sample_generation(1, 0x10);
        let mut gate = QuiesceGate::with_defaults(gen1);

        for step in 1u64..=3 {
            let active = gate.active_generation().clone();
            assert_eq!(active.generation_epoch, step);

            assert_eq!(
                gate.begin_quiesce(step * 10_000).unwrap(),
                GatePhase::Quiesced
            );
            gate.on_ipc_call(1, step * 100 + 1, 1, vec![step as u8], step * 10_000 + 1)
                .unwrap();
            gate.on_ipc_call(1, step * 100 + 2, 1, vec![step as u8], step * 10_000 + 2)
                .unwrap();

            let wire = encode_capsule(&build_sample_capsule(&active, 2)).unwrap();
            let target = SwapTarget {
                target_elf_digest: sha256(&[step as u8; 8]),
                target_schema_ver: 2,
                target_capability_mask_hash: active.capability_mask_hash,
            };
            gate.begin_hydrate(wire, target).unwrap();
            let replayed = gate.commit_swap_and_replay(true).unwrap();
            assert_eq!(replayed.len(), 2);
            assert_eq!(replayed[0].call_id, step * 100 + 1);
            assert_eq!(replayed[1].call_id, step * 100 + 2);
            // The replayed calls run on the new generation; they finish before
            // the next swap can quiesce.
            assert_eq!(gate.in_flight_count(), 2);
            for call in &replayed {
                gate.on_ipc_complete(call.call_id, step * 10_000 + 50).unwrap();
            }
        }

        assert_eq!(gate.active_generation().generation_epoch, 4);
        assert_eq!(gate.stats().total_swaps_committed, 3);
        assert_eq!(gate.stats().total_calls_held, 6);
        assert_eq!(gate.stats().total_calls_replayed, 6);
        assert_eq!(gate.stats().total_rollbacks, 0);
    }
}
