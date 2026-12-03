// SPDX-License-Identifier: GPL-3.0-only
//! X9 (`SXP9` / `SXUI`) Wire Protocol Codec for Tether and SexOS.
//!
//! `#![no_std]`-compatible, zero-panic codec implementing SexOS's canonical
//! multiplexed remote protocol:
//! - **32-byte `SXP9` [`FrameHeader`]** with magic `*b"SXP9"`, version, flags
//!   (`COMPOUND | RESPONSE | PKU_HANDOFF | STREAM_PUSH | ENCRYPTED | COMPRESSED`),
//!   sequence number, stream ID, payload length, and 64-bit FNV-1a checksum.
//! - **16-byte [`OpHeader`]** covering all 12 X9 operations (`Attach`, `Walk`,
//!   `Mount`, `Read`, `Write`, `StreamSub`, `StreamData`, `CapGrant`,
//!   `HashFetch`, `HashChunk`, `Clunk`, `Stat`).
//! - **[`CompoundBatch`]**: packs multiple ops (e.g., `Walk + Stat + Read`)
//!   into a single `SXP9` frame (1 RTT instead of 3 RTTs) with strict length
//!   and bounds validation.
//! - **`SXUI` binary scene-graph codec** ([`SxuiHeader`] 16 bytes, [`UiNode`]
//!   32 bytes) enforcing the invariant: *"bytes are presentation data, never
//!   capability authority"*.

extern crate alloc;

use alloc::vec::Vec;

/// Canonical `SXP9` frame magic bytes.
pub const SXP_MAGIC: [u8; 4] = *b"SXP9";
/// Current `SXP9` wire protocol version.
pub const SXP_VERSION: u16 = 1;
/// Exact encoded byte size of [`FrameHeader`].
pub const FRAME_HEADER_LEN: usize = 32;
/// Exact encoded byte size of [`OpHeader`].
pub const OP_HEADER_LEN: usize = 16;
/// Maximum permitted `SXP9` payload size (1 MiB) to bound memory use.
pub const MAX_FRAME_PAYLOAD: usize = 1024 * 1024;
/// Maximum number of operations packed into one [`CompoundBatch`] frame.
pub const MAX_COMPOUND_OPS: usize = 32;

/// Canonical `SXUI` scene-graph magic bytes.
pub const UI_MAGIC: [u8; 4] = *b"SXUI";
/// Current `SXUI` scene-graph wire version.
pub const SXUI_VERSION: u16 = 1;
/// Exact encoded byte size of [`SxuiHeader`].
pub const SXUI_HEADER_LEN: usize = 16;
/// Exact encoded byte size of [`UiNode`].
pub const UI_NODE_LEN: usize = 32;
/// Maximum permitted UI nodes in a single `SXUI` scene graph.
pub const MAX_UI_NODES: usize = 4096;
/// Maximum permitted presentation string pool size (256 KiB).
pub const MAX_UI_STRING_POOL: usize = 256 * 1024;
/// Sentinel `parent_id` indicating a root node in an `SXUI` scene graph.
pub const UI_ROOT_PARENT: u32 = u32::MAX;

/// 64-bit FNV-1a offset basis.
pub const FNV1A64_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// 64-bit FNV-1a prime.
pub const FNV1A64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Computes incremental 64-bit FNV-1a over `bytes` starting from `state`.
#[inline]
pub const fn fnv1a64_update(mut state: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        state ^= bytes[i] as u64;
        state = state.wrapping_mul(FNV1A64_PRIME);
        i += 1;
    }
    state
}

/// Computes 64-bit FNV-1a over `bytes`.
#[inline]
pub const fn fnv1a64(bytes: &[u8]) -> u64 {
    fnv1a64_update(FNV1A64_OFFSET, bytes)
}

/// Errors returned by the zero-panic X9 / `SXUI` wire codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X9Error {
    /// Input buffer is shorter than required for a header or payload.
    Truncated,
    /// Output buffer is too small to hold the encoded bytes.
    BufferTooSmall,
    /// Frame or scene-graph magic bytes do not match.
    InvalidMagic,
    /// Unsupported wire protocol version.
    UnsupportedVersion(u16),
    /// Reserved or unrecognized flag bits were set.
    InvalidFlags(u16),
    /// Reserved header field was non-zero.
    NonZeroReserved,
    /// Payload length exceeds [`MAX_FRAME_PAYLOAD`].
    PayloadTooLarge(usize),
    /// FNV-1a checksum mismatch.
    ChecksumMismatch { expected: u64, actual: u64 },
    /// Unknown or invalid `OpCode` discriminant.
    InvalidOpCode(u16),
    /// Compound batch is empty or exceeds [`MAX_COMPOUND_OPS`].
    InvalidCompoundCount(u32),
    /// Compound batch flag missing or trailing bytes after compound ops.
    MalformedCompound,
    /// Arithmetic overflow during bounds calculation.
    LengthOverflow,
    /// Unknown `UiNodeKind` discriminant.
    InvalidUiNodeKind(u16),
    /// Scene graph violates presentation-only security invariant.
    PresentationAuthorityViolation,
    /// Scene graph node count or string pool exceeds bounds.
    SceneTooLarge,
    /// `UiNode` text range is out of bounds, invalid UTF-8, or contains NUL.
    InvalidUiText,
    /// `UiNode` parent reference is invalid or self-referential.
    InvalidUiParent(u32),
}

/// Bitmask flags carried in [`FrameHeader::flags`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameFlags(pub u16);

impl FrameFlags {
    pub const EMPTY: Self = Self(0);
    /// Payload contains a [`CompoundBatch`] of multiple operations.
    pub const COMPOUND: Self = Self(1 << 0);
    /// Frame is a response rather than a request.
    pub const RESPONSE: Self = Self(1 << 1);
    /// Frame carries a PKU domain handoff hint (disallowed on `SXUI` frames).
    pub const PKU_HANDOFF: Self = Self(1 << 2);
    /// Frame is a server-initiated stream push.
    pub const STREAM_PUSH: Self = Self(1 << 3);
    /// Payload is AEAD-encrypted.
    pub const ENCRYPTED: Self = Self(1 << 4);
    /// Payload is compressed.
    pub const COMPRESSED: Self = Self(1 << 5);

    pub const KNOWN_MASK: u16 = Self::COMPOUND.0
        | Self::RESPONSE.0
        | Self::PKU_HANDOFF.0
        | Self::STREAM_PUSH.0
        | Self::ENCRYPTED.0
        | Self::COMPRESSED.0;

    #[inline]
    pub const fn from_bits(bits: u16) -> Result<Self, X9Error> {
        if (bits & !Self::KNOWN_MASK) != 0 {
            Err(X9Error::InvalidFlags(bits))
        } else {
            Ok(Self(bits))
        }
    }

    #[inline]
    pub const fn bits(self) -> u16 {
        self.0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

/// Canonical 32-byte `SXP9` frame header (little-endian on the wire).
///
/// Layout:
/// - `[0..4]`:   `magic` (`*b"SXP9"`)
/// - `[4..6]`:   `version` (`SXP_VERSION`)
/// - `[6..8]`:   `flags` ([`FrameFlags`])
/// - `[8..12]`:  `seq`
/// - `[12..16]`: `stream_id`
/// - `[16..20]`: `payload_len`
/// - `[20..24]`: `reserved` (must be `0`)
/// - `[24..32]`: `fnv1a_checksum` (64-bit FNV-1a over `[0..24] || payload`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub flags: FrameFlags,
    pub seq: u32,
    pub stream_id: u32,
    pub payload_len: u32,
    pub reserved: u32,
    pub fnv1a_checksum: u64,
}

impl FrameHeader {
    /// Creates a new `SXP9` frame header with checksum initialized to `0`.
    pub const fn new(flags: FrameFlags, seq: u32, stream_id: u32, payload_len: u32) -> Self {
        Self {
            magic: SXP_MAGIC,
            version: SXP_VERSION,
            flags,
            seq,
            stream_id,
            payload_len,
            reserved: 0,
            fnv1a_checksum: 0,
        }
    }

    /// Writes the first 24 checksum-covered header bytes into `prefix`.
    fn write_prefix(&self, prefix: &mut [u8; 24]) {
        prefix[0..4].copy_from_slice(&self.magic);
        prefix[4..6].copy_from_slice(&self.version.to_le_bytes());
        prefix[6..8].copy_from_slice(&self.flags.0.to_le_bytes());
        prefix[8..12].copy_from_slice(&self.seq.to_le_bytes());
        prefix[12..16].copy_from_slice(&self.stream_id.to_le_bytes());
        prefix[16..20].copy_from_slice(&self.payload_len.to_le_bytes());
        prefix[20..24].copy_from_slice(&self.reserved.to_le_bytes());
    }

    /// Computes the 64-bit FNV-1a checksum over header bytes `[0..24]` and `payload`.
    pub fn compute_checksum(&self, payload: &[u8]) -> u64 {
        let mut prefix = [0u8; 24];
        self.write_prefix(&mut prefix);
        let h = fnv1a64_update(FNV1A64_OFFSET, &prefix);
        fnv1a64_update(h, payload)
    }

    /// Verifies `self.fnv1a_checksum` against `payload`.
    pub fn verify_checksum(&self, payload: &[u8]) -> Result<(), X9Error> {
        let actual = self.compute_checksum(payload);
        if actual != self.fnv1a_checksum {
            return Err(X9Error::ChecksumMismatch {
                expected: self.fnv1a_checksum,
                actual,
            });
        }
        Ok(())
    }

    /// Encodes the 32-byte header into `out`.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        if out.len() < FRAME_HEADER_LEN {
            return Err(X9Error::BufferTooSmall);
        }
        if self.magic != SXP_MAGIC {
            return Err(X9Error::InvalidMagic);
        }
        if self.version != SXP_VERSION {
            return Err(X9Error::UnsupportedVersion(self.version));
        }
        let _ = FrameFlags::from_bits(self.flags.0)?;
        if self.reserved != 0 {
            return Err(X9Error::NonZeroReserved);
        }
        if (self.payload_len as usize) > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(self.payload_len as usize));
        }

        let mut prefix = [0u8; 24];
        self.write_prefix(&mut prefix);
        out[0..24].copy_from_slice(&prefix);
        out[24..32].copy_from_slice(&self.fnv1a_checksum.to_le_bytes());
        Ok(FRAME_HEADER_LEN)
    }

    /// Decodes a 32-byte `SXP9` header from `buf`.
    pub fn decode(buf: &[u8]) -> Result<Self, X9Error> {
        if buf.len() < FRAME_HEADER_LEN {
            return Err(X9Error::Truncated);
        }
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        if magic != SXP_MAGIC {
            return Err(X9Error::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != SXP_VERSION {
            return Err(X9Error::UnsupportedVersion(version));
        }
        let flags = FrameFlags::from_bits(u16::from_le_bytes([buf[6], buf[7]]))?;
        let seq = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let stream_id = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let payload_len = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
        let reserved = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
        let fnv1a_checksum = u64::from_le_bytes([
            buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31],
        ]);

        if reserved != 0 {
            return Err(X9Error::NonZeroReserved);
        }
        if (payload_len as usize) > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(payload_len as usize));
        }

        Ok(Self {
            magic,
            version,
            flags,
            seq,
            stream_id,
            payload_len,
            reserved,
            fnv1a_checksum,
        })
    }
}

/// Encodes a complete `SXP9` frame (header + payload) into `out`, automatically
/// populating `payload_len` and `fnv1a_checksum`.
pub fn encode_frame(
    flags: FrameFlags,
    seq: u32,
    stream_id: u32,
    payload: &[u8],
    out: &mut [u8],
) -> Result<usize, X9Error> {
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(X9Error::PayloadTooLarge(payload.len()));
    }
    let total = FRAME_HEADER_LEN
        .checked_add(payload.len())
        .ok_or(X9Error::LengthOverflow)?;
    if out.len() < total {
        return Err(X9Error::BufferTooSmall);
    }

    let mut hdr = FrameHeader::new(flags, seq, stream_id, payload.len() as u32);
    hdr.fnv1a_checksum = hdr.compute_checksum(payload);
    hdr.encode(&mut out[..FRAME_HEADER_LEN])?;
    out[FRAME_HEADER_LEN..total].copy_from_slice(payload);
    Ok(total)
}

/// Decodes and checksum-verifies a complete `SXP9` frame from `buf`, returning
/// `(header, payload_slice, total_bytes_consumed)`.
pub fn decode_frame(buf: &[u8]) -> Result<(FrameHeader, &[u8], usize), X9Error> {
    let hdr = FrameHeader::decode(buf)?;
    let payload_len = hdr.payload_len as usize;
    let total = FRAME_HEADER_LEN
        .checked_add(payload_len)
        .ok_or(X9Error::LengthOverflow)?;
    if buf.len() < total {
        return Err(X9Error::Truncated);
    }
    let payload = &buf[FRAME_HEADER_LEN..total];
    hdr.verify_checksum(payload)?;
    Ok((hdr, payload, total))
}

/// Canonical X9 operation codes carried in [`OpHeader`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum OpCode {
    Attach = 1,
    Walk = 2,
    Mount = 3,
    Read = 4,
    Write = 5,
    StreamSub = 6,
    StreamData = 7,
    CapGrant = 8,
    HashFetch = 9,
    HashChunk = 10,
    Clunk = 11,
    Stat = 12,
}

impl OpCode {
    #[inline]
    pub const fn from_u16(raw: u16) -> Result<Self, X9Error> {
        match raw {
            1 => Ok(Self::Attach),
            2 => Ok(Self::Walk),
            3 => Ok(Self::Mount),
            4 => Ok(Self::Read),
            5 => Ok(Self::Write),
            6 => Ok(Self::StreamSub),
            7 => Ok(Self::StreamData),
            8 => Ok(Self::CapGrant),
            9 => Ok(Self::HashFetch),
            10 => Ok(Self::HashChunk),
            11 => Ok(Self::Clunk),
            12 => Ok(Self::Stat),
            other => Err(X9Error::InvalidOpCode(other)),
        }
    }

    #[inline]
    pub const fn as_u16(self) -> u16 {
        self as u16
    }
}

/// Canonical 16-byte X9 operation header (little-endian on the wire).
///
/// Layout:
/// - `[0..2]`:   `opcode` ([`OpCode`])
/// - `[2..4]`:   `op_flags`
/// - `[4..8]`:   `fid`
/// - `[8..12]`:  `body_len`
/// - `[12..16]`: `aux` (op-specific tag: e.g. `new_fid`, status, chunk index)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpHeader {
    pub opcode: OpCode,
    pub op_flags: u16,
    pub fid: u32,
    pub body_len: u32,
    pub aux: u32,
}

impl OpHeader {
    pub const fn new(opcode: OpCode, op_flags: u16, fid: u32, body_len: u32, aux: u32) -> Self {
        Self {
            opcode,
            op_flags,
            fid,
            body_len,
            aux,
        }
    }

    /// Encodes this 16-byte operation header into `out`.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        if out.len() < OP_HEADER_LEN {
            return Err(X9Error::BufferTooSmall);
        }
        if (self.body_len as usize) > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(self.body_len as usize));
        }
        out[0..2].copy_from_slice(&self.opcode.as_u16().to_le_bytes());
        out[2..4].copy_from_slice(&self.op_flags.to_le_bytes());
        out[4..8].copy_from_slice(&self.fid.to_le_bytes());
        out[8..12].copy_from_slice(&self.body_len.to_le_bytes());
        out[12..16].copy_from_slice(&self.aux.to_le_bytes());
        Ok(OP_HEADER_LEN)
    }

    /// Decodes a 16-byte operation header from `buf`.
    pub fn decode(buf: &[u8]) -> Result<Self, X9Error> {
        if buf.len() < OP_HEADER_LEN {
            return Err(X9Error::Truncated);
        }
        let opcode = OpCode::from_u16(u16::from_le_bytes([buf[0], buf[1]]))?;
        let op_flags = u16::from_le_bytes([buf[2], buf[3]]);
        let fid = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let body_len = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let aux = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        if (body_len as usize) > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(body_len as usize));
        }
        Ok(Self {
            opcode,
            op_flags,
            fid,
            body_len,
            aux,
        })
    }
}

/// Zero-copy view of one decoded operation inside a [`CompoundBatch`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodedOp<'a> {
    pub header: OpHeader,
    pub body: &'a [u8],
}

/// Compound batch builder packing multiple X9 operations into a single `SXP9`
/// frame (`FLAG_COMPOUND`) so multi-step sequences such as `Walk + Stat + Read`
/// complete in 1 RTT instead of 3 RTTs.
///
/// Wire payload layout:
/// - `[0..4]`: `op_count: u32` (little-endian, `1..=MAX_COMPOUND_OPS`)
/// - Repeated `op_count` times: `[OpHeader (16 bytes) || body (body_len bytes)]`
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompoundBatch {
    ops: Vec<(OpHeader, Vec<u8>)>,
}

impl CompoundBatch {
    pub const fn new() -> Self {
        Self { ops: Vec::new() }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Appends an operation and its body to the batch.
    pub fn push(
        &mut self,
        opcode: OpCode,
        op_flags: u16,
        fid: u32,
        aux: u32,
        body: &[u8],
    ) -> Result<(), X9Error> {
        if self.ops.len() >= MAX_COMPOUND_OPS {
            return Err(X9Error::InvalidCompoundCount((self.ops.len() + 1) as u32));
        }
        if body.len() > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(body.len()));
        }
        let next_payload = self
            .encoded_payload_len()?
            .checked_add(OP_HEADER_LEN)
            .and_then(|v| v.checked_add(body.len()))
            .ok_or(X9Error::LengthOverflow)?;
        if next_payload > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(next_payload));
        }
        let header = OpHeader::new(opcode, op_flags, fid, body.len() as u32, aux);
        self.ops.push((header, body.to_vec()));
        Ok(())
    }

    /// Convenience builder for the canonical 1-RTT `Walk + Stat + Read` batch.
    pub fn walk_stat_read(
        root_fid: u32,
        target_fid: u32,
        path: &[u8],
        read_offset: u64,
        read_count: u32,
    ) -> Result<Self, X9Error> {
        let mut batch = Self::new();
        // 1. Walk: fid = root_fid, aux = target_fid, body = path bytes
        batch.push(OpCode::Walk, 0, root_fid, target_fid, path)?;
        // 2. Stat: fid = target_fid, empty body
        batch.push(OpCode::Stat, 0, target_fid, 0, &[])?;
        // 3. Read: fid = target_fid, aux = read_count, body = 8-byte LE offset
        batch.push(
            OpCode::Read,
            0,
            target_fid,
            read_count,
            &read_offset.to_le_bytes(),
        )?;
        Ok(batch)
    }

    /// Returns the encoded compound payload byte length (excluding the 32-byte `FrameHeader`).
    pub fn encoded_payload_len(&self) -> Result<usize, X9Error> {
        let mut len: usize = 4; // u32 op_count
        for (hdr, body) in &self.ops {
            if body.len() != hdr.body_len as usize {
                return Err(X9Error::MalformedCompound);
            }
            len = len
                .checked_add(OP_HEADER_LEN)
                .and_then(|v| v.checked_add(body.len()))
                .ok_or(X9Error::LengthOverflow)?;
        }
        Ok(len)
    }

    /// Encodes the compound payload into `out`.
    pub fn encode_payload(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        if self.ops.is_empty() || self.ops.len() > MAX_COMPOUND_OPS {
            return Err(X9Error::InvalidCompoundCount(self.ops.len() as u32));
        }
        let needed = self.encoded_payload_len()?;
        if needed > MAX_FRAME_PAYLOAD {
            return Err(X9Error::PayloadTooLarge(needed));
        }
        if out.len() < needed {
            return Err(X9Error::BufferTooSmall);
        }

        out[0..4].copy_from_slice(&(self.ops.len() as u32).to_le_bytes());
        let mut cursor = 4usize;
        for (hdr, body) in &self.ops {
            hdr.encode(&mut out[cursor..cursor + OP_HEADER_LEN])?;
            cursor += OP_HEADER_LEN;
            out[cursor..cursor + body.len()].copy_from_slice(body);
            cursor += body.len();
        }
        Ok(cursor)
    }

    /// Encodes this batch as a complete `SXP9` frame with `FrameFlags::COMPOUND` set.
    pub fn encode_frame(
        &self,
        seq: u32,
        stream_id: u32,
        extra_flags: FrameFlags,
        out: &mut [u8],
    ) -> Result<usize, X9Error> {
        let payload_len = self.encoded_payload_len()?;
        let total = FRAME_HEADER_LEN
            .checked_add(payload_len)
            .ok_or(X9Error::LengthOverflow)?;
        if out.len() < total {
            return Err(X9Error::BufferTooSmall);
        }
        let written = self.encode_payload(&mut out[FRAME_HEADER_LEN..total])?;
        if written != payload_len {
            return Err(X9Error::MalformedCompound);
        }
        let flags = extra_flags.union(FrameFlags::COMPOUND);
        let mut hdr = FrameHeader::new(flags, seq, stream_id, payload_len as u32);
        hdr.fnv1a_checksum = hdr.compute_checksum(&out[FRAME_HEADER_LEN..total]);
        hdr.encode(&mut out[..FRAME_HEADER_LEN])?;
        Ok(total)
    }

    /// Validates a compound payload strictly and returns a zero-copy iterator
    /// over its [`DecodedOp`] entries.
    pub fn decode_payload(payload: &[u8]) -> Result<CompoundIter<'_>, X9Error> {
        if payload.len() < 4 {
            return Err(X9Error::Truncated);
        }
        let count = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        if count == 0 || (count as usize) > MAX_COMPOUND_OPS {
            return Err(X9Error::InvalidCompoundCount(count));
        }

        // Full upfront bounds validation so iteration is guaranteed infallible.
        let mut cursor = 4usize;
        for _ in 0..count {
            if payload.len().saturating_sub(cursor) < OP_HEADER_LEN {
                return Err(X9Error::Truncated);
            }
            let hdr = OpHeader::decode(&payload[cursor..cursor + OP_HEADER_LEN])?;
            cursor = cursor
                .checked_add(OP_HEADER_LEN)
                .ok_or(X9Error::LengthOverflow)?;
            let body_end = cursor
                .checked_add(hdr.body_len as usize)
                .ok_or(X9Error::LengthOverflow)?;
            if body_end > payload.len() {
                return Err(X9Error::Truncated);
            }
            cursor = body_end;
        }
        if cursor != payload.len() {
            return Err(X9Error::MalformedCompound);
        }

        Ok(CompoundIter {
            payload,
            cursor: 4,
            remaining: count,
        })
    }

    /// Decodes a complete `SXP9` compound frame, verifying `FLAG_COMPOUND`,
    /// FNV-1a checksum, and exact operation bounds.
    pub fn decode_frame(buf: &[u8]) -> Result<(FrameHeader, CompoundIter<'_>, usize), X9Error> {
        let (hdr, payload, total) = decode_frame(buf)?;
        if !hdr.flags.contains(FrameFlags::COMPOUND) {
            return Err(X9Error::MalformedCompound);
        }
        let iter = Self::decode_payload(payload)?;
        Ok((hdr, iter, total))
    }
}

/// Zero-copy iterator over validated operations inside a [`CompoundBatch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompoundIter<'a> {
    payload: &'a [u8],
    cursor: usize,
    remaining: u32,
}

impl<'a> CompoundIter<'a> {
    #[inline]
    pub const fn remaining(&self) -> u32 {
        self.remaining
    }
}

impl<'a> Iterator for CompoundIter<'a> {
    type Item = DecodedOp<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.remaining == 0 {
            return None;
        }
        let hdr = OpHeader::decode(self.payload.get(self.cursor..self.cursor + OP_HEADER_LEN)?).ok()?;
        let body_start = self.cursor.checked_add(OP_HEADER_LEN)?;
        let body_end = body_start.checked_add(hdr.body_len as usize)?;
        let body = self.payload.get(body_start..body_end)?;
        self.cursor = body_end;
        self.remaining -= 1;
        Some(DecodedOp { header: hdr, body })
    }
}

// ============================================================================
// SXUI Binary Scene-Graph Codec
// Invariant: "bytes are presentation data, never capability authority"
// ============================================================================

/// Presentation-only flags permitted in [`SxuiHeader::flags`].
/// Upper bits (`0xFFF8`) are reserved and strictly rejected to prevent smuggling
/// capability or privilege markers inside UI headers.
pub const SXUI_FLAG_DIRTY_RECT: u16 = 1 << 0;
pub const SXUI_FLAG_DELTA: u16 = 1 << 1;
pub const SXUI_FLAG_DARK_HINT: u16 = 1 << 2;
pub const SXUI_ALLOWED_FLAGS: u16 = SXUI_FLAG_DIRTY_RECT | SXUI_FLAG_DELTA | SXUI_FLAG_DARK_HINT;

/// Presentation-only style flags permitted in [`UiNode::style_flags`].
pub const UI_STYLE_VISIBLE: u16 = 1 << 0;
pub const UI_STYLE_ENABLED: u16 = 1 << 1;
pub const UI_STYLE_FOCUSED: u16 = 1 << 2;
pub const UI_STYLE_BOLD: u16 = 1 << 3;
pub const UI_STYLE_CLIP: u16 = 1 << 4;
pub const UI_STYLE_ROUNDED: u16 = 1 << 5;
pub const UI_ALLOWED_STYLE_FLAGS: u16 = UI_STYLE_VISIBLE
    | UI_STYLE_ENABLED
    | UI_STYLE_FOCUSED
    | UI_STYLE_BOLD
    | UI_STYLE_CLIP
    | UI_STYLE_ROUNDED;

/// Canonical 16-byte `SXUI` scene-graph header (little-endian on the wire).
///
/// Layout:
/// - `[0..4]`:   `magic` (`*b"SXUI"`)
/// - `[4..6]`:   `version` (`SXUI_VERSION`)
/// - `[6..8]`:   `flags` (presentation-only subset [`SXUI_ALLOWED_FLAGS`])
/// - `[8..12]`:  `node_count`
/// - `[12..16]`: `string_pool_len`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SxuiHeader {
    pub magic: [u8; 4],
    pub version: u16,
    pub flags: u16,
    pub node_count: u32,
    pub string_pool_len: u32,
}

impl SxuiHeader {
    pub const fn new(flags: u16, node_count: u32, string_pool_len: u32) -> Self {
        Self {
            magic: UI_MAGIC,
            version: SXUI_VERSION,
            flags,
            node_count,
            string_pool_len,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        if out.len() < SXUI_HEADER_LEN {
            return Err(X9Error::BufferTooSmall);
        }
        if self.magic != UI_MAGIC {
            return Err(X9Error::InvalidMagic);
        }
        if self.version != SXUI_VERSION {
            return Err(X9Error::UnsupportedVersion(self.version));
        }
        if (self.flags & !SXUI_ALLOWED_FLAGS) != 0 {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        if (self.node_count as usize) > MAX_UI_NODES
            || (self.string_pool_len as usize) > MAX_UI_STRING_POOL
        {
            return Err(X9Error::SceneTooLarge);
        }

        out[0..4].copy_from_slice(&self.magic);
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.flags.to_le_bytes());
        out[8..12].copy_from_slice(&self.node_count.to_le_bytes());
        out[12..16].copy_from_slice(&self.string_pool_len.to_le_bytes());
        Ok(SXUI_HEADER_LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, X9Error> {
        if buf.len() < SXUI_HEADER_LEN {
            return Err(X9Error::Truncated);
        }
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        if magic != UI_MAGIC {
            return Err(X9Error::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != SXUI_VERSION {
            return Err(X9Error::UnsupportedVersion(version));
        }
        let flags = u16::from_le_bytes([buf[6], buf[7]]);
        if (flags & !SXUI_ALLOWED_FLAGS) != 0 {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        let node_count = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let string_pool_len = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        if (node_count as usize) > MAX_UI_NODES || (string_pool_len as usize) > MAX_UI_STRING_POOL {
            return Err(X9Error::SceneTooLarge);
        }
        Ok(Self {
            magic,
            version,
            flags,
            node_count,
            string_pool_len,
        })
    }
}

/// Presentation-only `SXUI` scene-graph node kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum UiNodeKind {
    Container = 1,
    Text = 2,
    Button = 3,
    Image = 4,
    Input = 5,
    ScrollView = 6,
    Divider = 7,
    Badge = 8,
}

impl UiNodeKind {
    #[inline]
    pub const fn from_u16(raw: u16) -> Result<Self, X9Error> {
        match raw {
            1 => Ok(Self::Container),
            2 => Ok(Self::Text),
            3 => Ok(Self::Button),
            4 => Ok(Self::Image),
            5 => Ok(Self::Input),
            6 => Ok(Self::ScrollView),
            7 => Ok(Self::Divider),
            8 => Ok(Self::Badge),
            other => Err(X9Error::InvalidUiNodeKind(other)),
        }
    }

    #[inline]
    pub const fn as_u16(self) -> u16 {
        self as u16
    }
}

/// Canonical 32-byte `SXUI` scene-graph node (little-endian on the wire).
///
/// Security invariant: every field is pure presentation data (`geometry`,
/// `color_rgba`, `text_offset`/`text_len`, and an opaque UI `action_tag`).
/// No capability handles, pointers, or authority grants can exist in a `UiNode`.
///
/// Layout:
/// - `[0..4]`:   `node_id: u32`
/// - `[4..8]`:   `parent_id: u32` (`UI_ROOT_PARENT` for root)
/// - `[8..10]`:  `kind: u16` ([`UiNodeKind`])
/// - `[10..12]`: `style_flags: u16` (subset of [`UI_ALLOWED_STYLE_FLAGS`])
/// - `[12..14]`: `x: i16`
/// - `[14..16]`: `y: i16`
/// - `[16..18]`: `width: u16`
/// - `[18..20]`: `height: u16`
/// - `[20..24]`: `color_rgba: u32`
/// - `[24..28]`: `text_offset: u32`
/// - `[28..30]`: `text_len: u16`
/// - `[30..32]`: `action_tag: u16`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiNode {
    pub node_id: u32,
    pub parent_id: u32,
    pub kind: UiNodeKind,
    pub style_flags: u16,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub color_rgba: u32,
    pub text_offset: u32,
    pub text_len: u16,
    pub action_tag: u16,
}

impl UiNode {
    /// Returns `true` when this node strictly satisfies presentation-only invariants.
    #[inline]
    pub const fn is_presentation_only(&self) -> bool {
        (self.style_flags & !UI_ALLOWED_STYLE_FLAGS) == 0 && self.parent_id != self.node_id
    }

    pub fn encode(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        if out.len() < UI_NODE_LEN {
            return Err(X9Error::BufferTooSmall);
        }
        if (self.style_flags & !UI_ALLOWED_STYLE_FLAGS) != 0 {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        if self.parent_id == self.node_id {
            return Err(X9Error::InvalidUiParent(self.parent_id));
        }

        out[0..4].copy_from_slice(&self.node_id.to_le_bytes());
        out[4..8].copy_from_slice(&self.parent_id.to_le_bytes());
        out[8..10].copy_from_slice(&self.kind.as_u16().to_le_bytes());
        out[10..12].copy_from_slice(&self.style_flags.to_le_bytes());
        out[12..14].copy_from_slice(&self.x.to_le_bytes());
        out[14..16].copy_from_slice(&self.y.to_le_bytes());
        out[16..18].copy_from_slice(&self.width.to_le_bytes());
        out[18..20].copy_from_slice(&self.height.to_le_bytes());
        out[20..24].copy_from_slice(&self.color_rgba.to_le_bytes());
        out[24..28].copy_from_slice(&self.text_offset.to_le_bytes());
        out[28..30].copy_from_slice(&self.text_len.to_le_bytes());
        out[30..32].copy_from_slice(&self.action_tag.to_le_bytes());
        Ok(UI_NODE_LEN)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, X9Error> {
        if buf.len() < UI_NODE_LEN {
            return Err(X9Error::Truncated);
        }
        let node_id = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        let parent_id = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let kind = UiNodeKind::from_u16(u16::from_le_bytes([buf[8], buf[9]]))?;
        let style_flags = u16::from_le_bytes([buf[10], buf[11]]);
        if (style_flags & !UI_ALLOWED_STYLE_FLAGS) != 0 {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        if parent_id == node_id {
            return Err(X9Error::InvalidUiParent(parent_id));
        }
        let x = i16::from_le_bytes([buf[12], buf[13]]);
        let y = i16::from_le_bytes([buf[14], buf[15]]);
        let width = u16::from_le_bytes([buf[16], buf[17]]);
        let height = u16::from_le_bytes([buf[18], buf[19]]);
        let color_rgba = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
        let text_offset = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
        let text_len = u16::from_le_bytes([buf[28], buf[29]]);
        let action_tag = u16::from_le_bytes([buf[30], buf[31]]);

        Ok(Self {
            node_id,
            parent_id,
            kind,
            style_flags,
            x,
            y,
            width,
            height,
            color_rgba,
            text_offset,
            text_len,
            action_tag,
        })
    }
}

/// Validated `SXUI` scene graph containing pure presentation nodes and UTF-8
/// string pool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxuiScene {
    pub header: SxuiHeader,
    pub nodes: Vec<UiNode>,
    pub string_pool: Vec<u8>,
}

impl SxuiScene {
    pub fn new(flags: u16) -> Result<Self, X9Error> {
        if (flags & !SXUI_ALLOWED_FLAGS) != 0 {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        Ok(Self {
            header: SxuiHeader::new(flags, 0, 0),
            nodes: Vec::new(),
            string_pool: Vec::new(),
        })
    }

    /// Appends a presentation string to the scene's string pool and returns
    /// `(offset, len)` for use in a [`UiNode`].
    pub fn intern_text(&mut self, text: &str) -> Result<(u32, u16), X9Error> {
        if text.as_bytes().contains(&0) {
            return Err(X9Error::InvalidUiText);
        }
        if text.len() > u16::MAX as usize {
            return Err(X9Error::InvalidUiText);
        }
        let next_len = self
            .string_pool
            .len()
            .checked_add(text.len())
            .ok_or(X9Error::LengthOverflow)?;
        if next_len > MAX_UI_STRING_POOL {
            return Err(X9Error::SceneTooLarge);
        }
        let offset = self.string_pool.len() as u32;
        self.string_pool.extend_from_slice(text.as_bytes());
        self.header.string_pool_len = self.string_pool.len() as u32;
        Ok((offset, text.len() as u16))
    }

    /// Adds a presentation node after checking bounds and parent validity.
    pub fn push_node(&mut self, node: UiNode) -> Result<(), X9Error> {
        if self.nodes.len() >= MAX_UI_NODES {
            return Err(X9Error::SceneTooLarge);
        }
        if !node.is_presentation_only() {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        if node.parent_id != UI_ROOT_PARENT
            && !self.nodes.iter().any(|n| n.node_id == node.parent_id)
        {
            return Err(X9Error::InvalidUiParent(node.parent_id));
        }
        let end = (node.text_offset as usize)
            .checked_add(node.text_len as usize)
            .ok_or(X9Error::LengthOverflow)?;
        if end > self.string_pool.len() {
            return Err(X9Error::InvalidUiText);
        }
        self.nodes.push(node);
        self.header.node_count = self.nodes.len() as u32;
        Ok(())
    }

    /// Returns the UTF-8 presentation text for `node`, if any.
    pub fn node_text(&self, node: &UiNode) -> Result<&str, X9Error> {
        let start = node.text_offset as usize;
        let end = start
            .checked_add(node.text_len as usize)
            .ok_or(X9Error::LengthOverflow)?;
        let slice = self
            .string_pool
            .get(start..end)
            .ok_or(X9Error::InvalidUiText)?;
        if slice.contains(&0) {
            return Err(X9Error::InvalidUiText);
        }
        core::str::from_utf8(slice).map_err(|_| X9Error::InvalidUiText)
    }

    /// Encodes the complete `SXUI` binary scene graph into `out`.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, X9Error> {
        let nodes_bytes = self
            .nodes
            .len()
            .checked_mul(UI_NODE_LEN)
            .ok_or(X9Error::LengthOverflow)?;
        let total = SXUI_HEADER_LEN
            .checked_add(nodes_bytes)
            .and_then(|v| v.checked_add(self.string_pool.len()))
            .ok_or(X9Error::LengthOverflow)?;
        if out.len() < total {
            return Err(X9Error::BufferTooSmall);
        }

        let header = SxuiHeader::new(
            self.header.flags,
            self.nodes.len() as u32,
            self.string_pool.len() as u32,
        );
        header.encode(&mut out[..SXUI_HEADER_LEN])?;

        let mut cursor = SXUI_HEADER_LEN;
        for node in &self.nodes {
            node.encode(&mut out[cursor..cursor + UI_NODE_LEN])?;
            cursor += UI_NODE_LEN;
        }
        out[cursor..cursor + self.string_pool.len()].copy_from_slice(&self.string_pool);
        Ok(total)
    }

    /// Decodes and validates a binary `SXUI` scene graph from `buf`.
    ///
    /// Enforces:
    /// - Exact byte length matching `16 + node_count * 32 + string_pool_len`
    /// - Presentation-only header & style flags (rejecting capability smuggling)
    /// - Valid parent references (root or previously defined node, no self-cycles)
    /// - Valid UTF-8, NUL-free presentation strings for every node
    pub fn decode(buf: &[u8]) -> Result<Self, X9Error> {
        let header = SxuiHeader::decode(buf)?;
        let node_count = header.node_count as usize;
        let pool_len = header.string_pool_len as usize;
        let nodes_bytes = node_count
            .checked_mul(UI_NODE_LEN)
            .ok_or(X9Error::LengthOverflow)?;
        let pool_start = SXUI_HEADER_LEN
            .checked_add(nodes_bytes)
            .ok_or(X9Error::LengthOverflow)?;
        let total = pool_start
            .checked_add(pool_len)
            .ok_or(X9Error::LengthOverflow)?;
        if buf.len() < total {
            return Err(X9Error::Truncated);
        }
        if buf.len() != total {
            return Err(X9Error::MalformedCompound);
        }

        let string_pool = buf[pool_start..total].to_vec();
        let mut nodes = Vec::with_capacity(node_count);
        let mut cursor = SXUI_HEADER_LEN;
        for _ in 0..node_count {
            let node = UiNode::decode(&buf[cursor..cursor + UI_NODE_LEN])?;
            cursor += UI_NODE_LEN;

            if node.parent_id != UI_ROOT_PARENT
                && !nodes.iter().any(|n: &UiNode| n.node_id == node.parent_id)
            {
                return Err(X9Error::InvalidUiParent(node.parent_id));
            }
            let text_start = node.text_offset as usize;
            let text_end = text_start
                .checked_add(node.text_len as usize)
                .ok_or(X9Error::LengthOverflow)?;
            let slice = string_pool
                .get(text_start..text_end)
                .ok_or(X9Error::InvalidUiText)?;
            if slice.contains(&0) || core::str::from_utf8(slice).is_err() {
                return Err(X9Error::InvalidUiText);
            }
            nodes.push(node);
        }

        Ok(Self {
            header,
            nodes,
            string_pool,
        })
    }

    /// Decodes an `SXUI` scene carried inside an `SXP9` frame, enforcing that
    /// no authority-bearing frame flags (`PKU_HANDOFF`) are attached to UI bytes.
    pub fn decode_from_sxp_frame(header: &FrameHeader, payload: &[u8]) -> Result<Self, X9Error> {
        if header.flags.contains(FrameFlags::PKU_HANDOFF) {
            return Err(X9Error::PresentationAuthorityViolation);
        }
        Self::decode(payload)
    }
}

// Compile-time wire size guarantees.
const _: () = assert!(FRAME_HEADER_LEN == 32);
const _: () = assert!(OP_HEADER_LEN == 16);
const _: () = assert!(SXUI_HEADER_LEN == 16);
const _: () = assert!(UI_NODE_LEN == 32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_header_roundtrip_and_checksum_validation() {
        let payload = b"hello x9 tether";
        let mut wire = [0u8; 64];
        let flags = FrameFlags::RESPONSE.union(FrameFlags::STREAM_PUSH);
        let n = encode_frame(flags, 42, 7, payload, &mut wire).expect("encode");
        assert_eq!(n, FRAME_HEADER_LEN + payload.len());
        assert_eq!(&wire[0..4], b"SXP9");

        let (hdr, dec_payload, consumed) = decode_frame(&wire[..n]).expect("decode");
        assert_eq!(consumed, n);
        assert_eq!(hdr.version, SXP_VERSION);
        assert_eq!(hdr.flags, flags);
        assert_eq!(hdr.seq, 42);
        assert_eq!(hdr.stream_id, 7);
        assert_eq!(hdr.payload_len as usize, payload.len());
        assert_eq!(dec_payload, payload);

        // Flip 1 bit in payload -> FNV-1a checksum must catch it.
        wire[FRAME_HEADER_LEN] ^= 0x01;
        assert!(matches!(
            decode_frame(&wire[..n]),
            Err(X9Error::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn op_header_all_opcodes_roundtrip() {
        let all = [
            OpCode::Attach,
            OpCode::Walk,
            OpCode::Mount,
            OpCode::Read,
            OpCode::Write,
            OpCode::StreamSub,
            OpCode::StreamData,
            OpCode::CapGrant,
            OpCode::HashFetch,
            OpCode::HashChunk,
            OpCode::Clunk,
            OpCode::Stat,
        ];
        let mut buf = [0u8; OP_HEADER_LEN];
        for (idx, &op) in all.iter().enumerate() {
            let hdr = OpHeader::new(op, 0x0003, 100 + idx as u32, 64, 999);
            assert_eq!(hdr.encode(&mut buf), Ok(OP_HEADER_LEN));
            assert_eq!(OpHeader::decode(&buf), Ok(hdr));
        }
        // Invalid opcode rejected without panic.
        buf[0..2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        assert_eq!(OpHeader::decode(&buf), Err(X9Error::InvalidOpCode(0xFFFF)));
    }

    #[test]
    fn compound_batch_walk_stat_read_single_rtt() {
        let batch = CompoundBatch::walk_stat_read(1, 2, b"/etc/sexos.conf", 128, 4096)
            .expect("build batch");
        assert_eq!(batch.len(), 3);

        let mut wire = [0u8; 256];
        let written = batch
            .encode_frame(9, 3, FrameFlags::EMPTY, &mut wire)
            .expect("encode compound frame");

        let (hdr, iter, consumed) =
            CompoundBatch::decode_frame(&wire[..written]).expect("decode compound frame");
        assert_eq!(consumed, written);
        assert!(hdr.flags.contains(FrameFlags::COMPOUND));
        assert_eq!(hdr.seq, 9);
        assert_eq!(hdr.stream_id, 3);
        assert_eq!(iter.remaining(), 3);

        let ops: Vec<DecodedOp<'_>> = iter.collect();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].header.opcode, OpCode::Walk);
        assert_eq!(ops[0].header.fid, 1);
        assert_eq!(ops[0].header.aux, 2);
        assert_eq!(ops[0].body, b"/etc/sexos.conf");

        assert_eq!(ops[1].header.opcode, OpCode::Stat);
        assert_eq!(ops[1].header.fid, 2);
        assert!(ops[1].body.is_empty());

        assert_eq!(ops[2].header.opcode, OpCode::Read);
        assert_eq!(ops[2].header.fid, 2);
        assert_eq!(ops[2].header.aux, 4096);
        assert_eq!(ops[2].body, &128u64.to_le_bytes());
    }

    #[test]
    fn compound_batch_rejects_truncation_and_trailing_garbage() {
        let batch = CompoundBatch::walk_stat_read(1, 2, b"a", 0, 16).expect("batch");
        let mut payload = [0u8; 128];
        let n = batch.encode_payload(&mut payload).expect("encode payload");

        // Truncated by 1 byte -> Truncated.
        assert_eq!(
            CompoundBatch::decode_payload(&payload[..n - 1]),
            Err(X9Error::Truncated)
        );
        // Trailing byte -> MalformedCompound.
        payload[n] = 0xAA;
        assert_eq!(
            CompoundBatch::decode_payload(&payload[..n + 1]),
            Err(X9Error::MalformedCompound)
        );
        // Zero ops -> InvalidCompoundCount(0).
        assert_eq!(
            CompoundBatch::decode_payload(&0u32.to_le_bytes()),
            Err(X9Error::InvalidCompoundCount(0))
        );
    }

    #[test]
    fn sxui_scene_roundtrip_and_presentation_invariant() {
        let mut scene = SxuiScene::new(SXUI_FLAG_DARK_HINT).expect("scene");
        let (off, len) = scene.intern_text("Connect").expect("intern");

        let root = UiNode {
            node_id: 1,
            parent_id: UI_ROOT_PARENT,
            kind: UiNodeKind::Container,
            style_flags: UI_STYLE_VISIBLE | UI_STYLE_ROUNDED,
            x: 0,
            y: 0,
            width: 320,
            height: 200,
            color_rgba: 0x1014_18FF,
            text_offset: 0,
            text_len: 0,
            action_tag: 0,
        };
        let btn = UiNode {
            node_id: 2,
            parent_id: 1,
            kind: UiNodeKind::Button,
            style_flags: UI_STYLE_VISIBLE | UI_STYLE_ENABLED,
            x: 16,
            y: 24,
            width: 120,
            height: 36,
            color_rgba: 0x3A86_FFFF,
            text_offset: off,
            text_len: len,
            action_tag: 7,
        };
        scene.push_node(root).expect("push root");
        scene.push_node(btn).expect("push btn");

        let mut buf = [0u8; 256];
        let n = scene.encode(&mut buf).expect("encode sxui");
        assert_eq!(&buf[0..4], b"SXUI");
        assert_eq!(n, SXUI_HEADER_LEN + 2 * UI_NODE_LEN + b"Connect".len());

        let decoded = SxuiScene::decode(&buf[..n]).expect("decode sxui");
        assert_eq!(decoded, scene);
        assert_eq!(decoded.node_text(&decoded.nodes[1]), Ok("Connect"));

        // Presentation-only invariant: SXP9 frame with PKU_HANDOFF cannot carry SXUI.
        let pku_hdr = FrameHeader::new(FrameFlags::PKU_HANDOFF, 1, 1, n as u32);
        assert_eq!(
            SxuiScene::decode_from_sxp_frame(&pku_hdr, &buf[..n]),
            Err(X9Error::PresentationAuthorityViolation)
        );

        // Smuggled upper flag bit in SxuiHeader -> PresentationAuthorityViolation.
        let mut bad = buf;
        bad[6..8].copy_from_slice(&0x8000u16.to_le_bytes());
        assert_eq!(
            SxuiScene::decode(&bad[..n]),
            Err(X9Error::PresentationAuthorityViolation)
        );

        // Smuggled upper style_flags bit in UiNode -> PresentationAuthorityViolation.
        let mut bad_node = buf;
        bad_node[SXUI_HEADER_LEN + 10..SXUI_HEADER_LEN + 12]
            .copy_from_slice(&0x4000u16.to_le_bytes());
        assert_eq!(
            SxuiScene::decode(&bad_node[..n]),
            Err(X9Error::PresentationAuthorityViolation)
        );
    }

    #[test]
    fn zero_panic_on_truncated_or_malformed_inputs() {
        for len in 0..FRAME_HEADER_LEN {
            let zeros = [0u8; FRAME_HEADER_LEN];
            assert_eq!(decode_frame(&zeros[..len]), Err(X9Error::Truncated));
        }
        let mut bad_flags = [0u8; FRAME_HEADER_LEN];
        bad_flags[0..4].copy_from_slice(b"SXP9");
        bad_flags[4..6].copy_from_slice(&SXP_VERSION.to_le_bytes());
        bad_flags[6..8].copy_from_slice(&0xFF00u16.to_le_bytes());
        assert_eq!(
            FrameHeader::decode(&bad_flags),
            Err(X9Error::InvalidFlags(0xFF00))
        );
    }
}
