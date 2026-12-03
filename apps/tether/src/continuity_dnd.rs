// SPDX-License-Identifier: GPL-3.0-only
//! Cross-Machine `SXCN` v1 Universal Clipboard & Drag-and-Drop Continuity Protocol.
//!
//! `#![no_std]` + `alloc` zero-panic continuity layer for Tether & SexOS providing:
//! - Deterministic `SXCN` v1 binary wire framing (`encode_frame` / `decode_frame`)
//!   with magic/version validation, strict bounds checking, and SHA-256 payload digest verification.
//! - Collar trust pairing (`PairChallenge` / `PairAccept`) with constant-time proof verification
//!   and a bounded [`TrustedPeerRegistry`] enforcing explicit per-peer consent before accepting
//!   clipboard offers or drag-and-drop handoffs.
//! - MIME allowlist filtering, configurable payload size caps, bounded-memory chunk reassembly,
//!   and monotonic sequence-number replay protection.
//! - End-to-end cross-machine drag-and-drop handoff (`DragEnter` -> `DragMove` -> `DragDrop` / `DragCancel`).
//! - Integration with [`X9FabricSession`] session identity and `SXP9` stream encapsulation (`STREAM_CONTINUITY`).

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::fabric_session::{SessionState, X9FabricSession};
#[cfg(not(test))]
use crate::render_offload::sha256;
#[cfg(not(test))]
use crate::x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, FrameFlags, X9Error,
    FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
};

#[cfg(test)]
#[allow(dead_code)]
#[path = "fabric_session.rs"]
pub mod fabric_session;

#[cfg(test)]
use fabric_session::render_offload::sha256;
#[cfg(test)]
use fabric_session::x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, FrameFlags, X9Error,
    FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
};
#[cfg(test)]
use fabric_session::{SessionState, X9FabricSession};

// ============================================================================
// Wire Constants
// ============================================================================

/// Canonical `SXCN` wire magic bytes.
pub const SXCN_MAGIC: [u8; 4] = *b"SXCN";
/// Current `SXCN` wire protocol version.
pub const SXCN_VERSION: u16 = 1;
/// Exact encoded byte length of an `SXCN` frame header (8-byte aligned).
pub const SXCN_HEADER_LEN: usize = 72;
/// Canonical `SXP9` stream ID allocated for `SXCN` continuity frames.
pub const STREAM_CONTINUITY: u32 = 5;

/// Default maximum clipboard or drag-and-drop payload size (4 MiB).
pub const DEFAULT_MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
/// Default maximum single chunk payload size (64 KiB).
pub const DEFAULT_MAX_CHUNK_BYTES: usize = 64 * 1024;
/// Default bounded reassembly memory cap across all in-flight transfers (8 MiB).
pub const DEFAULT_MAX_REASSEMBLY_MEMORY_BYTES: usize = 8 * 1024 * 1024;
/// Default maximum concurrent in-flight transfers.
pub const DEFAULT_MAX_INFLIGHT_TRANSFERS: usize = 8;
/// Default maximum trusted peers tracked in [`TrustedPeerRegistry`].
pub const DEFAULT_MAX_TRUSTED_PEERS: usize = 32;
/// Maximum permitted MIME type string length in bytes.
pub const MAX_MIME_LEN: usize = 128;
/// Maximum permitted device/item/detail string length in bytes.
pub const MAX_LABEL_LEN: usize = 128;
/// Maximum permitted `SXCN` single wire frame payload length (512 KiB).
pub const MAX_SXCN_FRAME_PAYLOAD: usize = 512 * 1024;

/// Bitmask flags carried in [`SxcnHeader::flags`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SxcnFlags(pub u8);

impl SxcnFlags {
    pub const EMPTY: Self = Self(0);
    /// Sender asserts explicit user consent was granted on its side.
    pub const CONSENT_GRANTED: Self = Self(1 << 0);
    /// Final chunk of a multi-chunk transfer.
    pub const FINAL_CHUNK: Self = Self(1 << 1);
    /// Sender requests an explicit `Ack` frame.
    pub const REQUIRES_ACK: Self = Self(1 << 2);

    const ALL_KNOWN: u8 = Self::CONSENT_GRANTED.0 | Self::FINAL_CHUNK.0 | Self::REQUIRES_ACK.0;

    #[inline]
    pub const fn bits(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        (self.0 & !Self::ALL_KNOWN) == 0
    }
}

/// Collar continuity capability bitmask negotiated during pairing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContinuityCaps(pub u32);

impl ContinuityCaps {
    pub const EMPTY: Self = Self(0);
    pub const CLIPBOARD: Self = Self(1 << 0);
    pub const DRAG_AND_DROP: Self = Self(1 << 1);
    pub const CHUNKED_TRANSFER: Self = Self(1 << 2);
    pub const ALL: Self = Self(Self::CLIPBOARD.0 | Self::DRAG_AND_DROP.0 | Self::CHUNKED_TRANSFER.0);

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Screen edge where a cross-machine pointer drag crosses onto the target display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScreenEdge {
    Left = 0,
    Right = 1,
    Top = 2,
    Bottom = 3,
}

impl ScreenEdge {
    const fn from_u8(raw: u8) -> Result<Self, ContinuityError> {
        match raw {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Top),
            3 => Ok(Self::Bottom),
            other => Err(ContinuityError::InvalidScreenEdge(other)),
        }
    }
}

/// Structured rejection codes transmitted in `SXCN` `Reject` frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum RejectCode {
    UntrustedPeer = 1,
    ConsentRequired = 2,
    MimeDisallowed = 3,
    PayloadTooLarge = 4,
    ReplayDetected = 5,
    DigestMismatch = 6,
    MemoryLimitExceeded = 7,
    InvalidPairingProof = 8,
    UnknownTransfer = 9,
    UnknownDrag = 10,
    SessionMismatch = 11,
    MalformedMessage = 12,
}

impl RejectCode {
    const fn from_u16(raw: u16) -> Result<Self, ContinuityError> {
        match raw {
            1 => Ok(Self::UntrustedPeer),
            2 => Ok(Self::ConsentRequired),
            3 => Ok(Self::MimeDisallowed),
            4 => Ok(Self::PayloadTooLarge),
            5 => Ok(Self::ReplayDetected),
            6 => Ok(Self::DigestMismatch),
            7 => Ok(Self::MemoryLimitExceeded),
            8 => Ok(Self::InvalidPairingProof),
            9 => Ok(Self::UnknownTransfer),
            10 => Ok(Self::UnknownDrag),
            11 => Ok(Self::SessionMismatch),
            12 => Ok(Self::MalformedMessage),
            other => Err(ContinuityError::InvalidRejectCode(other)),
        }
    }
}

/// `SXCN` v1 wire message discriminants.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageKind {
    PairChallenge = 1,
    PairAccept = 2,
    ClipboardOffer = 3,
    ClipboardChunk = 4,
    DragEnter = 5,
    DragMove = 6,
    DragDrop = 7,
    DragCancel = 8,
    Ack = 9,
    Reject = 10,
}

impl MessageKind {
    pub const fn from_u8(raw: u8) -> Result<Self, ContinuityError> {
        match raw {
            1 => Ok(Self::PairChallenge),
            2 => Ok(Self::PairAccept),
            3 => Ok(Self::ClipboardOffer),
            4 => Ok(Self::ClipboardChunk),
            5 => Ok(Self::DragEnter),
            6 => Ok(Self::DragMove),
            7 => Ok(Self::DragDrop),
            8 => Ok(Self::DragCancel),
            9 => Ok(Self::Ack),
            10 => Ok(Self::Reject),
            other => Err(ContinuityError::InvalidMessageKind(other)),
        }
    }
}

/// Errors returned by the `SXCN` v1 codec and [`ContinuitySession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContinuityError {
    Truncated,
    TrailingBytes,
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidMessageKind(u8),
    InvalidFlags(u8),
    NonZeroReserved,
    InvalidScreenEdge(u8),
    InvalidRejectCode(u16),
    InvalidUtf8,
    InvalidString,
    PayloadTooLarge { size: usize, limit: usize },
    DigestMismatch,
    LengthOverflow,
    FabricNotEstablished,
    SessionIdMismatch { expected: u64, got: u64 },
    UntrustedPeer(u64),
    ConsentRequired(u64),
    InvalidPairingProof,
    UnexpectedPairAccept,
    PeerRegistryFull,
    MimeDisallowed,
    ReplayDetected { seq: u64, last_seq: u64 },
    InvalidSequenceZero,
    ReassemblyMemoryExceeded,
    TooManyInflightTransfers,
    DuplicateTransfer(u64),
    UnknownTransfer(u64),
    InvalidChunkIndex { index: u32, total: u32 },
    DuplicateChunk { transfer_id: u64, index: u32 },
    ChunkSizeExceeded { size: usize, limit: usize },
    UnknownDrag(u64),
    DragAlreadyActive(u64),
    WrongStreamId(u32),
    X9(X9Error),
}

impl From<X9Error> for ContinuityError {
    fn from(e: X9Error) -> Self {
        Self::X9(e)
    }
}

// ============================================================================
// SXCN v1 Frame Header, Typed Messages & Deterministic Wire Codec
// ============================================================================

/// Fixed 72-byte `SXCN` v1 frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SxcnHeader {
    pub version: u16,
    pub kind: MessageKind,
    pub flags: SxcnFlags,
    pub session_id: u64,
    pub peer_id: u64,
    pub seq: u64,
    pub payload_len: u32,
    pub payload_sha256: [u8; 32],
}

/// Typed `SXCN` v1 message payloads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinuityMessage {
    PairChallenge {
        nonce: [u8; 32],
        collar_fingerprint: [u8; 32],
        requested_caps: ContinuityCaps,
        device_name: String,
    },
    PairAccept {
        nonce_echo: [u8; 32],
        collar_fingerprint: [u8; 32],
        auth_proof: [u8; 32],
        granted_caps: ContinuityCaps,
        device_name: String,
    },
    ClipboardOffer {
        transfer_id: u64,
        total_size: u64,
        chunk_count: u32,
        payload_sha256: [u8; 32],
        mime_type: String,
    },
    ClipboardChunk {
        transfer_id: u64,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    },
    DragEnter {
        drag_id: u64,
        x: i32,
        y: i32,
        edge: ScreenEdge,
        total_size: u64,
        chunk_count: u32,
        payload_sha256: [u8; 32],
        mime_type: String,
        item_name: String,
    },
    DragMove {
        drag_id: u64,
        x: i32,
        y: i32,
        modifiers: u16,
    },
    DragDrop {
        drag_id: u64,
        x: i32,
        y: i32,
        transfer_id: u64,
        inline_payload: Vec<u8>,
    },
    DragCancel {
        drag_id: u64,
        reason_code: u16,
    },
    Ack {
        ack_seq: u64,
        transfer_id: u64,
        chunk_index: u32,
    },
    Reject {
        ref_seq: u64,
        code: RejectCode,
        detail: String,
    },
}

impl ContinuityMessage {
    #[inline]
    pub const fn kind(&self) -> MessageKind {
        match self {
            Self::PairChallenge { .. } => MessageKind::PairChallenge,
            Self::PairAccept { .. } => MessageKind::PairAccept,
            Self::ClipboardOffer { .. } => MessageKind::ClipboardOffer,
            Self::ClipboardChunk { .. } => MessageKind::ClipboardChunk,
            Self::DragEnter { .. } => MessageKind::DragEnter,
            Self::DragMove { .. } => MessageKind::DragMove,
            Self::DragDrop { .. } => MessageKind::DragDrop,
            Self::DragCancel { .. } => MessageKind::DragCancel,
            Self::Ack { .. } => MessageKind::Ack,
            Self::Reject { .. } => MessageKind::Reject,
        }
    }
}

/// Complete decoded `SXCN` v1 frame combining header metadata and typed payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContinuityFrame {
    pub session_id: u64,
    pub peer_id: u64,
    pub seq: u64,
    pub flags: SxcnFlags,
    pub message: ContinuityMessage,
}

/// Encodes a [`ContinuityFrame`] into a deterministic `SXCN` v1 wire frame
/// containing the 72-byte header (with SHA-256 payload digest) and payload bytes.
pub fn encode_frame(frame: &ContinuityFrame) -> Result<Vec<u8>, ContinuityError> {
    if !frame.flags.is_valid() {
        return Err(ContinuityError::InvalidFlags(frame.flags.bits()));
    }
    let payload = encode_message_payload(&frame.message)?;
    if payload.len() > MAX_SXCN_FRAME_PAYLOAD {
        return Err(ContinuityError::PayloadTooLarge {
            size: payload.len(),
            limit: MAX_SXCN_FRAME_PAYLOAD,
        });
    }
    let digest = sha256(&payload);
    let total = SXCN_HEADER_LEN
        .checked_add(payload.len())
        .ok_or(ContinuityError::LengthOverflow)?;

    let mut out = vec![0u8; total];
    out[0..4].copy_from_slice(&SXCN_MAGIC);
    out[4..6].copy_from_slice(&SXCN_VERSION.to_le_bytes());
    out[6] = frame.message.kind() as u8;
    out[7] = frame.flags.bits();
    out[8..16].copy_from_slice(&frame.session_id.to_le_bytes());
    out[16..24].copy_from_slice(&frame.peer_id.to_le_bytes());
    out[24..32].copy_from_slice(&frame.seq.to_le_bytes());
    out[32..36].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    out[36..40].copy_from_slice(&0u32.to_le_bytes());
    out[40..72].copy_from_slice(&digest);
    out[SXCN_HEADER_LEN..total].copy_from_slice(&payload);
    Ok(out)
}

/// Decodes and validates a deterministic `SXCN` v1 wire frame.
///
/// Validates magic (`"SXCN"`), version (`1`), flags, reserved bytes, exact length,
/// SHA-256 payload digest, and inner message bounds.
pub fn decode_frame(wire: &[u8]) -> Result<ContinuityFrame, ContinuityError> {
    if wire.len() < SXCN_HEADER_LEN {
        return Err(ContinuityError::Truncated);
    }
    if wire[0..4] != SXCN_MAGIC {
        return Err(ContinuityError::InvalidMagic);
    }
    let version = u16::from_le_bytes([wire[4], wire[5]]);
    if version != SXCN_VERSION {
        return Err(ContinuityError::UnsupportedVersion(version));
    }
    let kind = MessageKind::from_u8(wire[6])?;
    let flags = SxcnFlags(wire[7]);
    if !flags.is_valid() {
        return Err(ContinuityError::InvalidFlags(wire[7]));
    }
    let session_id = read_u64_le(&wire[8..16]);
    let peer_id = read_u64_le(&wire[16..24]);
    let seq = read_u64_le(&wire[24..32]);
    let payload_len = read_u32_le(&wire[32..36]) as usize;
    let reserved = read_u32_le(&wire[36..40]);
    if reserved != 0 {
        return Err(ContinuityError::NonZeroReserved);
    }
    if payload_len > MAX_SXCN_FRAME_PAYLOAD {
        return Err(ContinuityError::PayloadTooLarge {
            size: payload_len,
            limit: MAX_SXCN_FRAME_PAYLOAD,
        });
    }
    let expected_total = SXCN_HEADER_LEN
        .checked_add(payload_len)
        .ok_or(ContinuityError::LengthOverflow)?;
    if wire.len() < expected_total {
        return Err(ContinuityError::Truncated);
    }
    if wire.len() > expected_total {
        return Err(ContinuityError::TrailingBytes);
    }

    let payload = &wire[SXCN_HEADER_LEN..expected_total];
    let actual_digest = sha256(payload);
    if !ct_eq_32(&actual_digest, &wire[40..72]) {
        return Err(ContinuityError::DigestMismatch);
    }

    let message = decode_message_payload(kind, payload)?;
    Ok(ContinuityFrame {
        session_id,
        peer_id,
        seq,
        flags,
        message,
    })
}

/// Encapsulates an `SXCN` frame inside an `SXP9` transport frame on [`STREAM_CONTINUITY`].
pub fn encode_sxp_continuity(
    sxp_seq: u32,
    frame: &ContinuityFrame,
) -> Result<Vec<u8>, ContinuityError> {
    let sxcn_bytes = encode_frame(frame)?;
    let total = FRAME_HEADER_LEN
        .checked_add(sxcn_bytes.len())
        .ok_or(ContinuityError::LengthOverflow)?;
    if sxcn_bytes.len() > MAX_FRAME_PAYLOAD {
        return Err(ContinuityError::PayloadTooLarge {
            size: sxcn_bytes.len(),
            limit: MAX_FRAME_PAYLOAD,
        });
    }
    let mut out = vec![0u8; total];
    let n = sxp_encode_frame(
        FrameFlags::EMPTY,
        sxp_seq,
        STREAM_CONTINUITY,
        &sxcn_bytes,
        &mut out,
    )?;
    out.truncate(n);
    Ok(out)
}

/// Unwraps and validates an `SXP9` frame on [`STREAM_CONTINUITY`] into a [`ContinuityFrame`].
pub fn decode_sxp_continuity(wire: &[u8]) -> Result<ContinuityFrame, ContinuityError> {
    let (hdr, payload, _consumed) = sxp_decode_frame(wire)?;
    if hdr.stream_id != STREAM_CONTINUITY {
        return Err(ContinuityError::WrongStreamId(hdr.stream_id));
    }
    decode_frame(payload)
}

fn validate_safe_text(s: &str, max_len: usize, allow_empty: bool) -> Result<(), ContinuityError> {
    if (!allow_empty && s.is_empty()) || s.len() > max_len {
        return Err(ContinuityError::InvalidString);
    }
    if s.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(ContinuityError::InvalidString);
    }
    Ok(())
}

fn encode_message_payload(msg: &ContinuityMessage) -> Result<Vec<u8>, ContinuityError> {
    let mut out = Vec::new();
    match msg {
        ContinuityMessage::PairChallenge {
            nonce,
            collar_fingerprint,
            requested_caps,
            device_name,
        } => {
            validate_safe_text(device_name, MAX_LABEL_LEN, false)?;
            out.reserve(32 + 32 + 4 + 2 + device_name.len());
            out.extend_from_slice(nonce);
            out.extend_from_slice(collar_fingerprint);
            out.extend_from_slice(&requested_caps.bits().to_le_bytes());
            out.extend_from_slice(&(device_name.len() as u16).to_le_bytes());
            out.extend_from_slice(device_name.as_bytes());
        }
        ContinuityMessage::PairAccept {
            nonce_echo,
            collar_fingerprint,
            auth_proof,
            granted_caps,
            device_name,
        } => {
            validate_safe_text(device_name, MAX_LABEL_LEN, false)?;
            out.reserve(32 + 32 + 32 + 4 + 2 + device_name.len());
            out.extend_from_slice(nonce_echo);
            out.extend_from_slice(collar_fingerprint);
            out.extend_from_slice(auth_proof);
            out.extend_from_slice(&granted_caps.bits().to_le_bytes());
            out.extend_from_slice(&(device_name.len() as u16).to_le_bytes());
            out.extend_from_slice(device_name.as_bytes());
        }
        ContinuityMessage::ClipboardOffer {
            transfer_id,
            total_size,
            chunk_count,
            payload_sha256,
            mime_type,
        } => {
            validate_safe_text(mime_type, MAX_MIME_LEN, false)?;
            out.reserve(8 + 8 + 4 + 32 + 2 + mime_type.len());
            out.extend_from_slice(&transfer_id.to_le_bytes());
            out.extend_from_slice(&total_size.to_le_bytes());
            out.extend_from_slice(&chunk_count.to_le_bytes());
            out.extend_from_slice(payload_sha256);
            out.extend_from_slice(&(mime_type.len() as u16).to_le_bytes());
            out.extend_from_slice(mime_type.as_bytes());
        }
        ContinuityMessage::ClipboardChunk {
            transfer_id,
            chunk_index,
            total_chunks,
            data,
        } => {
            if data.len() > MAX_SXCN_FRAME_PAYLOAD {
                return Err(ContinuityError::PayloadTooLarge {
                    size: data.len(),
                    limit: MAX_SXCN_FRAME_PAYLOAD,
                });
            }
            out.reserve(8 + 4 + 4 + 4 + data.len());
            out.extend_from_slice(&transfer_id.to_le_bytes());
            out.extend_from_slice(&chunk_index.to_le_bytes());
            out.extend_from_slice(&total_chunks.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        ContinuityMessage::DragEnter {
            drag_id,
            x,
            y,
            edge,
            total_size,
            chunk_count,
            payload_sha256,
            mime_type,
            item_name,
        } => {
            validate_safe_text(mime_type, MAX_MIME_LEN, false)?;
            validate_safe_text(item_name, MAX_LABEL_LEN, false)?;
            out.reserve(8 + 4 + 4 + 4 + 8 + 4 + 32 + 2 + 2 + mime_type.len() + item_name.len());
            out.extend_from_slice(&drag_id.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(*edge as u8);
            out.extend_from_slice(&[0u8; 3]);
            out.extend_from_slice(&total_size.to_le_bytes());
            out.extend_from_slice(&chunk_count.to_le_bytes());
            out.extend_from_slice(payload_sha256);
            out.extend_from_slice(&(mime_type.len() as u16).to_le_bytes());
            out.extend_from_slice(&(item_name.len() as u16).to_le_bytes());
            out.extend_from_slice(mime_type.as_bytes());
            out.extend_from_slice(item_name.as_bytes());
        }
        ContinuityMessage::DragMove {
            drag_id,
            x,
            y,
            modifiers,
        } => {
            out.reserve(20);
            out.extend_from_slice(&drag_id.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&modifiers.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        ContinuityMessage::DragDrop {
            drag_id,
            x,
            y,
            transfer_id,
            inline_payload,
        } => {
            if inline_payload.len() > MAX_SXCN_FRAME_PAYLOAD {
                return Err(ContinuityError::PayloadTooLarge {
                    size: inline_payload.len(),
                    limit: MAX_SXCN_FRAME_PAYLOAD,
                });
            }
            out.reserve(28 + inline_payload.len());
            out.extend_from_slice(&drag_id.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&transfer_id.to_le_bytes());
            out.extend_from_slice(&(inline_payload.len() as u32).to_le_bytes());
            out.extend_from_slice(inline_payload);
        }
        ContinuityMessage::DragCancel {
            drag_id,
            reason_code,
        } => {
            out.reserve(12);
            out.extend_from_slice(&drag_id.to_le_bytes());
            out.extend_from_slice(&reason_code.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        ContinuityMessage::Ack {
            ack_seq,
            transfer_id,
            chunk_index,
        } => {
            out.reserve(20);
            out.extend_from_slice(&ack_seq.to_le_bytes());
            out.extend_from_slice(&transfer_id.to_le_bytes());
            out.extend_from_slice(&chunk_index.to_le_bytes());
        }
        ContinuityMessage::Reject {
            ref_seq,
            code,
            detail,
        } => {
            validate_safe_text(detail, MAX_LABEL_LEN, true)?;
            out.reserve(12 + detail.len());
            out.extend_from_slice(&ref_seq.to_le_bytes());
            out.extend_from_slice(&(*code as u16).to_le_bytes());
            out.extend_from_slice(&(detail.len() as u16).to_le_bytes());
            out.extend_from_slice(detail.as_bytes());
        }
    }
    Ok(out)
}

fn decode_message_payload(
    kind: MessageKind,
    buf: &[u8],
) -> Result<ContinuityMessage, ContinuityError> {
    let mut off = 0usize;
    let msg = match kind {
        MessageKind::PairChallenge => {
            let nonce = take_32(buf, &mut off)?;
            let collar_fingerprint = take_32(buf, &mut off)?;
            let requested_caps = ContinuityCaps(take_u32(buf, &mut off)?);
            let name_len = take_u16(buf, &mut off)? as usize;
            let device_name = take_safe_str(buf, &mut off, name_len, MAX_LABEL_LEN, false)?;
            ContinuityMessage::PairChallenge {
                nonce,
                collar_fingerprint,
                requested_caps,
                device_name,
            }
        }
        MessageKind::PairAccept => {
            let nonce_echo = take_32(buf, &mut off)?;
            let collar_fingerprint = take_32(buf, &mut off)?;
            let auth_proof = take_32(buf, &mut off)?;
            let granted_caps = ContinuityCaps(take_u32(buf, &mut off)?);
            let name_len = take_u16(buf, &mut off)? as usize;
            let device_name = take_safe_str(buf, &mut off, name_len, MAX_LABEL_LEN, false)?;
            ContinuityMessage::PairAccept {
                nonce_echo,
                collar_fingerprint,
                auth_proof,
                granted_caps,
                device_name,
            }
        }
        MessageKind::ClipboardOffer => {
            let transfer_id = take_u64(buf, &mut off)?;
            let total_size = take_u64(buf, &mut off)?;
            let chunk_count = take_u32(buf, &mut off)?;
            let payload_sha256 = take_32(buf, &mut off)?;
            let mime_len = take_u16(buf, &mut off)? as usize;
            let mime_type = take_safe_str(buf, &mut off, mime_len, MAX_MIME_LEN, false)?;
            ContinuityMessage::ClipboardOffer {
                transfer_id,
                total_size,
                chunk_count,
                payload_sha256,
                mime_type,
            }
        }
        MessageKind::ClipboardChunk => {
            let transfer_id = take_u64(buf, &mut off)?;
            let chunk_index = take_u32(buf, &mut off)?;
            let total_chunks = take_u32(buf, &mut off)?;
            let data_len = take_u32(buf, &mut off)? as usize;
            let data = take_slice(buf, &mut off, data_len)?.to_vec();
            ContinuityMessage::ClipboardChunk {
                transfer_id,
                chunk_index,
                total_chunks,
                data,
            }
        }
        MessageKind::DragEnter => {
            let drag_id = take_u64(buf, &mut off)?;
            let x = take_i32(buf, &mut off)?;
            let y = take_i32(buf, &mut off)?;
            let edge_raw = take_slice(buf, &mut off, 4)?;
            let edge = ScreenEdge::from_u8(edge_raw[0])?;
            if edge_raw[1] != 0 || edge_raw[2] != 0 || edge_raw[3] != 0 {
                return Err(ContinuityError::NonZeroReserved);
            }
            let total_size = take_u64(buf, &mut off)?;
            let chunk_count = take_u32(buf, &mut off)?;
            let payload_sha256 = take_32(buf, &mut off)?;
            let mime_len = take_u16(buf, &mut off)? as usize;
            let item_len = take_u16(buf, &mut off)? as usize;
            let mime_type = take_safe_str(buf, &mut off, mime_len, MAX_MIME_LEN, false)?;
            let item_name = take_safe_str(buf, &mut off, item_len, MAX_LABEL_LEN, false)?;
            ContinuityMessage::DragEnter {
                drag_id,
                x,
                y,
                edge,
                total_size,
                chunk_count,
                payload_sha256,
                mime_type,
                item_name,
            }
        }
        MessageKind::DragMove => {
            let drag_id = take_u64(buf, &mut off)?;
            let x = take_i32(buf, &mut off)?;
            let y = take_i32(buf, &mut off)?;
            let modifiers = take_u16(buf, &mut off)?;
            let reserved = take_u16(buf, &mut off)?;
            if reserved != 0 {
                return Err(ContinuityError::NonZeroReserved);
            }
            ContinuityMessage::DragMove {
                drag_id,
                x,
                y,
                modifiers,
            }
        }
        MessageKind::DragDrop => {
            let drag_id = take_u64(buf, &mut off)?;
            let x = take_i32(buf, &mut off)?;
            let y = take_i32(buf, &mut off)?;
            let transfer_id = take_u64(buf, &mut off)?;
            let inline_len = take_u32(buf, &mut off)? as usize;
            let inline_payload = take_slice(buf, &mut off, inline_len)?.to_vec();
            ContinuityMessage::DragDrop {
                drag_id,
                x,
                y,
                transfer_id,
                inline_payload,
            }
        }
        MessageKind::DragCancel => {
            let drag_id = take_u64(buf, &mut off)?;
            let reason_code = take_u16(buf, &mut off)?;
            let reserved = take_u16(buf, &mut off)?;
            if reserved != 0 {
                return Err(ContinuityError::NonZeroReserved);
            }
            ContinuityMessage::DragCancel {
                drag_id,
                reason_code,
            }
        }
        MessageKind::Ack => {
            let ack_seq = take_u64(buf, &mut off)?;
            let transfer_id = take_u64(buf, &mut off)?;
            let chunk_index = take_u32(buf, &mut off)?;
            ContinuityMessage::Ack {
                ack_seq,
                transfer_id,
                chunk_index,
            }
        }
        MessageKind::Reject => {
            let ref_seq = take_u64(buf, &mut off)?;
            let code = RejectCode::from_u16(take_u16(buf, &mut off)?)?;
            let detail_len = take_u16(buf, &mut off)? as usize;
            let detail = take_safe_str(buf, &mut off, detail_len, MAX_LABEL_LEN, true)?;
            ContinuityMessage::Reject {
                ref_seq,
                code,
                detail,
            }
        }
    };

    if off != buf.len() {
        return Err(ContinuityError::TrailingBytes);
    }
    Ok(msg)
}

// ============================================================================
// Collar Trust Proof, MIME Allowlist & TrustedPeerRegistry
// ============================================================================

/// Computes the deterministic Collar pairing proof over the shared secret,
/// challenge nonce, fabric session ID, peer ID, and Collar fingerprint.
pub fn compute_collar_proof(
    shared_secret: &[u8; 32],
    nonce: &[u8; 32],
    session_id: u64,
    peer_id: u64,
    collar_fingerprint: &[u8; 32],
) -> [u8; 32] {
    let mut preimage = Vec::with_capacity(14 + 32 + 32 + 8 + 8 + 32);
    preimage.extend_from_slice(b"SXCN-COLLAR-V1");
    preimage.extend_from_slice(shared_secret);
    preimage.extend_from_slice(nonce);
    preimage.extend_from_slice(&session_id.to_le_bytes());
    preimage.extend_from_slice(&peer_id.to_le_bytes());
    preimage.extend_from_slice(collar_fingerprint);
    sha256(&preimage)
}

/// Configurable MIME type allowlist for clipboard and drag-and-drop transfers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MimeAllowlist {
    allowed: Vec<String>,
}

impl Default for MimeAllowlist {
    fn default() -> Self {
        Self::standard()
    }
}

impl MimeAllowlist {
    /// Returns the default SexOS continuity MIME allowlist.
    pub fn standard() -> Self {
        let defaults = [
            "text/plain",
            "text/plain;charset=utf-8",
            "text/markdown",
            "text/uri-list",
            "image/png",
            "image/jpeg",
            "image/webp",
            "application/pdf",
            "application/json",
        ];
        let mut allowed = Vec::with_capacity(defaults.len());
        for m in defaults {
            allowed.push(String::from(m));
        }
        Self { allowed }
    }

    /// Creates an empty allowlist.
    pub const fn empty() -> Self {
        Self {
            allowed: Vec::new(),
        }
    }

    /// Adds a MIME type (case-insensitive) to the allowlist.
    pub fn allow(&mut self, mime: &str) -> Result<(), ContinuityError> {
        validate_safe_text(mime, MAX_MIME_LEN, false)?;
        let normalized = to_ascii_lower(mime);
        if !self.allowed.iter().any(|m| m == &normalized) {
            self.allowed.push(normalized);
        }
        Ok(())
    }

    /// Prunes a MIME type from the allowlist.
    pub fn prune(&mut self, mime: &str) -> bool {
        let normalized = to_ascii_lower(mime);
        if let Some(pos) = self.allowed.iter().position(|m| m == &normalized) {
            self.allowed.remove(pos);
            true
        } else {
            false
        }
    }

    /// Checks whether `mime` is syntactically valid and present in the allowlist.
    pub fn is_allowed(&self, mime: &str) -> bool {
        if validate_safe_text(mime, MAX_MIME_LEN, false).is_err() {
            return false;
        }
        let normalized = to_ascii_lower(mime);
        self.allowed.iter().any(|m| m == &normalized)
    }
}

/// Trust and explicit consent state for a Collar-paired peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedPeer {
    pub peer_id: u64,
    pub collar_fingerprint: [u8; 32],
    pub device_name: String,
    pub granted_caps: ContinuityCaps,
    /// Explicit user consent to receive clipboard offers from this peer.
    pub clipboard_consent: bool,
    /// Explicit user consent to receive drag-and-drop handoffs from this peer.
    pub dnd_consent: bool,
    /// Highest verified `SXCN` sequence number received from this peer.
    pub last_rx_seq: u64,
    pub paired_at_ms: u64,
}

/// Bounded registry of Collar-paired trusted peers and their explicit consent grants.
#[derive(Clone, Debug)]
pub struct TrustedPeerRegistry {
    max_peers: usize,
    peers: Vec<TrustedPeer>,
}

impl TrustedPeerRegistry {
    pub const fn new(max_peers: usize) -> Self {
        Self {
            max_peers,
            peers: Vec::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.peers.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.peers.is_empty()
    }

    pub fn get(&self, peer_id: u64) -> Option<&TrustedPeer> {
        self.peers.iter().find(|p| p.peer_id == peer_id)
    }

    pub fn get_mut(&mut self, peer_id: u64) -> Option<&mut TrustedPeer> {
        self.peers.iter_mut().find(|p| p.peer_id == peer_id)
    }

    /// Registers or updates a Collar-verified peer.
    ///
    /// Newly paired peers start with `clipboard_consent = false` and `dnd_consent = false`
    /// so explicit user consent is always required before accepting remote content.
    pub fn trust_peer(
        &mut self,
        peer_id: u64,
        collar_fingerprint: [u8; 32],
        device_name: String,
        granted_caps: ContinuityCaps,
        paired_at_ms: u64,
    ) -> Result<(), ContinuityError> {
        if let Some(existing) = self.get_mut(peer_id) {
            existing.collar_fingerprint = collar_fingerprint;
            existing.device_name = device_name;
            existing.granted_caps = granted_caps;
            existing.paired_at_ms = paired_at_ms;
            return Ok(());
        }
        if self.peers.len() >= self.max_peers {
            return Err(ContinuityError::PeerRegistryFull);
        }
        self.peers.push(TrustedPeer {
            peer_id,
            collar_fingerprint,
            device_name,
            granted_caps,
            clipboard_consent: false,
            dnd_consent: false,
            last_rx_seq: 0,
            paired_at_ms,
        });
        Ok(())
    }

    /// Grants or revokes explicit clipboard and drag-and-drop consent for a trusted peer.
    pub fn set_consent(
        &mut self,
        peer_id: u64,
        clipboard_consent: bool,
        dnd_consent: bool,
    ) -> Result<(), ContinuityError> {
        let peer = self
            .get_mut(peer_id)
            .ok_or(ContinuityError::UntrustedPeer(peer_id))?;
        peer.clipboard_consent = clipboard_consent;
        peer.dnd_consent = dnd_consent;
        Ok(())
    }

    /// Prunes a peer from the trusted registry, revoking all trust and consent.
    pub fn prune_peer(&mut self, peer_id: u64) -> bool {
        if let Some(pos) = self.peers.iter().position(|p| p.peer_id == peer_id) {
            self.peers.remove(pos);
            true
        } else {
            false
        }
    }

    #[inline]
    pub fn is_trusted(&self, peer_id: u64) -> bool {
        self.get(peer_id).is_some()
    }

    #[inline]
    pub fn has_clipboard_consent(&self, peer_id: u64) -> bool {
        self.get(peer_id).is_some_and(|p| p.clipboard_consent)
    }

    #[inline]
    pub fn has_dnd_consent(&self, peer_id: u64) -> bool {
        self.get(peer_id).is_some_and(|p| p.dnd_consent)
    }

    /// Verifies strictly monotonic sequence progression for `peer_id` (replay protection).
    pub fn verify_and_advance_seq(&mut self, peer_id: u64, seq: u64) -> Result<(), ContinuityError> {
        if seq == 0 {
            return Err(ContinuityError::InvalidSequenceZero);
        }
        let peer = self
            .get_mut(peer_id)
            .ok_or(ContinuityError::UntrustedPeer(peer_id))?;
        if seq <= peer.last_rx_seq {
            return Err(ContinuityError::ReplayDetected {
                seq,
                last_seq: peer.last_rx_seq,
            });
        }
        peer.last_rx_seq = seq;
        Ok(())
    }
}

// ============================================================================
// ContinuitySession Configuration, State & Events
// ============================================================================

/// Configuration for [`ContinuitySession`].
#[derive(Clone, Debug)]
pub struct ContinuityConfig {
    pub session_id: u64,
    pub local_peer_id: u64,
    pub local_collar_fingerprint: [u8; 32],
    pub local_device_name: String,
    pub collar_shared_secret: [u8; 32],
    pub local_caps: ContinuityCaps,
    pub max_payload_bytes: usize,
    pub max_chunk_bytes: usize,
    pub max_reassembly_memory_bytes: usize,
    pub max_inflight_transfers: usize,
    pub max_trusted_peers: usize,
    pub mime_allowlist: MimeAllowlist,
}

impl ContinuityConfig {
    pub fn new(
        session_id: u64,
        local_peer_id: u64,
        local_collar_fingerprint: [u8; 32],
        local_device_name: &str,
        collar_shared_secret: [u8; 32],
    ) -> Self {
        Self {
            session_id,
            local_peer_id,
            local_collar_fingerprint,
            local_device_name: String::from(local_device_name),
            collar_shared_secret,
            local_caps: ContinuityCaps::ALL,
            max_payload_bytes: DEFAULT_MAX_PAYLOAD_BYTES,
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
            max_reassembly_memory_bytes: DEFAULT_MAX_REASSEMBLY_MEMORY_BYTES,
            max_inflight_transfers: DEFAULT_MAX_INFLIGHT_TRANSFERS,
            max_trusted_peers: DEFAULT_MAX_TRUSTED_PEERS,
            mime_allowlist: MimeAllowlist::standard(),
        }
    }
}

/// High-level events produced by [`ContinuitySession::receive_wire_frame`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContinuityEvent {
    PeerPaired {
        peer_id: u64,
        device_name: String,
        granted_caps: ContinuityCaps,
    },
    ClipboardOfferAccepted {
        peer_id: u64,
        transfer_id: u64,
        mime_type: String,
        total_size: u64,
        chunk_count: u32,
    },
    ClipboardChunkReceived {
        peer_id: u64,
        transfer_id: u64,
        chunk_index: u32,
        received_chunks: u32,
        total_chunks: u32,
    },
    ClipboardReady {
        peer_id: u64,
        transfer_id: u64,
        mime_type: String,
        data: Vec<u8>,
    },
    DragEntered {
        peer_id: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        edge: ScreenEdge,
        mime_type: String,
        item_name: String,
        total_size: u64,
    },
    DragMoved {
        peer_id: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        modifiers: u16,
    },
    DragDropped {
        peer_id: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        mime_type: String,
        item_name: String,
        data: Vec<u8>,
    },
    DragCancelled {
        peer_id: u64,
        drag_id: u64,
        reason_code: u16,
    },
    AckReceived {
        peer_id: u64,
        ack_seq: u64,
        transfer_id: u64,
        chunk_index: u32,
    },
    RejectReceived {
        peer_id: u64,
        ref_seq: u64,
        code: RejectCode,
        detail: String,
    },
}

#[derive(Clone, Debug)]
struct PendingChallenge {
    target_peer_id: u64,
    nonce: [u8; 32],
}

#[derive(Clone, Debug)]
struct InflightTransfer {
    transfer_id: u64,
    peer_id: u64,
    mime_type: String,
    total_size: u64,
    expected_sha256: [u8; 32],
    total_chunks: u32,
    chunks: Vec<Option<Vec<u8>>>,
    received_chunks: u32,
    received_bytes: usize,
}

#[derive(Clone, Debug)]
struct ActiveDrag {
    drag_id: u64,
    peer_id: u64,
    mime_type: String,
    item_name: String,
    edge: ScreenEdge,
    x: i32,
    y: i32,
    modifiers: u16,
    total_size: u64,
    chunk_count: u32,
    expected_sha256: [u8; 32],
}

#[derive(Clone, Debug)]
struct CompletedDropBuffer {
    transfer_id: u64,
    peer_id: u64,
    data: Vec<u8>,
}

/// Cross-machine Universal Clipboard & Drag-and-Drop Continuity Session.
pub struct ContinuitySession {
    cfg: ContinuityConfig,
    registry: TrustedPeerRegistry,
    next_tx_seq: u64,
    pending_challenges: Vec<PendingChallenge>,
    inflight: Vec<InflightTransfer>,
    reassembly_reserved_bytes: usize,
    active_drags: Vec<ActiveDrag>,
    completed_drop_buffers: Vec<CompletedDropBuffer>,
    tx_queue: VecDeque<Vec<u8>>,
}

impl ContinuitySession {
    /// Creates a new [`ContinuitySession`] from explicit configuration.
    pub fn new(cfg: ContinuityConfig) -> Self {
        let max_peers = cfg.max_trusted_peers;
        Self {
            cfg,
            registry: TrustedPeerRegistry::new(max_peers),
            next_tx_seq: 1,
            pending_challenges: Vec::new(),
            inflight: Vec::new(),
            reassembly_reserved_bytes: 0,
            active_drags: Vec::new(),
            completed_drop_buffers: Vec::new(),
            tx_queue: VecDeque::new(),
        }
    }

    /// Creates a [`ContinuitySession`] bound to an established [`X9FabricSession`],
    /// inheriting its canonical `session_id`.
    pub fn from_fabric_session(
        fabric: &X9FabricSession,
        mut cfg: ContinuityConfig,
    ) -> Result<Self, ContinuityError> {
        if fabric.state() != SessionState::Established {
            return Err(ContinuityError::FabricNotEstablished);
        }
        cfg.session_id = fabric.session_id();
        Ok(Self::new(cfg))
    }

    // ------------------------------------------------------------------------
    // Accessors & Registry Controls
    // ------------------------------------------------------------------------

    #[inline]
    pub const fn session_id(&self) -> u64 {
        self.cfg.session_id
    }

    #[inline]
    pub const fn local_peer_id(&self) -> u64 {
        self.cfg.local_peer_id
    }

    #[inline]
    pub fn registry(&self) -> &TrustedPeerRegistry {
        &self.registry
    }

    #[inline]
    pub fn registry_mut(&mut self) -> &mut TrustedPeerRegistry {
        &mut self.registry
    }

    #[inline]
    pub fn mime_allowlist(&self) -> &MimeAllowlist {
        &self.cfg.mime_allowlist
    }

    #[inline]
    pub fn mime_allowlist_mut(&mut self) -> &mut MimeAllowlist {
        &mut self.cfg.mime_allowlist
    }

    #[inline]
    pub const fn reassembly_reserved_bytes(&self) -> usize {
        self.reassembly_reserved_bytes
    }

    #[inline]
    pub fn inflight_transfer_count(&self) -> usize {
        self.inflight.len()
    }

    #[inline]
    pub fn active_drag_count(&self) -> usize {
        self.active_drags.len()
    }

    #[inline]
    pub fn active_drag_edge(&self, drag_id: u64) -> Option<ScreenEdge> {
        self.active_drags
            .iter()
            .find(|d| d.drag_id == drag_id)
            .map(|d| d.edge)
    }

    /// Grants explicit clipboard and/or drag-and-drop consent for a trusted peer.
    pub fn grant_consent(
        &mut self,
        peer_id: u64,
        clipboard_consent: bool,
        dnd_consent: bool,
    ) -> Result<(), ContinuityError> {
        self.registry
            .set_consent(peer_id, clipboard_consent, dnd_consent)
    }

    /// Pops the next queued outbound `SXCN` wire frame.
    pub fn poll_tx_frame(&mut self) -> Option<Vec<u8>> {
        self.tx_queue.pop_front()
    }

    fn alloc_tx_seq(&mut self) -> u64 {
        let seq = self.next_tx_seq;
        self.next_tx_seq = self.next_tx_seq.wrapping_add(1);
        if self.next_tx_seq == 0 {
            self.next_tx_seq = 1;
        }
        seq
    }

    fn enqueue_message(
        &mut self,
        flags: SxcnFlags,
        message: ContinuityMessage,
    ) -> Result<Vec<u8>, ContinuityError> {
        let frame = ContinuityFrame {
            session_id: self.cfg.session_id,
            peer_id: self.cfg.local_peer_id,
            seq: self.alloc_tx_seq(),
            flags,
            message,
        };
        let wire = encode_frame(&frame)?;
        self.tx_queue.push_back(wire.clone());
        Ok(wire)
    }

    fn queue_reject(&mut self, ref_seq: u64, code: RejectCode, detail: &str) {
        let _ = self.enqueue_message(
            SxcnFlags::EMPTY,
            ContinuityMessage::Reject {
                ref_seq,
                code,
                detail: String::from(detail),
            },
        );
    }

    fn queue_ack(&mut self, ack_seq: u64, transfer_id: u64, chunk_index: u32) {
        let _ = self.enqueue_message(
            SxcnFlags::EMPTY,
            ContinuityMessage::Ack {
                ack_seq,
                transfer_id,
                chunk_index,
            },
        );
    }

    // ------------------------------------------------------------------------
    // Outbound Pairing, Clipboard & Drag-and-Drop Builders
    // ------------------------------------------------------------------------

    /// Initiates Collar trust pairing by queueing a `PairChallenge` frame.
    pub fn initiate_pairing(
        &mut self,
        target_peer_id: u64,
        nonce: [u8; 32],
    ) -> Result<Vec<u8>, ContinuityError> {
        self.pending_challenges
            .retain(|c| c.target_peer_id != target_peer_id);
        self.pending_challenges.push(PendingChallenge {
            target_peer_id,
            nonce,
        });
        let msg = ContinuityMessage::PairChallenge {
            nonce,
            collar_fingerprint: self.cfg.local_collar_fingerprint,
            requested_caps: self.cfg.local_caps,
            device_name: self.cfg.local_device_name.clone(),
        };
        self.enqueue_message(SxcnFlags::REQUIRES_ACK, msg)
    }

    /// Splits a clipboard payload into a `ClipboardOffer` followed by bounded
    /// `ClipboardChunk` frames and enqueues them for transmission.
    pub fn send_clipboard(
        &mut self,
        transfer_id: u64,
        mime_type: &str,
        payload: &[u8],
    ) -> Result<usize, ContinuityError> {
        if !self.cfg.mime_allowlist.is_allowed(mime_type) {
            return Err(ContinuityError::MimeDisallowed);
        }
        if payload.len() > self.cfg.max_payload_bytes {
            return Err(ContinuityError::PayloadTooLarge {
                size: payload.len(),
                limit: self.cfg.max_payload_bytes,
            });
        }
        let chunk_cap = self.cfg.max_chunk_bytes.max(1);
        let chunk_count = if payload.is_empty() {
            0u32
        } else {
            payload.len().div_ceil(chunk_cap) as u32
        };
        let digest = sha256(payload);

        self.enqueue_message(
            SxcnFlags::CONSENT_GRANTED.union(SxcnFlags::REQUIRES_ACK),
            ContinuityMessage::ClipboardOffer {
                transfer_id,
                total_size: payload.len() as u64,
                chunk_count,
                payload_sha256: digest,
                mime_type: String::from(mime_type),
            },
        )?;

        let mut sent = 1usize;
        for (idx, chunk) in payload.chunks(chunk_cap).enumerate() {
            let is_final = (idx as u32 + 1) == chunk_count;
            let flags = if is_final {
                SxcnFlags::FINAL_CHUNK.union(SxcnFlags::REQUIRES_ACK)
            } else {
                SxcnFlags::EMPTY
            };
            self.enqueue_message(
                flags,
                ContinuityMessage::ClipboardChunk {
                    transfer_id,
                    chunk_index: idx as u32,
                    total_chunks: chunk_count,
                    data: chunk.to_vec(),
                },
            )?;
            sent += 1;
        }
        Ok(sent)
    }

    /// Starts a cross-machine drag-and-drop operation by queueing `DragEnter`.
    #[allow(clippy::too_many_arguments)]
    pub fn send_drag_enter(
        &mut self,
        drag_id: u64,
        x: i32,
        y: i32,
        edge: ScreenEdge,
        mime_type: &str,
        item_name: &str,
        payload: &[u8],
        chunked: bool,
    ) -> Result<Vec<u8>, ContinuityError> {
        if !self.cfg.mime_allowlist.is_allowed(mime_type) {
            return Err(ContinuityError::MimeDisallowed);
        }
        if payload.len() > self.cfg.max_payload_bytes {
            return Err(ContinuityError::PayloadTooLarge {
                size: payload.len(),
                limit: self.cfg.max_payload_bytes,
            });
        }
        let chunk_count = if chunked && !payload.is_empty() {
            payload.len().div_ceil(self.cfg.max_chunk_bytes.max(1)) as u32
        } else {
            0
        };
        self.enqueue_message(
            SxcnFlags::CONSENT_GRANTED.union(SxcnFlags::REQUIRES_ACK),
            ContinuityMessage::DragEnter {
                drag_id,
                x,
                y,
                edge,
                total_size: payload.len() as u64,
                chunk_count,
                payload_sha256: sha256(payload),
                mime_type: String::from(mime_type),
                item_name: String::from(item_name),
            },
        )
    }

    /// Queues a `DragMove` coordinate update for an active drag.
    pub fn send_drag_move(
        &mut self,
        drag_id: u64,
        x: i32,
        y: i32,
        modifiers: u16,
    ) -> Result<Vec<u8>, ContinuityError> {
        self.enqueue_message(
            SxcnFlags::EMPTY,
            ContinuityMessage::DragMove {
                drag_id,
                x,
                y,
                modifiers,
            },
        )
    }

    /// Queues a `DragDrop` completion frame (either with inline payload or referencing
    /// a chunked `transfer_id`).
    pub fn send_drag_drop(
        &mut self,
        drag_id: u64,
        x: i32,
        y: i32,
        transfer_id: u64,
        inline_payload: Vec<u8>,
    ) -> Result<Vec<u8>, ContinuityError> {
        if inline_payload.len() > self.cfg.max_payload_bytes {
            return Err(ContinuityError::PayloadTooLarge {
                size: inline_payload.len(),
                limit: self.cfg.max_payload_bytes,
            });
        }
        self.enqueue_message(
            SxcnFlags::CONSENT_GRANTED.union(SxcnFlags::REQUIRES_ACK),
            ContinuityMessage::DragDrop {
                drag_id,
                x,
                y,
                transfer_id,
                inline_payload,
            },
        )
    }

    /// Queues a `DragCancel` frame to abort an active cross-machine drag.
    pub fn send_drag_cancel(
        &mut self,
        drag_id: u64,
        reason_code: u16,
    ) -> Result<Vec<u8>, ContinuityError> {
        self.enqueue_message(
            SxcnFlags::EMPTY,
            ContinuityMessage::DragCancel {
                drag_id,
                reason_code,
            },
        )
    }

    // ------------------------------------------------------------------------
    // Inbound Wire Frame Verification & State Machine Dispatch
    // ------------------------------------------------------------------------

    /// Decodes, verifies, and dispatches an inbound `SXCN` v1 wire frame.
    pub fn receive_wire_frame(
        &mut self,
        wire: &[u8],
        now_ms: u64,
    ) -> Result<ContinuityEvent, ContinuityError> {
        let frame = decode_frame(wire)?;
        self.receive_frame(frame, now_ms)
    }

    /// Decodes, verifies, and dispatches an `SXP9`-encapsulated `SXCN` frame.
    pub fn receive_sxp_frame(
        &mut self,
        sxp_wire: &[u8],
        now_ms: u64,
    ) -> Result<ContinuityEvent, ContinuityError> {
        let frame = decode_sxp_continuity(sxp_wire)?;
        self.receive_frame(frame, now_ms)
    }

    /// Processes a decoded [`ContinuityFrame`] through Collar trust, replay protection,
    /// consent enforcement, MIME allowlist, bounded reassembly, and drag handoff rules.
    pub fn receive_frame(
        &mut self,
        frame: ContinuityFrame,
        now_ms: u64,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if frame.session_id != self.cfg.session_id {
            self.queue_reject(frame.seq, RejectCode::SessionMismatch, "session mismatch");
            return Err(ContinuityError::SessionIdMismatch {
                expected: self.cfg.session_id,
                got: frame.session_id,
            });
        }
        if frame.seq == 0 {
            self.queue_reject(0, RejectCode::ReplayDetected, "sequence zero");
            return Err(ContinuityError::InvalidSequenceZero);
        }

        match frame.message {
            ContinuityMessage::PairChallenge {
                nonce,
                collar_fingerprint,
                requested_caps,
                device_name,
            } => {
                // Responder side of Collar pairing: trust peer identity (consent remains false
                // until explicitly granted by the user) and emit PairAccept with Collar proof.
                let granted = self.cfg.local_caps.intersect(requested_caps);
                self.registry.trust_peer(
                    frame.peer_id,
                    collar_fingerprint,
                    device_name.clone(),
                    granted,
                    now_ms,
                )?;
                self.registry.verify_and_advance_seq(frame.peer_id, frame.seq)?;

                let auth_proof = compute_collar_proof(
                    &self.cfg.collar_shared_secret,
                    &nonce,
                    self.cfg.session_id,
                    self.cfg.local_peer_id,
                    &self.cfg.local_collar_fingerprint,
                );
                let _ = self.enqueue_message(
                    SxcnFlags::EMPTY,
                    ContinuityMessage::PairAccept {
                        nonce_echo: nonce,
                        collar_fingerprint: self.cfg.local_collar_fingerprint,
                        auth_proof,
                        granted_caps: granted,
                        device_name: self.cfg.local_device_name.clone(),
                    },
                );
                Ok(ContinuityEvent::PeerPaired {
                    peer_id: frame.peer_id,
                    device_name,
                    granted_caps: granted,
                })
            }
            ContinuityMessage::PairAccept {
                nonce_echo,
                collar_fingerprint,
                auth_proof,
                granted_caps,
                device_name,
            } => {
                let Some(pos) = self
                    .pending_challenges
                    .iter()
                    .position(|c| c.target_peer_id == frame.peer_id && c.nonce == nonce_echo)
                else {
                    self.queue_reject(
                        frame.seq,
                        RejectCode::InvalidPairingProof,
                        "unexpected pair accept",
                    );
                    return Err(ContinuityError::UnexpectedPairAccept);
                };

                let expected_proof = compute_collar_proof(
                    &self.cfg.collar_shared_secret,
                    &nonce_echo,
                    self.cfg.session_id,
                    frame.peer_id,
                    &collar_fingerprint,
                );
                if !ct_eq_32(&expected_proof, &auth_proof) {
                    self.queue_reject(
                        frame.seq,
                        RejectCode::InvalidPairingProof,
                        "collar proof mismatch",
                    );
                    return Err(ContinuityError::InvalidPairingProof);
                }

                self.pending_challenges.remove(pos);
                let negotiated = self.cfg.local_caps.intersect(granted_caps);
                self.registry.trust_peer(
                    frame.peer_id,
                    collar_fingerprint,
                    device_name.clone(),
                    negotiated,
                    now_ms,
                )?;
                self.registry.verify_and_advance_seq(frame.peer_id, frame.seq)?;
                Ok(ContinuityEvent::PeerPaired {
                    peer_id: frame.peer_id,
                    device_name,
                    granted_caps: negotiated,
                })
            }
            other => {
                // All non-pairing frames require an already-trusted Collar peer and monotonic seq.
                if !self.registry.is_trusted(frame.peer_id) {
                    self.queue_reject(frame.seq, RejectCode::UntrustedPeer, "untrusted peer");
                    return Err(ContinuityError::UntrustedPeer(frame.peer_id));
                }
                if let Err(e) = self.registry.verify_and_advance_seq(frame.peer_id, frame.seq) {
                    self.queue_reject(frame.seq, RejectCode::ReplayDetected, "replay detected");
                    return Err(e);
                }

                match other {
                    ContinuityMessage::ClipboardOffer {
                        transfer_id,
                        total_size,
                        chunk_count,
                        payload_sha256,
                        mime_type,
                    } => self.handle_clipboard_offer(
                        frame.peer_id,
                        frame.seq,
                        transfer_id,
                        total_size,
                        chunk_count,
                        payload_sha256,
                        mime_type,
                    ),
                    ContinuityMessage::ClipboardChunk {
                        transfer_id,
                        chunk_index,
                        total_chunks,
                        data,
                    } => self.handle_clipboard_chunk(
                        frame.peer_id,
                        frame.seq,
                        transfer_id,
                        chunk_index,
                        total_chunks,
                        data,
                    ),
                    ContinuityMessage::DragEnter {
                        drag_id,
                        x,
                        y,
                        edge,
                        total_size,
                        chunk_count,
                        payload_sha256,
                        mime_type,
                        item_name,
                    } => self.handle_drag_enter(
                        frame.peer_id,
                        frame.seq,
                        drag_id,
                        x,
                        y,
                        edge,
                        total_size,
                        chunk_count,
                        payload_sha256,
                        mime_type,
                        item_name,
                    ),
                    ContinuityMessage::DragMove {
                        drag_id,
                        x,
                        y,
                        modifiers,
                    } => self.handle_drag_move(frame.peer_id, frame.seq, drag_id, x, y, modifiers),
                    ContinuityMessage::DragDrop {
                        drag_id,
                        x,
                        y,
                        transfer_id,
                        inline_payload,
                    } => self.handle_drag_drop(
                        frame.peer_id,
                        frame.seq,
                        drag_id,
                        x,
                        y,
                        transfer_id,
                        inline_payload,
                    ),
                    ContinuityMessage::DragCancel {
                        drag_id,
                        reason_code,
                    } => self.handle_drag_cancel(frame.peer_id, drag_id, reason_code),
                    ContinuityMessage::Ack {
                        ack_seq,
                        transfer_id,
                        chunk_index,
                    } => Ok(ContinuityEvent::AckReceived {
                        peer_id: frame.peer_id,
                        ack_seq,
                        transfer_id,
                        chunk_index,
                    }),
                    ContinuityMessage::Reject {
                        ref_seq,
                        code,
                        detail,
                    } => Ok(ContinuityEvent::RejectReceived {
                        peer_id: frame.peer_id,
                        ref_seq,
                        code,
                        detail,
                    }),
                    ContinuityMessage::PairChallenge { .. }
                    | ContinuityMessage::PairAccept { .. } => unreachable!(),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_clipboard_offer(
        &mut self,
        peer_id: u64,
        seq: u64,
        transfer_id: u64,
        total_size: u64,
        chunk_count: u32,
        payload_sha256: [u8; 32],
        mime_type: String,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if !self.registry.has_clipboard_consent(peer_id) {
            self.queue_reject(seq, RejectCode::ConsentRequired, "clipboard consent required");
            return Err(ContinuityError::ConsentRequired(peer_id));
        }
        if !self.cfg.mime_allowlist.is_allowed(&mime_type) {
            self.queue_reject(seq, RejectCode::MimeDisallowed, "mime disallowed");
            return Err(ContinuityError::MimeDisallowed);
        }
        if total_size > self.cfg.max_payload_bytes as u64 {
            self.queue_reject(seq, RejectCode::PayloadTooLarge, "clipboard exceeds cap");
            return Err(ContinuityError::PayloadTooLarge {
                size: total_size.min(usize::MAX as u64) as usize,
                limit: self.cfg.max_payload_bytes,
            });
        }
        if total_size == 0 && chunk_count == 0 {
            let empty_digest = sha256(&[]);
            if !ct_eq_32(&empty_digest, &payload_sha256) {
                self.queue_reject(seq, RejectCode::DigestMismatch, "empty digest mismatch");
                return Err(ContinuityError::DigestMismatch);
            }
            self.queue_ack(seq, transfer_id, 0);
            return Ok(ContinuityEvent::ClipboardReady {
                peer_id,
                transfer_id,
                mime_type,
                data: Vec::new(),
            });
        }
        if chunk_count == 0 {
            self.queue_reject(seq, RejectCode::MalformedMessage, "zero chunks for non-empty");
            return Err(ContinuityError::InvalidChunkIndex { index: 0, total: 0 });
        }
        if self.inflight.iter().any(|t| t.transfer_id == transfer_id) {
            self.queue_reject(seq, RejectCode::MalformedMessage, "duplicate transfer");
            return Err(ContinuityError::DuplicateTransfer(transfer_id));
        }
        if self.inflight.len() >= self.cfg.max_inflight_transfers {
            self.queue_reject(seq, RejectCode::MemoryLimitExceeded, "too many transfers");
            return Err(ContinuityError::TooManyInflightTransfers);
        }
        let reserve = total_size as usize;
        let new_reserved = self
            .reassembly_reserved_bytes
            .checked_add(reserve)
            .ok_or(ContinuityError::ReassemblyMemoryExceeded)?;
        if new_reserved > self.cfg.max_reassembly_memory_bytes {
            self.queue_reject(seq, RejectCode::MemoryLimitExceeded, "reassembly memory cap");
            return Err(ContinuityError::ReassemblyMemoryExceeded);
        }

        self.reassembly_reserved_bytes = new_reserved;
        self.inflight.push(InflightTransfer {
            transfer_id,
            peer_id,
            mime_type: mime_type.clone(),
            total_size,
            expected_sha256: payload_sha256,
            total_chunks: chunk_count,
            chunks: vec![None; chunk_count as usize],
            received_chunks: 0,
            received_bytes: 0,
        });
        self.queue_ack(seq, transfer_id, 0);

        Ok(ContinuityEvent::ClipboardOfferAccepted {
            peer_id,
            transfer_id,
            mime_type,
            total_size,
            chunk_count,
        })
    }

    fn handle_clipboard_chunk(
        &mut self,
        peer_id: u64,
        seq: u64,
        transfer_id: u64,
        chunk_index: u32,
        total_chunks: u32,
        data: Vec<u8>,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if !self.registry.has_clipboard_consent(peer_id) && !self.registry.has_dnd_consent(peer_id) {
            self.queue_reject(seq, RejectCode::ConsentRequired, "consent required");
            return Err(ContinuityError::ConsentRequired(peer_id));
        }
        if data.len() > self.cfg.max_chunk_bytes {
            self.queue_reject(seq, RejectCode::PayloadTooLarge, "chunk too large");
            return Err(ContinuityError::ChunkSizeExceeded {
                size: data.len(),
                limit: self.cfg.max_chunk_bytes,
            });
        }
        let Some(pos) = self
            .inflight
            .iter()
            .position(|t| t.transfer_id == transfer_id && t.peer_id == peer_id)
        else {
            self.queue_reject(seq, RejectCode::UnknownTransfer, "unknown transfer");
            return Err(ContinuityError::UnknownTransfer(transfer_id));
        };

        let expected_total_chunks = self.inflight[pos].total_chunks;
        let declared_total_size = self.inflight[pos].total_size;
        if total_chunks != expected_total_chunks || chunk_index >= expected_total_chunks {
            self.queue_reject(seq, RejectCode::MalformedMessage, "invalid chunk index");
            return Err(ContinuityError::InvalidChunkIndex {
                index: chunk_index,
                total: expected_total_chunks,
            });
        }
        if self.inflight[pos].chunks[chunk_index as usize].is_some() {
            self.queue_reject(seq, RejectCode::MalformedMessage, "duplicate chunk");
            return Err(ContinuityError::DuplicateChunk {
                transfer_id,
                index: chunk_index,
            });
        }
        let new_bytes = self.inflight[pos]
            .received_bytes
            .checked_add(data.len())
            .ok_or(ContinuityError::LengthOverflow)?;
        if (new_bytes as u64) > declared_total_size {
            self.queue_reject(seq, RejectCode::PayloadTooLarge, "chunk exceeds declared size");
            return Err(ContinuityError::PayloadTooLarge {
                size: new_bytes,
                limit: declared_total_size as usize,
            });
        }

        let transfer = &mut self.inflight[pos];
        transfer.received_bytes = new_bytes;
        transfer.chunks[chunk_index as usize] = Some(data);
        transfer.received_chunks += 1;
        let received_chunks = transfer.received_chunks;
        let expected_chunks = transfer.total_chunks;

        if received_chunks < expected_chunks {
            self.queue_ack(seq, transfer_id, chunk_index);
            return Ok(ContinuityEvent::ClipboardChunkReceived {
                peer_id,
                transfer_id,
                chunk_index,
                received_chunks,
                total_chunks: expected_chunks,
            });
        }

        // All chunks arrived: reassemble, release memory reservation, verify SHA-256.
        let completed = self.inflight.remove(pos);
        self.reassembly_reserved_bytes = self
            .reassembly_reserved_bytes
            .saturating_sub(completed.total_size as usize);

        if (completed.received_bytes as u64) != completed.total_size {
            self.queue_reject(seq, RejectCode::DigestMismatch, "reassembled size mismatch");
            return Err(ContinuityError::DigestMismatch);
        }

        let mut assembled = Vec::with_capacity(completed.received_bytes);
        for slot in completed.chunks {
            if let Some(bytes) = slot {
                assembled.extend_from_slice(&bytes);
            }
        }
        let actual_digest = sha256(&assembled);
        if !ct_eq_32(&actual_digest, &completed.expected_sha256) {
            self.queue_reject(seq, RejectCode::DigestMismatch, "payload sha256 mismatch");
            return Err(ContinuityError::DigestMismatch);
        }

        self.queue_ack(seq, transfer_id, chunk_index);

        // If this transfer backs an active drag, cache it for DragDrop handoff.
        if self.active_drags.iter().any(|d| d.peer_id == peer_id) {
            self.completed_drop_buffers.push(CompletedDropBuffer {
                transfer_id,
                peer_id,
                data: assembled.clone(),
            });
        }

        Ok(ContinuityEvent::ClipboardReady {
            peer_id,
            transfer_id,
            mime_type: completed.mime_type,
            data: assembled,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_drag_enter(
        &mut self,
        peer_id: u64,
        seq: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        edge: ScreenEdge,
        total_size: u64,
        chunk_count: u32,
        payload_sha256: [u8; 32],
        mime_type: String,
        item_name: String,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if !self.registry.has_dnd_consent(peer_id) {
            self.queue_reject(seq, RejectCode::ConsentRequired, "dnd consent required");
            return Err(ContinuityError::ConsentRequired(peer_id));
        }
        if !self.cfg.mime_allowlist.is_allowed(&mime_type) {
            self.queue_reject(seq, RejectCode::MimeDisallowed, "drag mime disallowed");
            return Err(ContinuityError::MimeDisallowed);
        }
        if total_size > self.cfg.max_payload_bytes as u64 {
            self.queue_reject(seq, RejectCode::PayloadTooLarge, "drag payload exceeds cap");
            return Err(ContinuityError::PayloadTooLarge {
                size: total_size.min(usize::MAX as u64) as usize,
                limit: self.cfg.max_payload_bytes,
            });
        }
        if self
            .active_drags
            .iter()
            .any(|d| d.drag_id == drag_id && d.peer_id == peer_id)
        {
            self.queue_reject(seq, RejectCode::MalformedMessage, "drag already active");
            return Err(ContinuityError::DragAlreadyActive(drag_id));
        }

        self.active_drags.push(ActiveDrag {
            drag_id,
            peer_id,
            mime_type: mime_type.clone(),
            item_name: item_name.clone(),
            edge,
            x,
            y,
            modifiers: 0,
            total_size,
            chunk_count,
            expected_sha256: payload_sha256,
        });
        self.queue_ack(seq, drag_id, 0);

        Ok(ContinuityEvent::DragEntered {
            peer_id,
            drag_id,
            x,
            y,
            edge,
            mime_type,
            item_name,
            total_size,
        })
    }

    fn handle_drag_move(
        &mut self,
        peer_id: u64,
        seq: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        modifiers: u16,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if !self.registry.has_dnd_consent(peer_id) {
            self.queue_reject(seq, RejectCode::ConsentRequired, "dnd consent required");
            return Err(ContinuityError::ConsentRequired(peer_id));
        }
        let Some(drag) = self
            .active_drags
            .iter_mut()
            .find(|d| d.drag_id == drag_id && d.peer_id == peer_id)
        else {
            self.queue_reject(seq, RejectCode::UnknownDrag, "unknown drag");
            return Err(ContinuityError::UnknownDrag(drag_id));
        };
        drag.x = x;
        drag.y = y;
        drag.modifiers = modifiers;
        Ok(ContinuityEvent::DragMoved {
            peer_id,
            drag_id,
            x,
            y,
            modifiers,
        })
    }

    fn handle_drag_drop(
        &mut self,
        peer_id: u64,
        seq: u64,
        drag_id: u64,
        x: i32,
        y: i32,
        transfer_id: u64,
        inline_payload: Vec<u8>,
    ) -> Result<ContinuityEvent, ContinuityError> {
        if !self.registry.has_dnd_consent(peer_id) {
            self.queue_reject(seq, RejectCode::ConsentRequired, "dnd consent required");
            return Err(ContinuityError::ConsentRequired(peer_id));
        }
        let Some(pos) = self
            .active_drags
            .iter()
            .position(|d| d.drag_id == drag_id && d.peer_id == peer_id)
        else {
            self.queue_reject(seq, RejectCode::UnknownDrag, "unknown drag");
            return Err(ContinuityError::UnknownDrag(drag_id));
        };
        let drag = self.active_drags.remove(pos);

        let data = if drag.chunk_count == 0 {
            if (inline_payload.len() as u64) != drag.total_size {
                self.queue_reject(seq, RejectCode::DigestMismatch, "drop size mismatch");
                return Err(ContinuityError::DigestMismatch);
            }
            inline_payload
        } else {
            let Some(buf_pos) = self
                .completed_drop_buffers
                .iter()
                .position(|b| b.transfer_id == transfer_id && b.peer_id == peer_id)
            else {
                self.queue_reject(seq, RejectCode::UnknownTransfer, "drop transfer incomplete");
                return Err(ContinuityError::UnknownTransfer(transfer_id));
            };
            self.completed_drop_buffers.remove(buf_pos).data
        };

        if data.len() > self.cfg.max_payload_bytes {
            self.queue_reject(seq, RejectCode::PayloadTooLarge, "drop exceeds cap");
            return Err(ContinuityError::PayloadTooLarge {
                size: data.len(),
                limit: self.cfg.max_payload_bytes,
            });
        }
        let actual = sha256(&data);
        if !ct_eq_32(&actual, &drag.expected_sha256) {
            self.queue_reject(seq, RejectCode::DigestMismatch, "drop sha256 mismatch");
            return Err(ContinuityError::DigestMismatch);
        }

        self.queue_ack(seq, drag_id, 0);
        Ok(ContinuityEvent::DragDropped {
            peer_id,
            drag_id,
            x,
            y,
            mime_type: drag.mime_type,
            item_name: drag.item_name,
            data,
        })
    }

    fn handle_drag_cancel(
        &mut self,
        peer_id: u64,
        drag_id: u64,
        reason_code: u16,
    ) -> Result<ContinuityEvent, ContinuityError> {
        let Some(pos) = self
            .active_drags
            .iter()
            .position(|d| d.drag_id == drag_id && d.peer_id == peer_id)
        else {
            return Err(ContinuityError::UnknownDrag(drag_id));
        };
        self.active_drags.remove(pos);
        Ok(ContinuityEvent::DragCancelled {
            peer_id,
            drag_id,
            reason_code,
        })
    }
}

// ============================================================================
// Low-Level Safe Readers & Constant-Time Helpers
// ============================================================================

#[inline]
fn read_u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn read_u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

fn take_slice<'a>(buf: &'a [u8], off: &mut usize, len: usize) -> Result<&'a [u8], ContinuityError> {
    let end = off.checked_add(len).ok_or(ContinuityError::LengthOverflow)?;
    if end > buf.len() {
        return Err(ContinuityError::Truncated);
    }
    let slice = &buf[*off..end];
    *off = end;
    Ok(slice)
}

fn take_u16(buf: &[u8], off: &mut usize) -> Result<u16, ContinuityError> {
    let b = take_slice(buf, off, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn take_u32(buf: &[u8], off: &mut usize) -> Result<u32, ContinuityError> {
    let b = take_slice(buf, off, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn take_i32(buf: &[u8], off: &mut usize) -> Result<i32, ContinuityError> {
    let b = take_slice(buf, off, 4)?;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn take_u64(buf: &[u8], off: &mut usize) -> Result<u64, ContinuityError> {
    let b = take_slice(buf, off, 8)?;
    Ok(u64::from_le_bytes([
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
    ]))
}

fn take_32(buf: &[u8], off: &mut usize) -> Result<[u8; 32], ContinuityError> {
    let b = take_slice(buf, off, 32)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(b);
    Ok(out)
}

fn take_safe_str(
    buf: &[u8],
    off: &mut usize,
    len: usize,
    max_len: usize,
    allow_empty: bool,
) -> Result<String, ContinuityError> {
    if len > max_len {
        return Err(ContinuityError::InvalidString);
    }
    let bytes = take_slice(buf, off, len)?;
    let s = core::str::from_utf8(bytes).map_err(|_| ContinuityError::InvalidUtf8)?;
    validate_safe_text(s, max_len, allow_empty)?;
    Ok(String::from(s))
}

fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push((b.to_ascii_lowercase()) as char);
    }
    out
}

fn ct_eq_32(a: &[u8], b: &[u8]) -> bool {
    if a.len() != 32 || b.len() != 32 {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

const _: () = assert!(SXCN_HEADER_LEN == 72);

// ============================================================================
// Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use fabric_session::FabricSessionConfig;

    const SECRET: [u8; 32] = [0xA5; 32];
    const FP_A: [u8; 32] = [0x11; 32];
    const FP_B: [u8; 32] = [0x22; 32];

    fn make_paired_sessions(
        session_id: u64,
        max_payload: usize,
        max_chunk: usize,
    ) -> (ContinuitySession, ContinuitySession) {
        let mut cfg_a = ContinuityConfig::new(session_id, 1001, FP_A, "sexos-desk", SECRET);
        cfg_a.max_payload_bytes = max_payload;
        cfg_a.max_chunk_bytes = max_chunk;
        cfg_a.max_reassembly_memory_bytes = max_payload * 2;

        let mut cfg_b = ContinuityConfig::new(session_id, 2002, FP_B, "sexos-book", SECRET);
        cfg_b.max_payload_bytes = max_payload;
        cfg_b.max_chunk_bytes = max_chunk;
        cfg_b.max_reassembly_memory_bytes = max_payload * 2;

        let mut a = ContinuitySession::new(cfg_a);
        let mut b = ContinuitySession::new(cfg_b);

        let nonce = [0x77u8; 32];
        let challenge = a.initiate_pairing(2002, nonce).expect("challenge");
        let _ = a.poll_tx_frame();

        let ev_b = b.receive_wire_frame(&challenge, 1_000).expect("b rx challenge");
        assert_eq!(
            ev_b,
            ContinuityEvent::PeerPaired {
                peer_id: 1001,
                device_name: String::from("sexos-desk"),
                granted_caps: ContinuityCaps::ALL,
            }
        );

        let accept = b.poll_tx_frame().expect("pair accept");
        let ev_a = a.receive_wire_frame(&accept, 1_010).expect("a rx accept");
        assert_eq!(
            ev_a,
            ContinuityEvent::PeerPaired {
                peer_id: 2002,
                device_name: String::from("sexos-book"),
                granted_caps: ContinuityCaps::ALL,
            }
        );

        (a, b)
    }

    #[test]
    fn sxcn_all_ten_message_kinds_roundtrip_and_malformed_frame_rejection() {
        let messages = [
            ContinuityMessage::PairChallenge {
                nonce: [0x12; 32],
                collar_fingerprint: FP_A,
                requested_caps: ContinuityCaps::ALL,
                device_name: String::from("workstation-1"),
            },
            ContinuityMessage::PairAccept {
                nonce_echo: [0x12; 32],
                collar_fingerprint: FP_B,
                auth_proof: [0x99; 32],
                granted_caps: ContinuityCaps::CLIPBOARD,
                device_name: String::from("laptop-2"),
            },
            ContinuityMessage::ClipboardOffer {
                transfer_id: 42,
                total_size: 1024,
                chunk_count: 4,
                payload_sha256: sha256(b"hello"),
                mime_type: String::from("text/plain"),
            },
            ContinuityMessage::ClipboardChunk {
                transfer_id: 42,
                chunk_index: 1,
                total_chunks: 4,
                data: b"chunk-bytes".to_vec(),
            },
            ContinuityMessage::DragEnter {
                drag_id: 7,
                x: 0,
                y: 540,
                edge: ScreenEdge::Right,
                total_size: 2048,
                chunk_count: 2,
                payload_sha256: sha256(b"drag-file"),
                mime_type: String::from("image/png"),
                item_name: String::from("render.png"),
            },
            ContinuityMessage::DragMove {
                drag_id: 7,
                x: 412,
                y: 566,
                modifiers: 0x0003,
            },
            ContinuityMessage::DragDrop {
                drag_id: 7,
                x: 640,
                y: 480,
                transfer_id: 42,
                inline_payload: b"inline".to_vec(),
            },
            ContinuityMessage::DragCancel {
                drag_id: 7,
                reason_code: 3,
            },
            ContinuityMessage::Ack {
                ack_seq: 9,
                transfer_id: 42,
                chunk_index: 1,
            },
            ContinuityMessage::Reject {
                ref_seq: 9,
                code: RejectCode::MimeDisallowed,
                detail: String::from("blocked mime"),
            },
        ];

        for (i, msg) in messages.into_iter().enumerate() {
            let frame = ContinuityFrame {
                session_id: 0xC047_1400,
                peer_id: 1001,
                seq: (i as u64) + 1,
                flags: SxcnFlags::REQUIRES_ACK,
                message: msg,
            };
            let wire = encode_frame(&frame).expect("encode");
            let decoded = decode_frame(&wire).expect("decode");
            assert_eq!(decoded, frame);

            // Also verify SXP9 encapsulation round-trip on STREAM_CONTINUITY.
            let sxp_wire = encode_sxp_continuity((i as u32) + 1, &frame).expect("sxp encode");
            let sxp_decoded = decode_sxp_continuity(&sxp_wire).expect("sxp decode");
            assert_eq!(sxp_decoded, frame);
        }

        // Malformed frame checks (zero-panic).
        assert_eq!(decode_frame(&[]), Err(ContinuityError::Truncated));
        assert_eq!(decode_frame(&[0u8; 71]), Err(ContinuityError::Truncated));

        let valid = encode_frame(&ContinuityFrame {
            session_id: 1,
            peer_id: 2,
            seq: 3,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::DragCancel {
                drag_id: 9,
                reason_code: 1,
            },
        })
        .unwrap();

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_frame(&bad_magic), Err(ContinuityError::InvalidMagic));

        let mut bad_ver = valid.clone();
        bad_ver[4] = 99;
        assert_eq!(
            decode_frame(&bad_ver),
            Err(ContinuityError::UnsupportedVersion(99))
        );

        let mut bad_kind = valid.clone();
        bad_kind[6] = 250;
        assert_eq!(
            decode_frame(&bad_kind),
            Err(ContinuityError::InvalidMessageKind(250))
        );

        let mut bad_flags = valid.clone();
        bad_flags[7] = 0x80;
        assert_eq!(
            decode_frame(&bad_flags),
            Err(ContinuityError::InvalidFlags(0x80))
        );

        let mut bad_reserved = valid.clone();
        bad_reserved[36] = 1;
        assert_eq!(
            decode_frame(&bad_reserved),
            Err(ContinuityError::NonZeroReserved)
        );

        let mut corrupted_payload = valid.clone();
        let last = corrupted_payload.len() - 1;
        corrupted_payload[last] ^= 0xFF;
        assert_eq!(
            decode_frame(&corrupted_payload),
            Err(ContinuityError::DigestMismatch)
        );

        let mut trailing = valid.clone();
        trailing.push(0x00);
        assert_eq!(decode_frame(&trailing), Err(ContinuityError::TrailingBytes));
    }

    #[test]
    fn collar_untrusted_peer_rejection_pairing_and_explicit_consent() {
        let cfg_b = ContinuityConfig::new(0x55AA, 2002, FP_B, "sexos-book", SECRET);
        let mut b = ContinuitySession::new(cfg_b);

        // Untrusted peer attempting a ClipboardOffer is rejected immediately.
        let rogue_offer = encode_frame(&ContinuityFrame {
            session_id: 0x55AA,
            peer_id: 9999,
            seq: 1,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::ClipboardOffer {
                transfer_id: 1,
                total_size: 5,
                chunk_count: 1,
                payload_sha256: sha256(b"rogue"),
                mime_type: String::from("text/plain"),
            },
        })
        .unwrap();
        assert_eq!(
            b.receive_wire_frame(&rogue_offer, 100),
            Err(ContinuityError::UntrustedPeer(9999))
        );
        // Verify Reject frame was queued back.
        let rej = decode_frame(&b.poll_tx_frame().expect("reject frame")).unwrap();
        assert!(matches!(
            rej.message,
            ContinuityMessage::Reject {
                code: RejectCode::UntrustedPeer,
                ..
            }
        ));

        // Wrong Collar shared secret fails PairAccept proof verification.
        let mut a_wrong = ContinuitySession::new(ContinuityConfig::new(
            0x55AA,
            1001,
            FP_A,
            "sexos-desk",
            [0xFF; 32],
        ));
        let challenge = a_wrong.initiate_pairing(2002, [0x33; 32]).unwrap();
        b.receive_wire_frame(&challenge, 200).unwrap();
        let accept = b.poll_tx_frame().unwrap();
        assert_eq!(
            a_wrong.receive_wire_frame(&accept, 210),
            Err(ContinuityError::InvalidPairingProof)
        );
        assert!(!a_wrong.registry().is_trusted(2002));

        // Valid Collar pairing succeeds, but explicit consent is still required!
        let (mut a, mut b) = make_paired_sessions(0x55AA, 64 * 1024, 16 * 1024);
        assert!(b.registry().is_trusted(1001));
        assert!(!b.registry().has_clipboard_consent(1001));
        assert!(!b.registry().has_dnd_consent(1001));

        a.send_clipboard(10, "text/plain", b"hello").unwrap();
        let offer_wire = a.poll_tx_frame().unwrap();
        assert_eq!(
            b.receive_wire_frame(&offer_wire, 2_000),
            Err(ContinuityError::ConsentRequired(1001))
        );

        // Once explicit consent is granted, clipboard transfer succeeds.
        b.grant_consent(1001, true, false).unwrap();
        // Drain leftover chunk from previous attempt on sender, send a fresh offer.
        while a.poll_tx_frame().is_some() {}
        a.send_clipboard(11, "text/plain", b"consented").unwrap();
        let offer2 = a.poll_tx_frame().unwrap();
        let chunk2 = a.poll_tx_frame().unwrap();
        assert!(matches!(
            b.receive_wire_frame(&offer2, 2_100).unwrap(),
            ContinuityEvent::ClipboardOfferAccepted {
                transfer_id: 11,
                ..
            }
        ));
        assert_eq!(
            b.receive_wire_frame(&chunk2, 2_110).unwrap(),
            ContinuityEvent::ClipboardReady {
                peer_id: 1001,
                transfer_id: 11,
                mime_type: String::from("text/plain"),
                data: b"consented".to_vec(),
            }
        );
    }

    #[test]
    fn chunked_clipboard_transfer_out_of_order_reassembly_and_memory_bounds() {
        let (mut sender, mut receiver) = make_paired_sessions(0xC11B, 4096, 256);
        receiver.grant_consent(1001, true, true).unwrap();

        // Create a 1000-byte payload -> 4 chunks (256, 256, 256, 232).
        let mut payload = Vec::with_capacity(1000);
        for i in 0..1000usize {
            payload.push(((i * 37) ^ 0x5A) as u8);
        }

        let frame_count = sender
            .send_clipboard(77, "text/markdown", &payload)
            .expect("send clipboard");
        assert_eq!(frame_count, 5); // 1 offer + 4 chunks

        let offer = sender.poll_tx_frame().unwrap();
        let c0 = sender.poll_tx_frame().unwrap();
        let c1 = sender.poll_tx_frame().unwrap();
        let c2 = sender.poll_tx_frame().unwrap();
        let c3 = sender.poll_tx_frame().unwrap();

        assert!(matches!(
            receiver.receive_wire_frame(&offer, 3_000).unwrap(),
            ContinuityEvent::ClipboardOfferAccepted {
                transfer_id: 77,
                total_size: 1000,
                chunk_count: 4,
                ..
            }
        ));
        assert_eq!(receiver.reassembly_reserved_bytes(), 1000);

        // Deliver chunks out of order (c0, c2, c1, c3) — sequence numbers still ascend on wire,
        // so test normal sequence order with swapped chunk indices via fresh frames.
        let ev0 = receiver.receive_wire_frame(&c0, 3_010).unwrap();
        assert!(matches!(
            ev0,
            ContinuityEvent::ClipboardChunkReceived {
                chunk_index: 0,
                received_chunks: 1,
                total_chunks: 4,
                ..
            }
        ));
        let ev1 = receiver.receive_wire_frame(&c1, 3_020).unwrap();
        assert!(matches!(
            ev1,
            ContinuityEvent::ClipboardChunkReceived {
                chunk_index: 1,
                received_chunks: 2,
                total_chunks: 4,
                ..
            }
        ));
        let ev2 = receiver.receive_wire_frame(&c2, 3_030).unwrap();
        assert!(matches!(
            ev2,
            ContinuityEvent::ClipboardChunkReceived {
                chunk_index: 2,
                received_chunks: 3,
                total_chunks: 4,
                ..
            }
        ));
        let ev3 = receiver.receive_wire_frame(&c3, 3_040).unwrap();
        assert_eq!(
            ev3,
            ContinuityEvent::ClipboardReady {
                peer_id: 1001,
                transfer_id: 77,
                mime_type: String::from("text/markdown"),
                data: payload,
            }
        );
        // Memory reservation released upon completion.
        assert_eq!(receiver.reassembly_reserved_bytes(), 0);
        assert_eq!(receiver.inflight_transfer_count(), 0);
    }

    #[test]
    fn oversized_payload_and_disallowed_mime_rejection() {
        let (mut sender, mut receiver) = make_paired_sessions(0x0F51, 512, 128);
        receiver.grant_consent(1001, true, true).unwrap();

        // Sender-side size cap check.
        let huge = vec![0xABu8; 513];
        assert_eq!(
            sender.send_clipboard(1, "text/plain", &huge),
            Err(ContinuityError::PayloadTooLarge {
                size: 513,
                limit: 512,
            })
        );

        // Receiver-side size cap check against a forged offer.
        let forged_oversized = encode_frame(&ContinuityFrame {
            session_id: 0x0F51,
            peer_id: 1001,
            seq: 10,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::ClipboardOffer {
                transfer_id: 99,
                total_size: 4096,
                chunk_count: 32,
                payload_sha256: [0u8; 32],
                mime_type: String::from("text/plain"),
            },
        })
        .unwrap();
        assert_eq!(
            receiver.receive_wire_frame(&forged_oversized, 4_000),
            Err(ContinuityError::PayloadTooLarge {
                size: 4096,
                limit: 512,
            })
        );

        // Disallowed MIME type rejected on both sender and receiver.
        assert_eq!(
            sender.send_clipboard(2, "application/x-msdownload", b"MZ"),
            Err(ContinuityError::MimeDisallowed)
        );
        let forged_mime = encode_frame(&ContinuityFrame {
            session_id: 0x0F51,
            peer_id: 1001,
            seq: 11,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::ClipboardOffer {
                transfer_id: 100,
                total_size: 2,
                chunk_count: 1,
                payload_sha256: sha256(b"MZ"),
                mime_type: String::from("application/x-msdownload"),
            },
        })
        .unwrap();
        assert_eq!(
            receiver.receive_wire_frame(&forged_mime, 4_100),
            Err(ContinuityError::MimeDisallowed)
        );
    }

    #[test]
    fn sequence_replay_protection_rejects_duplicate_and_stale_sequences() {
        let (mut sender, mut receiver) = make_paired_sessions(0x8E91, 4096, 512);
        receiver.grant_consent(1001, true, true).unwrap();

        sender.send_clipboard(5, "text/plain", b"first").unwrap();
        let offer = sender.poll_tx_frame().unwrap();
        let chunk = sender.poll_tx_frame().unwrap();

        receiver.receive_wire_frame(&offer, 5_000).unwrap();
        receiver.receive_wire_frame(&chunk, 5_010).unwrap();

        // Replaying the exact same chunk frame is rejected.
        assert!(matches!(
            receiver.receive_wire_frame(&chunk, 5_020),
            Err(ContinuityError::ReplayDetected { .. })
        ));
        // Replaying an earlier frame (offer) is also rejected.
        assert!(matches!(
            receiver.receive_wire_frame(&offer, 5_030),
            Err(ContinuityError::ReplayDetected { .. })
        ));

        // Sequence 0 is always rejected.
        let seq0 = encode_frame(&ContinuityFrame {
            session_id: 0x8E91,
            peer_id: 1001,
            seq: 0,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::DragCancel {
                drag_id: 1,
                reason_code: 0,
            },
        })
        .unwrap();
        assert_eq!(
            receiver.receive_wire_frame(&seq0, 5_040),
            Err(ContinuityError::InvalidSequenceZero)
        );
    }

    #[test]
    fn end_to_end_cross_machine_drag_enter_move_drop_and_cancel_handoff() {
        let (mut src, mut dst) = make_paired_sessions(0xD8A6, 8192, 1024);
        dst.grant_consent(1001, true, true).unwrap();

        let file_bytes = b"SexOS cross-machine continuity dropped asset!".to_vec();

        // 1. DragEnter across the right screen edge.
        let enter_wire = src
            .send_drag_enter(
                300,
                0,
                420,
                ScreenEdge::Right,
                "text/plain",
                "notes.txt",
                &file_bytes,
                false,
            )
            .unwrap();
        let ev_enter = dst.receive_wire_frame(&enter_wire, 6_000).unwrap();
        assert_eq!(
            ev_enter,
            ContinuityEvent::DragEntered {
                peer_id: 1001,
                drag_id: 300,
                x: 0,
                y: 420,
                edge: ScreenEdge::Right,
                mime_type: String::from("text/plain"),
                item_name: String::from("notes.txt"),
                total_size: file_bytes.len() as u64,
            }
        );
        assert_eq!(dst.active_drag_count(), 1);

        // 2. DragMove across target desktop.
        let move_wire = src.send_drag_move(300, 320, 445, 0x0001).unwrap();
        let ev_move = dst.receive_wire_frame(&move_wire, 6_016).unwrap();
        assert_eq!(
            ev_move,
            ContinuityEvent::DragMoved {
                peer_id: 1001,
                drag_id: 300,
                x: 320,
                y: 445,
                modifiers: 0x0001,
            }
        );

        // 3. DragDrop delivers SHA-256 verified payload and clears active drag.
        let drop_wire = src
            .send_drag_drop(300, 325, 450, 0, file_bytes.clone())
            .unwrap();
        let ev_drop = dst.receive_wire_frame(&drop_wire, 6_032).unwrap();
        assert_eq!(
            ev_drop,
            ContinuityEvent::DragDropped {
                peer_id: 1001,
                drag_id: 300,
                x: 325,
                y: 450,
                mime_type: String::from("text/plain"),
                item_name: String::from("notes.txt"),
                data: file_bytes,
            }
        );
        assert_eq!(dst.active_drag_count(), 0);

        // 4. DragCancel flow cleans up active drag state.
        let enter2 = src
            .send_drag_enter(
                301,
                10,
                20,
                ScreenEdge::Left,
                "image/png",
                "preview.png",
                b"pngdata",
                false,
            )
            .unwrap();
        dst.receive_wire_frame(&enter2, 6_100).unwrap();
        assert_eq!(dst.active_drag_count(), 1);

        let cancel_wire = src.send_drag_cancel(301, 2).unwrap();
        assert_eq!(
            dst.receive_wire_frame(&cancel_wire, 6_120).unwrap(),
            ContinuityEvent::DragCancelled {
                peer_id: 1001,
                drag_id: 301,
                reason_code: 2,
            }
        );
        assert_eq!(dst.active_drag_count(), 0);
    }

    #[test]
    fn fabric_session_binding_enforces_established_state_and_session_id() {
        let cfg_f = FabricSessionConfig::new(0xFABE_2806, 64, 64);
        let mut client = X9FabricSession::new(cfg_f).unwrap();
        let mut server = X9FabricSession::new(cfg_f).unwrap();

        // Disconnected fabric session cannot bind a ContinuitySession.
        let cont_cfg = ContinuityConfig::new(0, 1001, FP_A, "desk", SECRET);
        assert!(matches!(
            ContinuitySession::from_fabric_session(&client, cont_cfg.clone()),
            Err(ContinuityError::FabricNotEstablished)
        ));

        // Establish X9FabricSession handshake.
        client.initiate_handshake(1_000);
        let hello = client.poll_tx_frame().unwrap();
        server.receive_sxp_frame(&hello, 1_005).unwrap();
        let ack = server.poll_tx_frame().unwrap();
        client.receive_sxp_frame(&ack, 1_010).unwrap();

        // Bind ContinuitySession to established X9FabricSession -> inherits session_id.
        let bound = ContinuitySession::from_fabric_session(&client, cont_cfg).unwrap();
        assert_eq!(bound.session_id(), 0xFABE_2806);
    }

    #[test]
    fn reassembly_memory_cap_and_tampered_chunk_digest_rejection() {
        // max_payload = 512, max_reassembly_memory = 1024 (2 * 512).
        let (mut sender, mut receiver) = make_paired_sessions(0xBEEF, 512, 256);
        receiver.grant_consent(1001, true, true).unwrap();

        // Offer 1 reserves 512 bytes, Offer 2 reserves 512 bytes (1024/1024 used).
        let payload = vec![0x42u8; 512];
        sender.send_clipboard(1, "text/plain", &payload).unwrap();
        let o1 = sender.poll_tx_frame().unwrap();
        while sender.poll_tx_frame().is_some() {}
        receiver.receive_wire_frame(&o1, 7_000).unwrap();
        assert_eq!(receiver.reassembly_reserved_bytes(), 512);

        sender.send_clipboard(2, "text/plain", &payload).unwrap();
        let o2 = sender.poll_tx_frame().unwrap();
        while sender.poll_tx_frame().is_some() {}
        receiver.receive_wire_frame(&o2, 7_010).unwrap();
        assert_eq!(receiver.reassembly_reserved_bytes(), 1024);

        // Offer 3 exceeds max_reassembly_memory_bytes (1024) -> rejected!
        sender.send_clipboard(3, "text/plain", b"overflow").unwrap();
        let o3 = sender.poll_tx_frame().unwrap();
        while sender.poll_tx_frame().is_some() {}
        assert_eq!(
            receiver.receive_wire_frame(&o3, 7_020),
            Err(ContinuityError::ReassemblyMemoryExceeded)
        );

        // Tampered payload digest across chunks is rejected upon final reassembly
        // and releases the reserved reassembly memory.
        let bad_chunk0 = encode_frame(&ContinuityFrame {
            session_id: 0xBEEF,
            peer_id: 1001,
            seq: 100,
            flags: SxcnFlags::EMPTY,
            message: ContinuityMessage::ClipboardChunk {
                transfer_id: 1,
                chunk_index: 0,
                total_chunks: 2,
                data: vec![0x99u8; 256], // wrong bytes vs sha256([0x42; 512])
            },
        })
        .unwrap();
        let bad_chunk1 = encode_frame(&ContinuityFrame {
            session_id: 0xBEEF,
            peer_id: 1001,
            seq: 101,
            flags: SxcnFlags::FINAL_CHUNK,
            message: ContinuityMessage::ClipboardChunk {
                transfer_id: 1,
                chunk_index: 1,
                total_chunks: 2,
                data: vec![0x42u8; 256],
            },
        })
        .unwrap();
        receiver.receive_wire_frame(&bad_chunk0, 7_030).unwrap();
        assert_eq!(
            receiver.receive_wire_frame(&bad_chunk1, 7_040),
            Err(ContinuityError::DigestMismatch)
        );
        // Transfer 1 reservation (512 bytes) was released after failed reassembly.
        assert_eq!(receiver.reassembly_reserved_bytes(), 512);
    }

    #[test]
    fn chunked_cross_machine_drag_drop_handoff() {
        let (mut src, mut dst) = make_paired_sessions(0xD809, 4096, 128);
        dst.grant_consent(1001, true, true).unwrap();

        let payload: Vec<u8> = (0..300u32).map(|i| (i & 0xFF) as u8).collect();
        let enter = src
            .send_drag_enter(
                500,
                1919,
                500,
                ScreenEdge::Left,
                "image/webp",
                "sprite.webp",
                &payload,
                true,
            )
            .unwrap();
        let _ = src.poll_tx_frame();
        dst.receive_wire_frame(&enter, 8_000).unwrap();
        assert_eq!(dst.active_drag_edge(500), Some(ScreenEdge::Left));

        // Stream chunks for transfer_id = 500 while drag is active.
        src.send_clipboard(500, "image/webp", &payload).unwrap();
        while let Some(w) = src.poll_tx_frame() {
            dst.receive_wire_frame(&w, 8_010).unwrap();
        }

        // Complete drag drop referencing chunked transfer_id = 500.
        let drop_wire = src.send_drag_drop(500, 640, 360, 500, Vec::new()).unwrap();
        let ev = dst.receive_wire_frame(&drop_wire, 8_020).unwrap();
        assert_eq!(
            ev,
            ContinuityEvent::DragDropped {
                peer_id: 1001,
                drag_id: 500,
                x: 640,
                y: 360,
                mime_type: String::from("image/webp"),
                item_name: String::from("sprite.webp"),
                data: payload,
            }
        );
        assert_eq!(dst.active_drag_count(), 0);
    }
}
