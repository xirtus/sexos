// SPDX-License-Identifier: GPL-3.0-only
//! Unified X9 Distributed OS Fabric Session for Tether and SexOS.
//!
//! `#![no_std]` + `alloc` zero-panic session multiplexer unifying:
//! - `remote_display` (`SXRD` tile-based delta-XOR + RLE RGBA8888 frames)
//! - `remote_audio` (`XA` RTP-lite IMA-ADPCM 4:1 stereo + adaptive jitter buffer)
//! - `render_offload` (`SXRO`/`SXOA`/`SXOC`/`SXOH` distributed Splicy/Polyamour render jobs)
//! - `SXIN` remote pointer/keyboard/UTF-8 input events
//!
//! All channels are multiplexed over a single canonical `SXP9` session with:
//! - Strict 4-tier channel priority (`Input > Audio > Display > RenderOffload`)
//! - Session handshake and capability negotiation (`SXFC` control frames)
//! - Adaptive congestion feedback (throttles display tile quality & pauses
//!   background render-offload chunks on RTT/loss spikes so audio & input stay jitter-free)
//! - Heartbeat keepalive with RTT estimation and idle timeout detection
//! - Sequence-tracked seamless reconnect resume with unacked frame replay and RX deduplication

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(test))]
use crate::remote_audio::{
    encode_adpcm_frame, AdpcmStereoState, AudioError, JitterBuffer, JitterBufferConfig,
    PopAudioFrame, PushOutcome, RtpLitePacket, MAX_RTP_LITE_PAYLOAD, RTP_LITE_HEADER_LEN,
};
#[cfg(not(test))]
use crate::remote_display::{
    decode_damage_frame, decode_input_event, encode_input_event, framebuffer_byte_len,
    BandwidthGovernor, DecodedDamageFrame, DisplayError, GovernorDecision, RemoteInputEvent,
    TileDamageDetector, TileSize, INPUT_EVENT_HEADER_LEN, MAX_INPUT_TEXT_BYTES,
};
#[cfg(not(test))]
use crate::render_offload::{
    ChunkAssignment, ChunkDigest, JobProgress, OffloadError, OffloadScheduler, ReassignedChunk,
    RenderJobSpec, RENDER_JOB_SPEC_LEN,
};
#[cfg(not(test))]
use crate::x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, FrameFlags, X9Error,
    FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
};

#[cfg(test)]
#[allow(dead_code)]
#[path = "x9_proto.rs"]
pub mod x9_proto;
#[cfg(test)]
#[allow(dead_code)]
#[path = "remote_display.rs"]
pub mod remote_display;
#[cfg(test)]
#[allow(dead_code)]
#[path = "remote_audio.rs"]
pub mod remote_audio;
#[cfg(test)]
#[allow(dead_code)]
#[path = "render_offload.rs"]
pub mod render_offload;

#[cfg(test)]
use remote_audio::{
    encode_adpcm_frame, AdpcmStereoState, AudioError, JitterBuffer, JitterBufferConfig,
    PopAudioFrame, PushOutcome, RtpLitePacket, MAX_RTP_LITE_PAYLOAD, RTP_LITE_HEADER_LEN,
};
#[cfg(test)]
use remote_display::{
    decode_damage_frame, decode_input_event, encode_input_event, framebuffer_byte_len,
    BandwidthGovernor, DecodedDamageFrame, DisplayError, GovernorDecision, RemoteInputEvent,
    TileDamageDetector, TileSize, INPUT_EVENT_HEADER_LEN, MAX_INPUT_TEXT_BYTES,
};
#[cfg(test)]
use render_offload::{
    ChunkAssignment, ChunkDigest, JobProgress, OffloadError, OffloadScheduler, ReassignedChunk,
    RenderJobSpec, RENDER_JOB_SPEC_LEN,
};
#[cfg(test)]
use x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, FrameFlags, X9Error,
    FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
};

// ============================================================================
// Constants & Stream Allocation
// ============================================================================

/// Canonical `SXP9` stream ID for fabric session control frames (`SXFC`).
pub const STREAM_CONTROL: u32 = 0;
/// Canonical `SXP9` stream ID for `SXIN` remote input frames (Priority Tier 0).
pub const STREAM_INPUT: u32 = 1;
/// Canonical `SXP9` stream ID for `XA` RTP-lite ADPCM audio frames (Priority Tier 1).
pub const STREAM_AUDIO: u32 = 2;
/// Canonical `SXP9` stream ID for `SXRD` tile display frames (Priority Tier 2).
pub const STREAM_DISPLAY: u32 = 3;
/// Canonical `SXP9` stream ID for `SXRO`/`SXOA`/`SXOC`/`SXOH` render-offload frames (Priority Tier 3).
pub const STREAM_RENDER_OFFLOAD: u32 = 4;

/// Control frame wire magic (`"SXFC"`).
pub const FABRIC_CTRL_MAGIC: [u8; 4] = *b"SXFC";
/// Control frame wire version.
pub const FABRIC_CTRL_VERSION: u16 = 1;
/// Common header size for `SXFC` control frames.
pub const FABRIC_CTRL_HEADER_LEN: usize = 8;

/// Offload wire message magics (alongside `OFFLOAD_MAGIC` `"SXRO"` from `render_offload`).
pub const OFFLOAD_ASSIGN_MAGIC: [u8; 4] = *b"SXOA";
pub const OFFLOAD_COMPLETE_MAGIC: [u8; 4] = *b"SXOC";
pub const OFFLOAD_HEARTBEAT_MAGIC: [u8; 4] = *b"SXOH";

/// Wire sizes for fixed control and offload frames.
pub const CTRL_HELLO_LEN: usize = 28;
pub const CTRL_HEARTBEAT_LEN: usize = 24;
pub const CTRL_CONGESTION_LEN: usize = 24;
pub const CTRL_RESUME_LEN: usize = 28;
pub const OFFLOAD_ASSIGN_LEN: usize = 24;
pub const OFFLOAD_COMPLETE_HEADER_LEN: usize = 64;
pub const OFFLOAD_HEARTBEAT_LEN: usize = 20;

/// Maximum unacknowledged frames retained for seamless reconnect replay.
pub const DEFAULT_MAX_REPLAY_FRAMES: usize = 256;
/// Maximum queued frames per priority tier before backpressure rejection.
pub const DEFAULT_MAX_QUEUE_PER_CHANNEL: usize = 256;

// ============================================================================
// Priority Tiers, Capabilities & Errors
// ============================================================================

/// Multiplexed data channels ordered strictly by priority:
/// `Input (0) > Audio (1) > Display (2) > RenderOffload (3)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum FabricChannel {
    Input = 0,
    Audio = 1,
    Display = 2,
    RenderOffload = 3,
}

impl FabricChannel {
    /// Strict priority order from highest (`Input`) to lowest (`RenderOffload`).
    pub const PRIORITY_ORDER: [Self; 4] = [
        Self::Input,
        Self::Audio,
        Self::Display,
        Self::RenderOffload,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn priority_rank(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn stream_id(self) -> u32 {
        match self {
            Self::Input => STREAM_INPUT,
            Self::Audio => STREAM_AUDIO,
            Self::Display => STREAM_DISPLAY,
            Self::RenderOffload => STREAM_RENDER_OFFLOAD,
        }
    }

    #[inline]
    pub const fn from_stream_id(stream_id: u32) -> Option<Self> {
        match stream_id {
            STREAM_INPUT => Some(Self::Input),
            STREAM_AUDIO => Some(Self::Audio),
            STREAM_DISPLAY => Some(Self::Display),
            STREAM_RENDER_OFFLOAD => Some(Self::RenderOffload),
            _ => None,
        }
    }

    #[inline]
    pub const fn is_realtime(self) -> bool {
        matches!(self, Self::Input | Self::Audio)
    }

    #[inline]
    pub const fn capability_bit(self) -> FabricCapabilities {
        match self {
            Self::Input => FabricCapabilities::INPUT,
            Self::Audio => FabricCapabilities::AUDIO,
            Self::Display => FabricCapabilities::DISPLAY,
            Self::RenderOffload => FabricCapabilities::RENDER_OFFLOAD,
        }
    }
}

/// Bitmask of negotiated X9 distributed OS fabric capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FabricCapabilities(pub u32);

impl FabricCapabilities {
    pub const EMPTY: Self = Self(0);
    pub const INPUT: Self = Self(1 << 0);
    pub const AUDIO: Self = Self(1 << 1);
    pub const DISPLAY: Self = Self(1 << 2);
    pub const RENDER_OFFLOAD: Self = Self(1 << 3);
    pub const CONGESTION_CTRL: Self = Self(1 << 4);
    pub const SEAMLESS_RESUME: Self = Self(1 << 5);
    pub const ALL: Self = Self(
        Self::INPUT.0
            | Self::AUDIO.0
            | Self::DISPLAY.0
            | Self::RENDER_OFFLOAD.0
            | Self::CONGESTION_CTRL.0
            | Self::SEAMLESS_RESUME.0,
    );

    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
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
    pub const fn supports_channel(self, ch: FabricChannel) -> bool {
        self.contains(ch.capability_bit())
    }
}

/// Lifecycle state of an [`X9FabricSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    Disconnected,
    Handshaking,
    Established,
    Reconnecting,
}

/// Errors returned by [`X9FabricSession`] and its wire codecs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FabricError {
    NotEstablished,
    CapabilityNegotiatedOff(FabricChannel),
    QueueFull(FabricChannel),
    SessionIdMismatch { expected: u64, got: u64 },
    UnknownStream(u32),
    Truncated,
    BufferTooSmall,
    InvalidMagic,
    UnsupportedVersion(u16),
    InvalidControlKind(u8),
    InvalidOffloadMessage,
    PayloadTooLarge(usize),
    X9(X9Error),
    Display(DisplayError),
    Audio(AudioError),
    Offload(OffloadError),
}

impl From<X9Error> for FabricError {
    fn from(e: X9Error) -> Self {
        Self::X9(e)
    }
}

impl From<DisplayError> for FabricError {
    fn from(e: DisplayError) -> Self {
        Self::Display(e)
    }
}

impl From<AudioError> for FabricError {
    fn from(e: AudioError) -> Self {
        Self::Audio(e)
    }
}

impl From<OffloadError> for FabricError {
    fn from(e: OffloadError) -> Self {
        Self::Offload(e)
    }
}

// ============================================================================
// Control Messages (`SXFC`) & Offload Wire Messages
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum ControlKind {
    Hello = 1,
    HelloAck = 2,
    HeartbeatPing = 3,
    HeartbeatPong = 4,
    CongestionReport = 5,
    ResumeRequest = 6,
    ResumeAck = 7,
}

impl ControlKind {
    const fn from_u8(raw: u8) -> Result<Self, FabricError> {
        match raw {
            1 => Ok(Self::Hello),
            2 => Ok(Self::HelloAck),
            3 => Ok(Self::HeartbeatPing),
            4 => Ok(Self::HeartbeatPong),
            5 => Ok(Self::CongestionReport),
            6 => Ok(Self::ResumeRequest),
            7 => Ok(Self::ResumeAck),
            other => Err(FabricError::InvalidControlKind(other)),
        }
    }
}

/// Session control messages carried on `STREAM_CONTROL` (`"SXFC"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FabricControlMsg {
    Hello {
        session_id: u64,
        capabilities: FabricCapabilities,
        display_width: u16,
        display_height: u16,
        audio_sample_rate_hz: u32,
    },
    HelloAck {
        session_id: u64,
        negotiated_caps: FabricCapabilities,
        display_width: u16,
        display_height: u16,
        audio_sample_rate_hz: u32,
    },
    HeartbeatPing {
        timestamp_ms: u64,
        last_rx_seq: u32,
    },
    HeartbeatPong {
        echo_timestamp_ms: u64,
        last_rx_seq: u32,
    },
    CongestionReport {
        rtt_us: u32,
        loss_permille: u16,
        recommended_quality: u8,
        offload_paused: bool,
        last_acked_display_bytes: u32,
    },
    ResumeRequest {
        session_id: u64,
        last_received_seq: u32,
        next_send_seq: u32,
        reconnect_epoch: u32,
    },
    ResumeAck {
        session_id: u64,
        peer_last_received_seq: u32,
        resume_from_seq: u32,
        reconnect_epoch: u32,
    },
}

impl FabricControlMsg {
    pub fn encode(&self) -> Vec<u8> {
        match *self {
            Self::Hello {
                session_id,
                capabilities,
                display_width,
                display_height,
                audio_sample_rate_hz,
            } => {
                let mut out = vec![0u8; CTRL_HELLO_LEN];
                write_ctrl_hdr(&mut out, ControlKind::Hello);
                out[8..16].copy_from_slice(&session_id.to_le_bytes());
                out[16..20].copy_from_slice(&capabilities.bits().to_le_bytes());
                out[20..22].copy_from_slice(&display_width.to_le_bytes());
                out[22..24].copy_from_slice(&display_height.to_le_bytes());
                out[24..28].copy_from_slice(&audio_sample_rate_hz.to_le_bytes());
                out
            }
            Self::HelloAck {
                session_id,
                negotiated_caps,
                display_width,
                display_height,
                audio_sample_rate_hz,
            } => {
                let mut out = vec![0u8; CTRL_HELLO_LEN];
                write_ctrl_hdr(&mut out, ControlKind::HelloAck);
                out[8..16].copy_from_slice(&session_id.to_le_bytes());
                out[16..20].copy_from_slice(&negotiated_caps.bits().to_le_bytes());
                out[20..22].copy_from_slice(&display_width.to_le_bytes());
                out[22..24].copy_from_slice(&display_height.to_le_bytes());
                out[24..28].copy_from_slice(&audio_sample_rate_hz.to_le_bytes());
                out
            }
            Self::HeartbeatPing {
                timestamp_ms,
                last_rx_seq,
            } => {
                let mut out = vec![0u8; CTRL_HEARTBEAT_LEN];
                write_ctrl_hdr(&mut out, ControlKind::HeartbeatPing);
                out[8..16].copy_from_slice(&timestamp_ms.to_le_bytes());
                out[16..20].copy_from_slice(&last_rx_seq.to_le_bytes());
                out
            }
            Self::HeartbeatPong {
                echo_timestamp_ms,
                last_rx_seq,
            } => {
                let mut out = vec![0u8; CTRL_HEARTBEAT_LEN];
                write_ctrl_hdr(&mut out, ControlKind::HeartbeatPong);
                out[8..16].copy_from_slice(&echo_timestamp_ms.to_le_bytes());
                out[16..20].copy_from_slice(&last_rx_seq.to_le_bytes());
                out
            }
            Self::CongestionReport {
                rtt_us,
                loss_permille,
                recommended_quality,
                offload_paused,
                last_acked_display_bytes,
            } => {
                let mut out = vec![0u8; CTRL_CONGESTION_LEN];
                write_ctrl_hdr(&mut out, ControlKind::CongestionReport);
                out[8..12].copy_from_slice(&rtt_us.to_le_bytes());
                out[12..14].copy_from_slice(&loss_permille.to_le_bytes());
                out[14] = recommended_quality;
                out[15] = if offload_paused { 1 } else { 0 };
                out[16..20].copy_from_slice(&last_acked_display_bytes.to_le_bytes());
                out
            }
            Self::ResumeRequest {
                session_id,
                last_received_seq,
                next_send_seq,
                reconnect_epoch,
            } => {
                let mut out = vec![0u8; CTRL_RESUME_LEN];
                write_ctrl_hdr(&mut out, ControlKind::ResumeRequest);
                out[8..16].copy_from_slice(&session_id.to_le_bytes());
                out[16..20].copy_from_slice(&last_received_seq.to_le_bytes());
                out[20..24].copy_from_slice(&next_send_seq.to_le_bytes());
                out[24..28].copy_from_slice(&reconnect_epoch.to_le_bytes());
                out
            }
            Self::ResumeAck {
                session_id,
                peer_last_received_seq,
                resume_from_seq,
                reconnect_epoch,
            } => {
                let mut out = vec![0u8; CTRL_RESUME_LEN];
                write_ctrl_hdr(&mut out, ControlKind::ResumeAck);
                out[8..16].copy_from_slice(&session_id.to_le_bytes());
                out[16..20].copy_from_slice(&peer_last_received_seq.to_le_bytes());
                out[20..24].copy_from_slice(&resume_from_seq.to_le_bytes());
                out[24..28].copy_from_slice(&reconnect_epoch.to_le_bytes());
                out
            }
        }
    }

    pub fn decode(buf: &[u8]) -> Result<Self, FabricError> {
        if buf.len() < FABRIC_CTRL_HEADER_LEN {
            return Err(FabricError::Truncated);
        }
        if buf[0..4] != FABRIC_CTRL_MAGIC {
            return Err(FabricError::InvalidMagic);
        }
        let version = u16::from_le_bytes([buf[4], buf[5]]);
        if version != FABRIC_CTRL_VERSION {
            return Err(FabricError::UnsupportedVersion(version));
        }
        let kind = ControlKind::from_u8(buf[6])?;
        match kind {
            ControlKind::Hello => {
                if buf.len() != CTRL_HELLO_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::Hello {
                    session_id: read_u64_le(&buf[8..16]),
                    capabilities: FabricCapabilities(read_u32_le(&buf[16..20])),
                    display_width: u16::from_le_bytes([buf[20], buf[21]]),
                    display_height: u16::from_le_bytes([buf[22], buf[23]]),
                    audio_sample_rate_hz: read_u32_le(&buf[24..28]),
                })
            }
            ControlKind::HelloAck => {
                if buf.len() != CTRL_HELLO_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::HelloAck {
                    session_id: read_u64_le(&buf[8..16]),
                    negotiated_caps: FabricCapabilities(read_u32_le(&buf[16..20])),
                    display_width: u16::from_le_bytes([buf[20], buf[21]]),
                    display_height: u16::from_le_bytes([buf[22], buf[23]]),
                    audio_sample_rate_hz: read_u32_le(&buf[24..28]),
                })
            }
            ControlKind::HeartbeatPing => {
                if buf.len() != CTRL_HEARTBEAT_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::HeartbeatPing {
                    timestamp_ms: read_u64_le(&buf[8..16]),
                    last_rx_seq: read_u32_le(&buf[16..20]),
                })
            }
            ControlKind::HeartbeatPong => {
                if buf.len() != CTRL_HEARTBEAT_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::HeartbeatPong {
                    echo_timestamp_ms: read_u64_le(&buf[8..16]),
                    last_rx_seq: read_u32_le(&buf[16..20]),
                })
            }
            ControlKind::CongestionReport => {
                if buf.len() != CTRL_CONGESTION_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::CongestionReport {
                    rtt_us: read_u32_le(&buf[8..12]),
                    loss_permille: u16::from_le_bytes([buf[12], buf[13]]),
                    recommended_quality: buf[14],
                    offload_paused: buf[15] != 0,
                    last_acked_display_bytes: read_u32_le(&buf[16..20]),
                })
            }
            ControlKind::ResumeRequest => {
                if buf.len() != CTRL_RESUME_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::ResumeRequest {
                    session_id: read_u64_le(&buf[8..16]),
                    last_received_seq: read_u32_le(&buf[16..20]),
                    next_send_seq: read_u32_le(&buf[20..24]),
                    reconnect_epoch: read_u32_le(&buf[24..28]),
                })
            }
            ControlKind::ResumeAck => {
                if buf.len() != CTRL_RESUME_LEN {
                    return Err(FabricError::Truncated);
                }
                Ok(Self::ResumeAck {
                    session_id: read_u64_le(&buf[8..16]),
                    peer_last_received_seq: read_u32_le(&buf[16..20]),
                    resume_from_seq: read_u32_le(&buf[20..24]),
                    reconnect_epoch: read_u32_le(&buf[24..28]),
                })
            }
        }
    }
}

fn write_ctrl_hdr(out: &mut [u8], kind: ControlKind) {
    out[0..4].copy_from_slice(&FABRIC_CTRL_MAGIC);
    out[4..6].copy_from_slice(&FABRIC_CTRL_VERSION.to_le_bytes());
    out[6] = kind as u8;
    out[7] = 0;
}

/// Messages multiplexed over `STREAM_RENDER_OFFLOAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OffloadWireMsg {
    JobManifest(RenderJobSpec),
    ChunkAssign {
        job_id: u64,
        chunk_index: u32,
        worker_id: u32,
        attempt: u8,
    },
    ChunkComplete {
        job_id: u64,
        chunk_index: u32,
        worker_id: u32,
        digest: ChunkDigest,
        payload: Vec<u8>,
    },
    WorkerHeartbeat {
        worker_id: u32,
        timestamp_ms: u64,
    },
}

impl OffloadWireMsg {
    pub fn encode(&self) -> Result<Vec<u8>, FabricError> {
        match self {
            Self::JobManifest(spec) => {
                let mut out = vec![0u8; RENDER_JOB_SPEC_LEN];
                spec.encode(&mut out)?;
                Ok(out)
            }
            Self::ChunkAssign {
                job_id,
                chunk_index,
                worker_id,
                attempt,
            } => {
                let mut out = vec![0u8; OFFLOAD_ASSIGN_LEN];
                out[0..4].copy_from_slice(&OFFLOAD_ASSIGN_MAGIC);
                out[4..12].copy_from_slice(&job_id.to_le_bytes());
                out[12..16].copy_from_slice(&chunk_index.to_le_bytes());
                out[16..20].copy_from_slice(&worker_id.to_le_bytes());
                out[20] = *attempt;
                Ok(out)
            }
            Self::ChunkComplete {
                job_id,
                chunk_index,
                worker_id,
                digest,
                payload,
            } => {
                let total = OFFLOAD_COMPLETE_HEADER_LEN
                    .checked_add(payload.len())
                    .ok_or(FabricError::PayloadTooLarge(payload.len()))?;
                if total > MAX_FRAME_PAYLOAD {
                    return Err(FabricError::PayloadTooLarge(total));
                }
                let mut out = vec![0u8; total];
                out[0..4].copy_from_slice(&OFFLOAD_COMPLETE_MAGIC);
                out[4..12].copy_from_slice(&job_id.to_le_bytes());
                out[12..16].copy_from_slice(&chunk_index.to_le_bytes());
                out[16..20].copy_from_slice(&worker_id.to_le_bytes());
                out[20..28].copy_from_slice(&digest.fnv1a64.to_le_bytes());
                out[28..60].copy_from_slice(&digest.sha256);
                out[60..64].copy_from_slice(&(payload.len() as u32).to_le_bytes());
                out[64..total].copy_from_slice(payload);
                Ok(out)
            }
            Self::WorkerHeartbeat {
                worker_id,
                timestamp_ms,
            } => {
                let mut out = vec![0u8; OFFLOAD_HEARTBEAT_LEN];
                out[0..4].copy_from_slice(&OFFLOAD_HEARTBEAT_MAGIC);
                out[4..8].copy_from_slice(&worker_id.to_le_bytes());
                out[8..16].copy_from_slice(&timestamp_ms.to_le_bytes());
                Ok(out)
            }
        }
    }

    pub fn decode(buf: &[u8]) -> Result<Self, FabricError> {
        if buf.len() < 4 {
            return Err(FabricError::Truncated);
        }
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        if magic == *b"SXRO" {
            let spec = RenderJobSpec::decode(buf)?;
            return Ok(Self::JobManifest(spec));
        }
        if magic == OFFLOAD_ASSIGN_MAGIC {
            if buf.len() != OFFLOAD_ASSIGN_LEN {
                return Err(FabricError::Truncated);
            }
            return Ok(Self::ChunkAssign {
                job_id: read_u64_le(&buf[4..12]),
                chunk_index: read_u32_le(&buf[12..16]),
                worker_id: read_u32_le(&buf[16..20]),
                attempt: buf[20],
            });
        }
        if magic == OFFLOAD_COMPLETE_MAGIC {
            if buf.len() < OFFLOAD_COMPLETE_HEADER_LEN {
                return Err(FabricError::Truncated);
            }
            let job_id = read_u64_le(&buf[4..12]);
            let chunk_index = read_u32_le(&buf[12..16]);
            let worker_id = read_u32_le(&buf[16..20]);
            let fnv = read_u64_le(&buf[20..28]);
            let mut sha = [0u8; 32];
            sha.copy_from_slice(&buf[28..60]);
            let payload_len = read_u32_le(&buf[60..64]) as usize;
            let total = OFFLOAD_COMPLETE_HEADER_LEN
                .checked_add(payload_len)
                .ok_or(FabricError::PayloadTooLarge(payload_len))?;
            if buf.len() != total {
                return Err(FabricError::Truncated);
            }
            return Ok(Self::ChunkComplete {
                job_id,
                chunk_index,
                worker_id,
                digest: ChunkDigest {
                    fnv1a64: fnv,
                    sha256: sha,
                },
                payload: buf[64..total].to_vec(),
            });
        }
        if magic == OFFLOAD_HEARTBEAT_MAGIC {
            if buf.len() != OFFLOAD_HEARTBEAT_LEN {
                return Err(FabricError::Truncated);
            }
            return Ok(Self::WorkerHeartbeat {
                worker_id: read_u32_le(&buf[4..8]),
                timestamp_ms: read_u64_le(&buf[8..16]),
            });
        }
        Err(FabricError::InvalidOffloadMessage)
    }
}

#[inline]
fn read_u32_le(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

#[inline]
fn read_u64_le(b: &[u8]) -> u64 {
    u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

// ============================================================================
// Configuration, Events, Tick Actions & Stats
// ============================================================================

/// Configuration for [`X9FabricSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FabricSessionConfig {
    pub session_id: u64,
    pub local_caps: FabricCapabilities,
    pub display_width: u16,
    pub display_height: u16,
    pub initial_tile_size: TileSize,
    pub target_display_bps: u32,
    pub max_display_fps: u8,
    pub audio_sample_rate_hz: u32,
    pub jitter_cfg: JitterBufferConfig,
    /// Interval between keepalive `HeartbeatPing` frames (milliseconds).
    pub heartbeat_interval_ms: u64,
    /// Idle timeout without RX before triggering reconnect (milliseconds).
    pub heartbeat_timeout_ms: u64,
    /// Stale render worker heartbeat timeout (milliseconds).
    pub worker_heartbeat_timeout_ms: u64,
    /// RTT spike threshold (microseconds) to throttle display & pause render offload.
    pub rtt_throttle_us: u32,
    /// Packet loss threshold (permille, e.g. 15 = 1.5%) to throttle display & pause render offload.
    pub loss_throttle_permille: u16,
    /// RTT recovery threshold (microseconds) to begin unpausing render offload.
    pub rtt_recover_us: u32,
    /// Packet loss recovery threshold (permille) to begin unpausing render offload.
    pub loss_recover_permille: u16,
    /// Number of consecutive clean congestion samples required to unpause render offload.
    pub recover_clean_samples: u8,
    /// Maximum unacked frames retained for seamless reconnect replay.
    pub max_replay_frames: usize,
    /// Maximum queued frames per priority channel.
    pub max_queue_per_channel: usize,
}

impl FabricSessionConfig {
    pub fn new(session_id: u64, display_width: u16, display_height: u16) -> Self {
        Self {
            session_id,
            local_caps: FabricCapabilities::ALL,
            display_width,
            display_height,
            initial_tile_size: TileSize::Tile16,
            target_display_bps: 4_000_000,
            max_display_fps: 60,
            audio_sample_rate_hz: 48_000,
            jitter_cfg: JitterBufferConfig::default(),
            heartbeat_interval_ms: 5_000,
            heartbeat_timeout_ms: 20_000,
            worker_heartbeat_timeout_ms: 10_000,
            rtt_throttle_us: 45_000,
            loss_throttle_permille: 15,
            rtt_recover_us: 25_000,
            loss_recover_permille: 5,
            recover_clean_samples: 3,
            max_replay_frames: DEFAULT_MAX_REPLAY_FRAMES,
            max_queue_per_channel: DEFAULT_MAX_QUEUE_PER_CHANNEL,
        }
    }
}

/// Cumulative runtime telemetry for [`X9FabricSession`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FabricSessionStats {
    pub frames_sent: [u64; 4],
    pub frames_received: [u64; 4],
    pub bytes_sent: [u64; 4],
    pub bytes_received: [u64; 4],
    pub control_frames_sent: u64,
    pub control_frames_received: u64,
    pub congestion_throttles: u64,
    pub offload_pauses: u64,
    pub reconnects: u64,
    pub replayed_frames: u64,
    pub duplicate_frames_dropped: u64,
    pub heartbeat_timeouts: u64,
    pub active_offload_workers: u32,
}

impl FabricSessionStats {
    #[inline]
    pub const fn sent_for(&self, ch: FabricChannel) -> u64 {
        self.frames_sent[ch.index()]
    }

    #[inline]
    pub const fn received_for(&self, ch: FabricChannel) -> u64 {
        self.frames_received[ch.index()]
    }

    #[inline]
    pub const fn total_data_frames_sent(&self) -> u64 {
        self.frames_sent[0] + self.frames_sent[1] + self.frames_sent[2] + self.frames_sent[3]
    }

    #[inline]
    pub const fn total_data_frames_received(&self) -> u64 {
        self.frames_received[0]
            + self.frames_received[1]
            + self.frames_received[2]
            + self.frames_received[3]
    }
}

/// Outcome returned by [`X9FabricSession::tick`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TickAction {
    Idle,
    HeartbeatSent,
    ReconnectTriggered,
    WorkersReaped(Vec<ReassignedChunk>),
}

/// Event emitted by [`X9FabricSession::receive_sxp_frame`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FabricEvent {
    HandshakeComplete {
        session_id: u64,
        negotiated_caps: FabricCapabilities,
    },
    HeartbeatPing {
        timestamp_ms: u64,
        peer_last_rx_seq: u32,
    },
    HeartbeatPong {
        rtt_us: u32,
        peer_last_rx_seq: u32,
    },
    CongestionUpdated {
        decision: GovernorDecision,
        offload_paused: bool,
    },
    SessionResumed {
        reconnect_epoch: u32,
        replayed_count: usize,
    },
    InputReceived {
        seq: u32,
        event: RemoteInputEvent,
    },
    AudioReceived {
        seq: u32,
        rtp_seq: u16,
        outcome: PushOutcome,
    },
    DisplayReceived {
        seq: u32,
        frame: DecodedDamageFrame,
    },
    OffloadReceived {
        seq: u32,
        message: OffloadWireMsg,
    },
    DuplicateDropped {
        seq: u32,
        channel: FabricChannel,
    },
}

// ============================================================================
// Internal Queue Records
// ============================================================================

#[derive(Clone, Debug)]
struct QueuedFrame {
    channel: FabricChannel,
    flags: FrameFlags,
    payload: Vec<u8>,
}

#[derive(Clone, Debug)]
struct SentFrame {
    seq: u32,
    channel: FabricChannel,
    flags: FrameFlags,
    payload: Vec<u8>,
}

// ============================================================================
// Unified X9FabricSession
// ============================================================================

/// Unified X9 distributed OS fabric session multiplexing `remote_display`,
/// `remote_audio`, `render_offload`, and `SXIN` input frames over a single
/// `SXP9` transport with strict 4-tier priority, adaptive congestion control,
/// heartbeat keepalive, and sequence-tracked reconnect resume.
pub struct X9FabricSession {
    cfg: FabricSessionConfig,
    state: SessionState,
    negotiated_caps: FabricCapabilities,
    // Sequence tracking & reconnect resume state
    next_tx_seq: u32,
    last_rx_seq: u32,
    peer_acked_seq: u32,
    reconnect_epoch: u32,
    // TX queues: control, replay (reconnect), and strict 4-tier data queues
    ctrl_tx_queue: VecDeque<Vec<u8>>,
    replay_tx_queue: VecDeque<SentFrame>,
    tx_queues: [VecDeque<QueuedFrame>; 4],
    unacked_tx: VecDeque<SentFrame>,
    // Adaptive congestion state
    governor: BandwidthGovernor,
    display_quality: u8,
    display_target_fps: u8,
    display_tile_size: TileSize,
    offload_paused: bool,
    clean_recovery_streak: u8,
    last_rtt_us: u32,
    // Keepalive timers
    last_rx_ms: u64,
    last_ping_sent_ms: u64,
    // Media & offload pipelines
    display_detector: TileDamageDetector,
    display_frame_seq: u32,
    rx_framebuffer: Vec<u8>,
    audio_enc_state: AdpcmStereoState,
    audio_tx_seq: u16,
    jitter_buffer: JitterBuffer,
    offload: OffloadScheduler,
    registered_worker_ids: Vec<u32>,
    // Telemetry
    stats: FabricSessionStats,
}

impl X9FabricSession {
    /// Creates a new disconnected [`X9FabricSession`] ready for handshake.
    pub fn new(cfg: FabricSessionConfig) -> Result<Self, FabricError> {
        let fb_len = framebuffer_byte_len(cfg.display_width, cfg.display_height)?;
        let display_detector = TileDamageDetector::new(
            cfg.display_width,
            cfg.display_height,
            cfg.initial_tile_size,
        )?;
        let governor = BandwidthGovernor::new(cfg.target_display_bps, cfg.max_display_fps);
        let display_quality = governor.current_quality();
        let display_target_fps = governor.current_fps();

        Ok(Self {
            cfg,
            state: SessionState::Disconnected,
            negotiated_caps: FabricCapabilities::EMPTY,
            next_tx_seq: 1,
            last_rx_seq: 0,
            peer_acked_seq: 0,
            reconnect_epoch: 0,
            ctrl_tx_queue: VecDeque::new(),
            replay_tx_queue: VecDeque::new(),
            tx_queues: [
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
            ],
            unacked_tx: VecDeque::new(),
            governor,
            display_quality,
            display_target_fps,
            display_tile_size: cfg.initial_tile_size,
            offload_paused: false,
            clean_recovery_streak: 0,
            last_rtt_us: 0,
            last_rx_ms: 0,
            last_ping_sent_ms: 0,
            display_detector,
            display_frame_seq: 1,
            rx_framebuffer: vec![0u8; fb_len],
            audio_enc_state: AdpcmStereoState::new(),
            audio_tx_seq: 0,
            jitter_buffer: JitterBuffer::new(cfg.jitter_cfg),
            offload: OffloadScheduler::new(),
            registered_worker_ids: Vec::new(),
            stats: FabricSessionStats::default(),
        })
    }

    // ------------------------------------------------------------------------
    // Accessors
    // ------------------------------------------------------------------------

    #[inline]
    pub const fn session_id(&self) -> u64 {
        self.cfg.session_id
    }

    #[inline]
    pub const fn state(&self) -> SessionState {
        self.state
    }

    #[inline]
    pub const fn negotiated_caps(&self) -> FabricCapabilities {
        self.negotiated_caps
    }

    #[inline]
    pub const fn next_tx_seq(&self) -> u32 {
        self.next_tx_seq
    }

    #[inline]
    pub const fn last_rx_seq(&self) -> u32 {
        self.last_rx_seq
    }

    #[inline]
    pub const fn peer_acked_seq(&self) -> u32 {
        self.peer_acked_seq
    }

    #[inline]
    pub const fn reconnect_epoch(&self) -> u32 {
        self.reconnect_epoch
    }

    #[inline]
    pub const fn display_quality(&self) -> u8 {
        self.display_quality
    }

    #[inline]
    pub const fn display_target_fps(&self) -> u8 {
        self.display_target_fps
    }

    #[inline]
    pub const fn display_tile_size(&self) -> TileSize {
        self.display_tile_size
    }

    #[inline]
    pub const fn is_offload_paused(&self) -> bool {
        self.offload_paused
    }

    #[inline]
    pub const fn last_rtt_us(&self) -> u32 {
        self.last_rtt_us
    }

    #[inline]
    pub fn pending_tx_count(&self, ch: FabricChannel) -> usize {
        self.tx_queues[ch.index()].len()
    }

    #[inline]
    pub fn unacked_tx_count(&self) -> usize {
        self.unacked_tx.len()
    }

    #[inline]
    pub fn display_framebuffer(&self) -> &[u8] {
        &self.rx_framebuffer
    }

    #[inline]
    pub fn jitter_buffer(&self) -> &JitterBuffer {
        &self.jitter_buffer
    }

    #[inline]
    pub fn offload_scheduler(&self) -> &OffloadScheduler {
        &self.offload
    }

    #[inline]
    pub fn offload_scheduler_mut(&mut self) -> &mut OffloadScheduler {
        &mut self.offload
    }

    /// Registers a render-offload worker and tracks its ID for live stats reporting.
    pub fn register_offload_worker(
        &mut self,
        worker_id: u32,
        name: &str,
        capacity: u16,
        now_ms: u64,
    ) -> Result<(), FabricError> {
        self.offload
            .register_worker(worker_id, name, capacity, now_ms)?;
        if !self.registered_worker_ids.contains(&worker_id) {
            self.registered_worker_ids.push(worker_id);
        }
        Ok(())
    }

    /// Dispatches the next render chunk to `worker_id` (returns `None` when
    /// render offload is paused due to congestion).
    pub fn dispatch_offload_chunk(
        &mut self,
        worker_id: u32,
        now_ms: u64,
    ) -> Option<ChunkAssignment> {
        if self.offload_paused {
            return None;
        }
        self.offload.dispatch_next(worker_id, now_ms)
    }

    /// Returns progress for a tracked render-offload job.
    pub fn offload_job_progress(&self, job_id: u64) -> Option<JobProgress> {
        self.offload.job_progress(job_id)
    }

    /// Pops the next playout stereo PCM16 frame from the adaptive jitter buffer.
    pub fn pop_audio_playout(&mut self) -> Result<PopAudioFrame, FabricError> {
        Ok(self.jitter_buffer.pop_audio()?)
    }

    /// Returns a snapshot of [`FabricSessionStats`] including the live count
    /// of active (alive) render-offload workers.
    pub fn stats(&self) -> FabricSessionStats {
        let mut s = self.stats;
        let active = self
            .registered_worker_ids
            .iter()
            .filter(|&&id| self.offload.worker_info(id).is_some_and(|w| w.alive))
            .count();
        s.active_offload_workers = active.min(u32::MAX as usize) as u32;
        s
    }

    // ------------------------------------------------------------------------
    // Handshake, Heartbeat & Seamless Reconnect Resume
    // ------------------------------------------------------------------------

    /// Initiates an X9 fabric session handshake by queueing a `Hello` control frame.
    pub fn initiate_handshake(&mut self, now_ms: u64) {
        self.state = SessionState::Handshaking;
        self.last_rx_ms = now_ms;
        self.last_ping_sent_ms = now_ms;
        let msg = FabricControlMsg::Hello {
            session_id: self.cfg.session_id,
            capabilities: self.cfg.local_caps,
            display_width: self.cfg.display_width,
            display_height: self.cfg.display_height,
            audio_sample_rate_hz: self.cfg.audio_sample_rate_hz,
        };
        self.ctrl_tx_queue.push_back(msg.encode());
    }

    /// Initiates a sequence-tracked seamless reconnect resume after transport loss.
    pub fn begin_reconnect(&mut self, now_ms: u64) {
        self.state = SessionState::Reconnecting;
        self.reconnect_epoch = self.reconnect_epoch.saturating_add(1);
        self.stats.reconnects = self.stats.reconnects.saturating_add(1);
        self.last_rx_ms = now_ms;
        self.last_ping_sent_ms = now_ms;

        let msg = FabricControlMsg::ResumeRequest {
            session_id: self.cfg.session_id,
            last_received_seq: self.last_rx_seq,
            next_send_seq: self.next_tx_seq,
            reconnect_epoch: self.reconnect_epoch,
        };
        self.ctrl_tx_queue.push_back(msg.encode());
    }

    /// Advances keepalive timers, detects heartbeat timeout, and reaps stale
    /// render-offload workers.
    pub fn tick(&mut self, now_ms: u64) -> TickAction {
        if self.state == SessionState::Established {
            if now_ms.saturating_sub(self.last_rx_ms) >= self.cfg.heartbeat_timeout_ms {
                self.stats.heartbeat_timeouts = self.stats.heartbeat_timeouts.saturating_add(1);
                self.begin_reconnect(now_ms);
                return TickAction::ReconnectTriggered;
            }
            if now_ms.saturating_sub(self.last_ping_sent_ms) >= self.cfg.heartbeat_interval_ms {
                self.last_ping_sent_ms = now_ms;
                let ping = FabricControlMsg::HeartbeatPing {
                    timestamp_ms: now_ms,
                    last_rx_seq: self.last_rx_seq,
                };
                self.ctrl_tx_queue.push_back(ping.encode());
                return TickAction::HeartbeatSent;
            }
        }

        let reaped = self
            .offload
            .reap_stale_workers(now_ms, self.cfg.worker_heartbeat_timeout_ms);
        if !reaped.is_empty() {
            return TickAction::WorkersReaped(reaped);
        }

        TickAction::Idle
    }

    // ------------------------------------------------------------------------
    // Adaptive Congestion Feedback
    // ------------------------------------------------------------------------

    /// Applies RTT/loss telemetry to the closed-loop [`BandwidthGovernor`] and
    /// offload pause policy.
    ///
    /// When RTT or loss spikes:
    /// - Display tile quality / FPS are throttled down and tile size adapts (`16 -> 32`).
    /// - Background `RenderOffload` TX is paused so `Input` and `Audio` remain jitter-free.
    /// When link telemetry stays clean for `recover_clean_samples`, offload resumes.
    pub fn on_congestion_feedback(
        &mut self,
        rtt_us: u32,
        loss_permille: u16,
        display_frame_bytes: usize,
    ) -> GovernorDecision {
        self.last_rtt_us = rtt_us;
        let decision = self
            .governor
            .on_frame_ack(display_frame_bytes, rtt_us, loss_permille);
        self.display_quality = decision.quality;
        self.display_target_fps = decision.target_fps;
        self.display_tile_size = decision.tile_size;
        self.display_detector.set_tile_size(decision.tile_size);
        if decision.request_keyframe {
            self.display_detector.reset();
        }

        let spiked = rtt_us >= self.cfg.rtt_throttle_us
            || loss_permille >= self.cfg.loss_throttle_permille
            || self.governor.ewma_rtt_us() >= self.cfg.rtt_throttle_us;

        if spiked {
            self.clean_recovery_streak = 0;
            self.stats.congestion_throttles = self.stats.congestion_throttles.saturating_add(1);
            if !self.offload_paused {
                self.offload_paused = true;
                self.stats.offload_pauses = self.stats.offload_pauses.saturating_add(1);
            }
        } else if rtt_us <= self.cfg.rtt_recover_us
            && loss_permille <= self.cfg.loss_recover_permille
        {
            self.clean_recovery_streak = self.clean_recovery_streak.saturating_add(1);
            if self.offload_paused && self.clean_recovery_streak >= self.cfg.recover_clean_samples {
                self.offload_paused = false;
            }
        } else {
            self.clean_recovery_streak = 0;
        }

        decision
    }

    /// Enqueues a `CongestionReport` control frame to inform the remote sender
    /// of observed RTT, loss, and offload pause pressure.
    pub fn send_congestion_report(
        &mut self,
        rtt_us: u32,
        loss_permille: u16,
        last_acked_display_bytes: u32,
    ) -> Result<(), FabricError> {
        if self.state != SessionState::Established {
            return Err(FabricError::NotEstablished);
        }
        let msg = FabricControlMsg::CongestionReport {
            rtt_us,
            loss_permille,
            recommended_quality: self.display_quality,
            offload_paused: self.offload_paused,
            last_acked_display_bytes,
        };
        self.ctrl_tx_queue.push_back(msg.encode());
        Ok(())
    }

    // ------------------------------------------------------------------------
    // Channel TX Enqueue Helpers
    // ------------------------------------------------------------------------

    fn enqueue_channel(
        &mut self,
        channel: FabricChannel,
        flags: FrameFlags,
        payload: Vec<u8>,
    ) -> Result<(), FabricError> {
        if self.state != SessionState::Established {
            return Err(FabricError::NotEstablished);
        }
        if !self.negotiated_caps.supports_channel(channel) {
            return Err(FabricError::CapabilityNegotiatedOff(channel));
        }
        if payload.len() > MAX_FRAME_PAYLOAD {
            return Err(FabricError::PayloadTooLarge(payload.len()));
        }
        let q = &mut self.tx_queues[channel.index()];
        if q.len() >= self.cfg.max_queue_per_channel {
            return Err(FabricError::QueueFull(channel));
        }
        q.push_back(QueuedFrame {
            channel,
            flags,
            payload,
        });
        Ok(())
    }

    /// Encodes and enqueues an `SXIN` input event on Tier 0 (`FabricChannel::Input`).
    pub fn send_input(&mut self, event: &RemoteInputEvent) -> Result<(), FabricError> {
        let mut buf = [0u8; INPUT_EVENT_HEADER_LEN + MAX_INPUT_TEXT_BYTES];
        let n = encode_input_event(event, &mut buf)?;
        self.enqueue_channel(FabricChannel::Input, FrameFlags::EMPTY, buf[..n].to_vec())
    }

    /// Encodes interleaved stereo PCM16 into 4:1 IMA-ADPCM + RTP-lite (`XA`) and
    /// enqueues on Tier 1 (`FabricChannel::Audio`).
    pub fn send_audio_pcm(
        &mut self,
        pcm_interleaved: &[i16],
        timestamp_samples: u32,
    ) -> Result<u16, FabricError> {
        let adpcm = encode_adpcm_frame(pcm_interleaved, &mut self.audio_enc_state)?;
        let rtp_seq = self.audio_tx_seq;
        self.audio_tx_seq = self.audio_tx_seq.wrapping_add(1);
        let pkt = RtpLitePacket::new_adpcm(
            rtp_seq,
            self.cfg.audio_sample_rate_hz,
            timestamp_samples,
            adpcm,
        )?;
        self.send_audio_packet(&pkt)?;
        Ok(rtp_seq)
    }

    /// Enqueues a pre-built [`RtpLitePacket`] on Tier 1 (`FabricChannel::Audio`).
    pub fn send_audio_packet(&mut self, pkt: &RtpLitePacket) -> Result<(), FabricError> {
        let mut wire = vec![0u8; RTP_LITE_HEADER_LEN + MAX_RTP_LITE_PAYLOAD];
        let n = pkt.encode(&mut wire)?;
        wire.truncate(n);
        self.enqueue_channel(
            FabricChannel::Audio,
            FrameFlags::STREAM_PUSH.union(FrameFlags::COMPRESSED),
            wire,
        )
    }

    /// Encodes `curr_rgba` against the reference framebuffer using the current
    /// governor quality/tile-size and enqueues on Tier 2 (`FabricChannel::Display`).
    pub fn send_display_framebuffer(&mut self, curr_rgba: &[u8]) -> Result<u32, FabricError> {
        let fseq = self.display_frame_seq;
        let encoded =
            self.display_detector
                .encode_next_frame(curr_rgba, fseq, self.display_quality)?;
        self.display_frame_seq = self.display_frame_seq.wrapping_add(1);
        self.send_display_raw(encoded)?;
        Ok(fseq)
    }

    /// Enqueues a pre-encoded `SXRD` damage frame on Tier 2 (`FabricChannel::Display`).
    pub fn send_display_raw(&mut self, damage_payload: Vec<u8>) -> Result<(), FabricError> {
        self.enqueue_channel(
            FabricChannel::Display,
            FrameFlags::STREAM_PUSH.union(FrameFlags::COMPRESSED),
            damage_payload,
        )
    }

    /// Enqueues an [`OffloadWireMsg`] on Tier 3 (`FabricChannel::RenderOffload`).
    pub fn send_offload_msg(&mut self, msg: &OffloadWireMsg) -> Result<(), FabricError> {
        let wire = msg.encode()?;
        self.enqueue_channel(FabricChannel::RenderOffload, FrameFlags::EMPTY, wire)
    }

    // ------------------------------------------------------------------------
    // Strict 4-Tier Priority TX Dequeue (`SXP9` Wire Framing)
    // ------------------------------------------------------------------------

    /// Dequeues the highest-priority outbound frame and encodes it into a
    /// checksummed `SXP9` wire frame.
    ///
    /// Dequeue order:
    /// 1. `STREAM_CONTROL` (`SXFC` handshake, keepalive, congestion, resume)
    /// 2. Reconnect replay frames (unacked frames preserved in original `seq` order)
    /// 3. Tier 0: `Input` (`SXIN`)
    /// 4. Tier 1: `Audio` (`XA` ADPCM)
    /// 5. Tier 2: `Display` (`SXRD` tile damage)
    /// 6. Tier 3: `RenderOffload` (`SXRO`/`SXOA`/`SXOC`/`SXOH`) — paused while congested
    pub fn poll_tx_frame(&mut self) -> Option<Vec<u8>> {
        // 1. Control frames always go out first (even during Handshaking / Reconnecting).
        if let Some(ctrl_payload) = self.ctrl_tx_queue.pop_front() {
            let wire = encode_sxp_vec(FrameFlags::EMPTY, 0, STREAM_CONTROL, &ctrl_payload)?;
            self.stats.control_frames_sent = self.stats.control_frames_sent.saturating_add(1);
            return Some(wire);
        }

        if self.state != SessionState::Established {
            return None;
        }

        // 2. Reconnect replay frames (skip paused offload frames until congestion clears).
        if let Some(pos) = self
            .replay_tx_queue
            .iter()
            .position(|f| !(self.offload_paused && f.channel == FabricChannel::RenderOffload))
        {
            let frame = self.replay_tx_queue.remove(pos)?;
            let wire = encode_sxp_vec(
                frame.flags,
                frame.seq,
                frame.channel.stream_id(),
                &frame.payload,
            )?;
            self.stats.replayed_frames = self.stats.replayed_frames.saturating_add(1);
            return Some(wire);
        }

        // 3. Strict 4-tier priority scan: Input > Audio > Display > RenderOffload.
        for ch in FabricChannel::PRIORITY_ORDER {
            if ch == FabricChannel::RenderOffload && self.offload_paused {
                continue;
            }
            if let Some(queued) = self.tx_queues[ch.index()].pop_front() {
                let seq = self.next_tx_seq;
                self.next_tx_seq = self.next_tx_seq.wrapping_add(1);
                if self.next_tx_seq == 0 {
                    self.next_tx_seq = 1; // Reserve seq 0 for control frames
                }

                let wire = encode_sxp_vec(
                    queued.flags,
                    seq,
                    queued.channel.stream_id(),
                    &queued.payload,
                )?;

                let idx = ch.index();
                self.stats.frames_sent[idx] = self.stats.frames_sent[idx].saturating_add(1);
                self.stats.bytes_sent[idx] = self.stats.bytes_sent[idx].saturating_add(wire.len() as u64);

                self.record_unacked(SentFrame {
                    seq,
                    channel: ch,
                    flags: queued.flags,
                    payload: queued.payload,
                });
                return Some(wire);
            }
        }

        None
    }

    fn record_unacked(&mut self, frame: SentFrame) {
        if self.cfg.max_replay_frames == 0 {
            return;
        }
        while self.unacked_tx.len() >= self.cfg.max_replay_frames {
            self.unacked_tx.pop_front();
        }
        self.unacked_tx.push_back(frame);
    }

    fn ack_peer_rx_seq(&mut self, acked_seq: u32) {
        if acked_seq > self.peer_acked_seq {
            self.peer_acked_seq = acked_seq;
            while self
                .unacked_tx
                .front()
                .is_some_and(|f| f.seq <= acked_seq)
            {
                self.unacked_tx.pop_front();
            }
        }
    }

    fn schedule_replay_after(&mut self, peer_last_rx_seq: u32) -> usize {
        self.ack_peer_rx_seq(peer_last_rx_seq);
        self.replay_tx_queue.clear();
        let mut count = 0usize;
        for f in &self.unacked_tx {
            if f.seq > peer_last_rx_seq {
                self.replay_tx_queue.push_back(f.clone());
                count += 1;
            }
        }
        count
    }

    // ------------------------------------------------------------------------
    // RX Frame Demultiplexing & Dispatch
    // ------------------------------------------------------------------------

    /// Decodes a verified `SXP9` frame, routes it to the appropriate subsystem,
    /// updates sequence tracking & stats, and returns the resulting [`FabricEvent`].
    pub fn receive_sxp_frame(
        &mut self,
        wire: &[u8],
        now_ms: u64,
    ) -> Result<FabricEvent, FabricError> {
        let (hdr, payload, _consumed) = sxp_decode_frame(wire)?;
        self.last_rx_ms = now_ms;

        if hdr.stream_id == STREAM_CONTROL {
            self.stats.control_frames_received =
                self.stats.control_frames_received.saturating_add(1);
            return self.handle_control_payload(payload, now_ms);
        }

        if self.state != SessionState::Established {
            return Err(FabricError::NotEstablished);
        }

        let channel = FabricChannel::from_stream_id(hdr.stream_id)
            .ok_or(FabricError::UnknownStream(hdr.stream_id))?;

        if !self.negotiated_caps.supports_channel(channel) {
            return Err(FabricError::CapabilityNegotiatedOff(channel));
        }

        // Sequence-tracked deduplication (prevents double-applying replayed frames).
        if hdr.seq != 0 && hdr.seq <= self.last_rx_seq {
            self.stats.duplicate_frames_dropped =
                self.stats.duplicate_frames_dropped.saturating_add(1);
            return Ok(FabricEvent::DuplicateDropped {
                seq: hdr.seq,
                channel,
            });
        }
        if hdr.seq > self.last_rx_seq {
            self.last_rx_seq = hdr.seq;
        }

        let idx = channel.index();
        self.stats.frames_received[idx] = self.stats.frames_received[idx].saturating_add(1);
        self.stats.bytes_received[idx] =
            self.stats.bytes_received[idx].saturating_add(wire.len() as u64);

        match channel {
            FabricChannel::Input => {
                let (event, _n) = decode_input_event(payload)?;
                Ok(FabricEvent::InputReceived {
                    seq: hdr.seq,
                    event,
                })
            }
            FabricChannel::Audio => {
                let (pkt, _n) = RtpLitePacket::decode(payload)?;
                let rtp_seq = pkt.header.seq;
                let arrival_us = now_ms.saturating_mul(1_000);
                let outcome = self.jitter_buffer.push_packet(pkt, arrival_us);
                Ok(FabricEvent::AudioReceived {
                    seq: hdr.seq,
                    rtp_seq,
                    outcome,
                })
            }
            FabricChannel::Display => {
                let frame = decode_damage_frame(
                    payload,
                    &mut self.rx_framebuffer,
                    self.cfg.display_width,
                    self.cfg.display_height,
                )?;
                Ok(FabricEvent::DisplayReceived {
                    seq: hdr.seq,
                    frame,
                })
            }
            FabricChannel::RenderOffload => {
                let message = OffloadWireMsg::decode(payload)?;
                self.apply_offload_message(&message, now_ms)?;
                Ok(FabricEvent::OffloadReceived {
                    seq: hdr.seq,
                    message,
                })
            }
        }
    }

    fn apply_offload_message(
        &mut self,
        msg: &OffloadWireMsg,
        now_ms: u64,
    ) -> Result<(), FabricError> {
        match msg {
            OffloadWireMsg::JobManifest(spec) => {
                self.offload.submit_job(*spec)?;
            }
            OffloadWireMsg::ChunkAssign { .. } => {
                // Worker-side notification; no coordinator state mutation required.
            }
            OffloadWireMsg::ChunkComplete {
                job_id,
                chunk_index,
                worker_id,
                digest,
                payload,
            } => {
                self.offload.complete_chunk(
                    *worker_id,
                    *job_id,
                    *chunk_index,
                    payload,
                    *digest,
                    now_ms,
                )?;
            }
            OffloadWireMsg::WorkerHeartbeat {
                worker_id,
                timestamp_ms,
            } => {
                self.offload.heartbeat(*worker_id, *timestamp_ms)?;
            }
        }
        Ok(())
    }

    fn handle_control_payload(
        &mut self,
        payload: &[u8],
        now_ms: u64,
    ) -> Result<FabricEvent, FabricError> {
        let msg = FabricControlMsg::decode(payload)?;
        match msg {
            FabricControlMsg::Hello {
                session_id,
                capabilities,
                ..
            } => {
                if session_id != self.cfg.session_id {
                    return Err(FabricError::SessionIdMismatch {
                        expected: self.cfg.session_id,
                        got: session_id,
                    });
                }
                let negotiated = self.cfg.local_caps.intersect(capabilities);
                self.negotiated_caps = negotiated;
                self.state = SessionState::Established;
                self.last_rx_ms = now_ms;
                self.last_ping_sent_ms = now_ms;
                let ack = FabricControlMsg::HelloAck {
                    session_id,
                    negotiated_caps: negotiated,
                    display_width: self.cfg.display_width,
                    display_height: self.cfg.display_height,
                    audio_sample_rate_hz: self.cfg.audio_sample_rate_hz,
                };
                self.ctrl_tx_queue.push_back(ack.encode());
                Ok(FabricEvent::HandshakeComplete {
                    session_id,
                    negotiated_caps: negotiated,
                })
            }
            FabricControlMsg::HelloAck {
                session_id,
                negotiated_caps,
                ..
            } => {
                if session_id != self.cfg.session_id {
                    return Err(FabricError::SessionIdMismatch {
                        expected: self.cfg.session_id,
                        got: session_id,
                    });
                }
                self.negotiated_caps = self.cfg.local_caps.intersect(negotiated_caps);
                self.state = SessionState::Established;
                self.last_rx_ms = now_ms;
                self.last_ping_sent_ms = now_ms;
                Ok(FabricEvent::HandshakeComplete {
                    session_id,
                    negotiated_caps: self.negotiated_caps,
                })
            }
            FabricControlMsg::HeartbeatPing {
                timestamp_ms,
                last_rx_seq,
            } => {
                self.ack_peer_rx_seq(last_rx_seq);
                let pong = FabricControlMsg::HeartbeatPong {
                    echo_timestamp_ms: timestamp_ms,
                    last_rx_seq: self.last_rx_seq,
                };
                self.ctrl_tx_queue.push_back(pong.encode());
                Ok(FabricEvent::HeartbeatPing {
                    timestamp_ms,
                    peer_last_rx_seq: last_rx_seq,
                })
            }
            FabricControlMsg::HeartbeatPong {
                echo_timestamp_ms,
                last_rx_seq,
            } => {
                self.ack_peer_rx_seq(last_rx_seq);
                let rtt_ms = now_ms.saturating_sub(echo_timestamp_ms);
                let rtt_us = rtt_ms.saturating_mul(1_000).min(u32::MAX as u64) as u32;
                self.last_rtt_us = rtt_us;
                Ok(FabricEvent::HeartbeatPong {
                    rtt_us,
                    peer_last_rx_seq: last_rx_seq,
                })
            }
            FabricControlMsg::CongestionReport {
                rtt_us,
                loss_permille,
                last_acked_display_bytes,
                ..
            } => {
                let decision = self.on_congestion_feedback(
                    rtt_us,
                    loss_permille,
                    last_acked_display_bytes as usize,
                );
                Ok(FabricEvent::CongestionUpdated {
                    decision,
                    offload_paused: self.offload_paused,
                })
            }
            FabricControlMsg::ResumeRequest {
                session_id,
                last_received_seq,
                reconnect_epoch,
                ..
            } => {
                if session_id != self.cfg.session_id {
                    return Err(FabricError::SessionIdMismatch {
                        expected: self.cfg.session_id,
                        got: session_id,
                    });
                }
                self.reconnect_epoch = self.reconnect_epoch.max(reconnect_epoch);
                self.state = SessionState::Established;
                self.last_rx_ms = now_ms;
                self.last_ping_sent_ms = now_ms;
                let replayed_count = self.schedule_replay_after(last_received_seq);
                let ack = FabricControlMsg::ResumeAck {
                    session_id,
                    peer_last_received_seq: self.last_rx_seq,
                    resume_from_seq: last_received_seq.saturating_add(1),
                    reconnect_epoch,
                };
                self.ctrl_tx_queue.push_back(ack.encode());
                Ok(FabricEvent::SessionResumed {
                    reconnect_epoch,
                    replayed_count,
                })
            }
            FabricControlMsg::ResumeAck {
                session_id,
                peer_last_received_seq,
                reconnect_epoch,
                ..
            } => {
                if session_id != self.cfg.session_id {
                    return Err(FabricError::SessionIdMismatch {
                        expected: self.cfg.session_id,
                        got: session_id,
                    });
                }
                self.reconnect_epoch = self.reconnect_epoch.max(reconnect_epoch);
                self.state = SessionState::Established;
                self.last_rx_ms = now_ms;
                self.last_ping_sent_ms = now_ms;
                let replayed_count = self.schedule_replay_after(peer_last_received_seq);
                Ok(FabricEvent::SessionResumed {
                    reconnect_epoch,
                    replayed_count,
                })
            }
        }
    }
}

fn encode_sxp_vec(
    flags: FrameFlags,
    seq: u32,
    stream_id: u32,
    payload: &[u8],
) -> Option<Vec<u8>> {
    let total = FRAME_HEADER_LEN.checked_add(payload.len())?;
    let mut out = vec![0u8; total];
    let n = sxp_encode_frame(flags, seq, stream_id, payload, &mut out).ok()?;
    out.truncate(n);
    Some(out)
}

const _: () = assert!(FABRIC_CTRL_HEADER_LEN == 8);
const _: () = assert!(CTRL_HELLO_LEN == 28);
const _: () = assert!(CTRL_HEARTBEAT_LEN == 24);
const _: () = assert!(CTRL_CONGESTION_LEN == 24);
const _: () = assert!(CTRL_RESUME_LEN == 28);
const _: () = assert!(OFFLOAD_ASSIGN_LEN == 24);
const _: () = assert!(OFFLOAD_COMPLETE_HEADER_LEN == 64);
const _: () = assert!(OFFLOAD_HEARTBEAT_LEN == 20);

// ============================================================================
// End-to-End Integration Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use super::render_offload::{sha256, DigestAlgorithm, RenderEngine};
    use alloc::string::String;

    fn make_session_pair(
        session_id: u64,
        w: u16,
        h: u16,
    ) -> (X9FabricSession, X9FabricSession) {
        let mut cfg = FabricSessionConfig::new(session_id, w, h);
        cfg.jitter_cfg = JitterBufferConfig {
            min_depth: 2,
            max_depth: 8,
            initial_depth: 2,
            frame_samples_per_ch: 64,
            nominal_interval_us: 10_000,
        };
        let mut client = X9FabricSession::new(cfg).expect("client");
        let mut server = X9FabricSession::new(cfg).expect("server");

        client.initiate_handshake(1_000);
        let hello = client.poll_tx_frame().expect("hello frame");
        let ev_srv = server
            .receive_sxp_frame(&hello, 1_005)
            .expect("server rx hello");
        assert_eq!(
            ev_srv,
            FabricEvent::HandshakeComplete {
                session_id,
                negotiated_caps: FabricCapabilities::ALL,
            }
        );

        let ack = server.poll_tx_frame().expect("hello ack");
        let ev_cli = client
            .receive_sxp_frame(&ack, 1_010)
            .expect("client rx hello ack");
        assert_eq!(
            ev_cli,
            FabricEvent::HandshakeComplete {
                session_id,
                negotiated_caps: FabricCapabilities::ALL,
            }
        );
        assert_eq!(client.state(), SessionState::Established);
        assert_eq!(server.state(), SessionState::Established);
        (client, server)
    }

    fn make_solid_rgba(w: u16, h: u16, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize * h as usize) {
            buf.extend_from_slice(&rgba);
        }
        buf
    }

    fn paint_rect(buf: &mut [u8], w: u16, x: u16, y: u16, rw: u16, rh: u16, rgba: [u8; 4]) {
        for row in y..y + rh {
            for col in x..x + rw {
                let off = ((row as usize) * (w as usize) + (col as usize)) * 4;
                buf[off..off + 4].copy_from_slice(&rgba);
            }
        }
    }

    fn make_stereo_pcm(pairs: usize, amp: i16) -> Vec<i16> {
        let mut pcm = Vec::with_capacity(pairs * 2);
        for i in 0..pairs {
            let phase = (i % 32) as i32;
            let tri = if phase < 16 {
                (phase - 8) * (amp as i32 / 8)
            } else {
                (24 - phase) * (amp as i32 / 8)
            };
            pcm.push(tri as i16);
            pcm.push((-tri / 2) as i16);
        }
        pcm
    }

    fn sample_job(job_id: u64, total_chunks: u32) -> RenderJobSpec {
        RenderJobSpec {
            job_id,
            engine: RenderEngine::Polyamour,
            digest_algo: DigestAlgorithm::Both,
            scene_hash: sha256(b"sexos-x9-fabric-scene"),
            width: 1920,
            height: 1080,
            total_chunks,
            frame_start: 0,
            frame_count: 24,
            chunk_timeout_ms: 5_000,
            max_retries: 3,
        }
    }

    #[test]
    fn handshake_negotiates_capability_intersection_and_rejects_mismatch() {
        let mut cfg_a = FabricSessionConfig::new(0xA11C_E001, 64, 64);
        cfg_a.local_caps = FabricCapabilities::INPUT
            .union(FabricCapabilities::AUDIO)
            .union(FabricCapabilities::DISPLAY);
        let mut cfg_b = FabricSessionConfig::new(0xA11C_E001, 64, 64);
        cfg_b.local_caps = FabricCapabilities::INPUT
            .union(FabricCapabilities::AUDIO)
            .union(FabricCapabilities::RENDER_OFFLOAD);

        let mut a = X9FabricSession::new(cfg_a).unwrap();
        let mut b = X9FabricSession::new(cfg_b).unwrap();

        a.initiate_handshake(100);
        let hello = a.poll_tx_frame().unwrap();

        // Wrong session ID is rejected.
        let mut wrong = X9FabricSession::new(FabricSessionConfig::new(0xBAD0, 64, 64)).unwrap();
        assert_eq!(
            wrong.receive_sxp_frame(&hello, 105),
            Err(FabricError::SessionIdMismatch {
                expected: 0xBAD0,
                got: 0xA11C_E001,
            })
        );

        b.receive_sxp_frame(&hello, 105).unwrap();
        let ack = b.poll_tx_frame().unwrap();
        a.receive_sxp_frame(&ack, 110).unwrap();

        let expected = FabricCapabilities::INPUT.union(FabricCapabilities::AUDIO);
        assert_eq!(a.negotiated_caps(), expected);
        assert_eq!(b.negotiated_caps(), expected);

        // Display & RenderOffload were not mutually negotiated -> rejected cleanly.
        assert_eq!(
            a.send_display_raw(vec![0u8; 20]),
            Err(FabricError::CapabilityNegotiatedOff(FabricChannel::Display))
        );
        assert_eq!(
            a.send_offload_msg(&OffloadWireMsg::JobManifest(sample_job(1, 2))),
            Err(FabricError::CapabilityNegotiatedOff(
                FabricChannel::RenderOffload
            ))
        );
    }

    #[test]
    fn strict_four_tier_priority_dequeue_input_audio_beat_display_offload() {
        let (mut sender, _receiver) = make_session_pair(0x5010, 32, 32);

        // Enqueue in REVERSE priority order: RenderOffload -> Display -> Audio -> Input.
        sender
            .send_offload_msg(&OffloadWireMsg::JobManifest(sample_job(99, 4)))
            .unwrap();
        let fb = make_solid_rgba(32, 32, [0x20, 0x40, 0x60, 0xFF]);
        sender.send_display_framebuffer(&fb).unwrap();
        let pcm = make_stereo_pcm(64, 4_000);
        sender.send_audio_pcm(&pcm, 0).unwrap();
        sender
            .send_input(&RemoteInputEvent::KeyDown {
                timestamp_us: 42_000,
                keycode: 0x1C,
                modifiers: 0,
                repeat: false,
            })
            .unwrap();
        // Add a second audio + second input frame to ensure entire higher tiers drain first.
        sender.send_audio_pcm(&pcm, 64).unwrap();
        sender
            .send_input(&RemoteInputEvent::PointerMove {
                timestamp_us: 43_000,
                x: 120,
                y: 80,
                buttons_mask: 1,
            })
            .unwrap();

        let mut streams = Vec::new();
        while let Some(wire) = sender.poll_tx_frame() {
            let (hdr, _payload, _) = sxp_decode_frame(&wire).expect("valid sxp9");
            streams.push(hdr.stream_id);
        }

        // Strict order: all Input (1), then all Audio (2), then Display (3), then RenderOffload (4).
        assert_eq!(
            streams,
            vec![
                STREAM_INPUT,
                STREAM_INPUT,
                STREAM_AUDIO,
                STREAM_AUDIO,
                STREAM_DISPLAY,
                STREAM_RENDER_OFFLOAD,
            ]
        );
    }

    #[test]
    fn congestion_throttles_display_and_pauses_offload_while_preserving_audio_and_input() {
        let (mut sender, mut receiver) = make_session_pair(0xC046, 32, 32);
        let initial_quality = sender.display_quality();

        // Queue one frame on every tier.
        sender
            .send_offload_msg(&OffloadWireMsg::JobManifest(sample_job(7, 2)))
            .unwrap();
        let fb = make_solid_rgba(32, 32, [0x11, 0x22, 0x33, 0xFF]);
        sender.send_display_framebuffer(&fb).unwrap();
        let pcm = make_stereo_pcm(64, 6_000);
        sender.send_audio_pcm(&pcm, 0).unwrap();
        sender
            .send_input(&RemoteInputEvent::TextUtf8 {
                timestamp_us: 50_000,
                text: String::from("zero-jitter"),
            })
            .unwrap();

        // Simulate severe RTT + loss spike via receiver CongestionReport over SXP9.
        receiver
            .send_congestion_report(95_000, 55, 24_000)
            .unwrap();
        let report_wire = receiver.poll_tx_frame().unwrap();
        let ev = sender.receive_sxp_frame(&report_wire, 2_000).unwrap();
        match ev {
            FabricEvent::CongestionUpdated {
                decision,
                offload_paused,
            } => {
                assert!(decision.quality < initial_quality);
                assert!(decision.request_keyframe);
                assert!(offload_paused);
            }
            other => panic!("unexpected event: {:?}", other),
        }

        assert!(sender.is_offload_paused());
        assert!(sender.stats().congestion_throttles >= 1);
        assert_eq!(sender.stats().offload_pauses, 1);

        // Drain TX while congested: Input, Audio, and throttled Display all transmit,
        // but RenderOffload MUST remain paused in the queue!
        let mut sent_streams = Vec::new();
        while let Some(wire) = sender.poll_tx_frame() {
            let (hdr, _, _) = sxp_decode_frame(&wire).unwrap();
            sent_streams.push(hdr.stream_id);
        }
        assert_eq!(sent_streams, vec![STREAM_INPUT, STREAM_AUDIO, STREAM_DISPLAY]);
        assert_eq!(sender.pending_tx_count(FabricChannel::RenderOffload), 1);

        // New audio + input frames still flow immediately while congested.
        sender.send_audio_pcm(&pcm, 64).unwrap();
        sender
            .send_input(&RemoteInputEvent::PointerScroll {
                timestamp_us: 51_000,
                dx: 0,
                dy: -3,
            })
            .unwrap();
        let w1 = sender.poll_tx_frame().unwrap();
        let w2 = sender.poll_tx_frame().unwrap();
        assert_eq!(sxp_decode_frame(&w1).unwrap().0.stream_id, STREAM_INPUT);
        assert_eq!(sxp_decode_frame(&w2).unwrap().0.stream_id, STREAM_AUDIO);
        assert!(sender.poll_tx_frame().is_none()); // Offload still paused!

        // Feed clean telemetry samples: EWMA hysteresis holds offload paused briefly,
        // then unpauses once EWMA RTT decays below threshold and clean streak completes.
        for _ in 0..2 {
            sender.on_congestion_feedback(10_000, 0, 1_000);
        }
        assert!(sender.is_offload_paused());
        for _ in 0..6 {
            sender.on_congestion_feedback(10_000, 0, 1_000);
        }
        assert!(!sender.is_offload_paused());
        let resumed_offload = sender.poll_tx_frame().expect("offload resumes after recovery");
        assert_eq!(
            sxp_decode_frame(&resumed_offload).unwrap().0.stream_id,
            STREAM_RENDER_OFFLOAD
        );
    }

    #[test]
    fn full_loopback_display_adpcm_audio_input_and_render_offload_over_sxp9() {
        let (w, h) = (64u16, 48u16);
        let (mut host, mut client) = make_session_pair(0xFABE_0001, w, h);

        // Register two offload workers on host coordinator.
        host.register_offload_worker(10, "gpu-node-a", 2, 1_100)
            .unwrap();
        host.register_offload_worker(20, "gpu-node-b", 2, 1_100)
            .unwrap();
        assert_eq!(host.stats().active_offload_workers, 2);

        // 1. Host sends Display keyframe + delta frame + 3 ADPCM audio frames.
        let fb0 = make_solid_rgba(w, h, [0x10, 0x20, 0x30, 0xFF]);
        let mut fb1 = fb0.clone();
        paint_rect(&mut fb1, w, 16, 16, 16, 16, [0xE0, 0x50, 0x20, 0xFF]);
        host.send_display_framebuffer(&fb0).unwrap();
        host.send_display_framebuffer(&fb1).unwrap();

        let pcm = make_stereo_pcm(64, 8_000);
        for i in 0..3u32 {
            host.send_audio_pcm(&pcm, i * 64).unwrap();
        }

        // Pump all host -> client frames over SXP9.
        let mut now = 2_000u64;
        while let Some(wire) = host.poll_tx_frame() {
            now += 10;
            client.receive_sxp_frame(&wire, now).unwrap();
        }

        // Verify reconstructed remote framebuffer matches fb1 pixel-for-pixel (lossless q=95).
        assert_eq!(client.display_framebuffer(), fb1.as_slice());

        // Verify ADPCM audio decodes cleanly out of the adaptive jitter buffer.
        for expected_seq in 0..3u16 {
            let audio = client.pop_audio_playout().expect("pop audio");
            assert_eq!(audio.seq, expected_seq);
            assert!(!audio.concealed);
            assert_eq!(audio.pcm.len(), 64 * 2);
        }

        // 2. Client sends SXIN input + submits a 2-chunk RenderOffload job to host.
        let input_ev = RemoteInputEvent::PointerButton {
            timestamp_us: 99_000,
            x: 32,
            y: 24,
            button: 1,
            pressed: true,
        };
        client.send_input(&input_ev).unwrap();
        let job = sample_job(555, 2);
        client
            .send_offload_msg(&OffloadWireMsg::JobManifest(job))
            .unwrap();

        let mut got_input = false;
        while let Some(wire) = client.poll_tx_frame() {
            now += 5;
            if let FabricEvent::InputReceived { event, .. } =
                host.receive_sxp_frame(&wire, now).unwrap()
            {
                assert_eq!(event, input_ev);
                got_input = true;
            }
        }
        assert!(got_input);

        // Host dispatches both chunks to workers 10 & 20, receives verified ChunkComplete frames.
        let a0 = host.dispatch_offload_chunk(10, now).expect("chunk 0");
        let a1 = host.dispatch_offload_chunk(20, now).expect("chunk 1");
        assert_eq!(a0.chunk_index, 0);
        assert_eq!(a1.chunk_index, 1);

        for (worker_id, chunk_index, data) in [
            (10u32, 0u32, b"rendered-polyamour-chunk-0".as_slice()),
            (20u32, 1u32, b"rendered-polyamour-chunk-1".as_slice()),
        ] {
            let msg = OffloadWireMsg::ChunkComplete {
                job_id: 555,
                chunk_index,
                worker_id,
                digest: ChunkDigest::compute(data),
                payload: data.to_vec(),
            };
            client.send_offload_msg(&msg).unwrap();
            let wire = client.poll_tx_frame().unwrap();
            host.receive_sxp_frame(&wire, now + 50).unwrap();
        }

        let prog = host.offload_job_progress(555).expect("job progress");
        assert!(prog.is_complete);
        assert_eq!(prog.completed_chunks, 2);
        assert_eq!(prog.percent_x100, 10_000);

        // Verify per-channel stats accounting.
        let h_stats = host.stats();
        let c_stats = client.stats();
        assert_eq!(h_stats.sent_for(FabricChannel::Display), 2);
        assert_eq!(h_stats.sent_for(FabricChannel::Audio), 3);
        assert_eq!(c_stats.received_for(FabricChannel::Display), 2);
        assert_eq!(c_stats.received_for(FabricChannel::Audio), 3);
        assert_eq!(c_stats.sent_for(FabricChannel::Input), 1);
        assert_eq!(c_stats.sent_for(FabricChannel::RenderOffload), 3);
        assert_eq!(h_stats.received_for(FabricChannel::Input), 1);
        assert_eq!(h_stats.received_for(FabricChannel::RenderOffload), 3);
    }

    #[test]
    fn heartbeat_keepalive_and_sequence_tracked_seamless_reconnect_resume() {
        let (mut client, mut server) = make_session_pair(0x8E50_0001, 32, 32);

        // Client sends 3 input events: frame 1 arrives, frames 2 & 3 are LOST on a link drop!
        for i in 0..3u32 {
            client
                .send_input(&RemoteInputEvent::KeyDown {
                    timestamp_us: (i as u64 + 1) * 1_000,
                    keycode: 0x20 + i,
                    modifiers: 0,
                    repeat: false,
                })
                .unwrap();
        }

        let f1 = client.poll_tx_frame().unwrap();
        let _f2_lost = client.poll_tx_frame().unwrap();
        let _f3_lost = client.poll_tx_frame().unwrap();

        // Only seq 1 reaches server.
        match server.receive_sxp_frame(&f1, 2_000).unwrap() {
            FabricEvent::InputReceived { seq, .. } => assert_eq!(seq, 1),
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(server.last_rx_seq(), 1);
        assert_eq!(client.unacked_tx_count(), 3);

        // Heartbeat ping/pong at t=7000ms (interval = 5000ms) updates RTT & acks seq 1.
        assert_eq!(client.tick(7_000), TickAction::HeartbeatSent);
        let ping = client.poll_tx_frame().unwrap();
        server.receive_sxp_frame(&ping, 7_008).unwrap();
        let pong = server.poll_tx_frame().unwrap();
        match client.receive_sxp_frame(&pong, 7_016).unwrap() {
            FabricEvent::HeartbeatPong {
                rtt_us,
                peer_last_rx_seq,
            } => {
                assert_eq!(rtt_us, 16_000);
                assert_eq!(peer_last_rx_seq, 1);
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(client.unacked_tx_count(), 2); // seq 1 acked, seq 2 & 3 still unacked!

        // Idle timeout at t=30_000ms (>20_000ms timeout) triggers automatic reconnect resume.
        assert_eq!(client.tick(30_000), TickAction::ReconnectTriggered);
        assert_eq!(client.state(), SessionState::Reconnecting);
        assert_eq!(client.stats().reconnects, 1);
        assert_eq!(client.stats().heartbeat_timeouts, 1);

        // Exchange ResumeRequest -> ResumeAck.
        let resume_req = client.poll_tx_frame().unwrap();
        server.receive_sxp_frame(&resume_req, 30_010).unwrap();
        let resume_ack = server.poll_tx_frame().unwrap();
        match client.receive_sxp_frame(&resume_ack, 30_020).unwrap() {
            FabricEvent::SessionResumed {
                reconnect_epoch,
                replayed_count,
            } => {
                assert_eq!(reconnect_epoch, 1);
                assert_eq!(replayed_count, 2); // seq 2 & seq 3 scheduled for seamless replay!
            }
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(client.state(), SessionState::Established);

        // Replay frames arrive in order (seq 2, seq 3) with zero sequence discontinuity.
        let mut replayed_seqs = Vec::new();
        while let Some(wire) = client.poll_tx_frame() {
            match server.receive_sxp_frame(&wire, 30_030).unwrap() {
                FabricEvent::InputReceived { seq, .. } => replayed_seqs.push(seq),
                other => panic!("unexpected: {:?}", other),
            }
        }
        assert_eq!(replayed_seqs, vec![2, 3]);
        assert_eq!(client.stats().replayed_frames, 2);
        assert_eq!(server.last_rx_seq(), 3);

        // Re-delivering an already-seen frame (seq 1) is cleanly deduplicated.
        assert_eq!(
            server.receive_sxp_frame(&f1, 30_040).unwrap(),
            FabricEvent::DuplicateDropped {
                seq: 1,
                channel: FabricChannel::Input,
            }
        );
        assert_eq!(server.stats().duplicate_frames_dropped, 1);

        // New post-reconnect frame continues seamlessly at seq 4.
        client
            .send_input(&RemoteInputEvent::KeyUp {
                timestamp_us: 40_000,
                keycode: 0x20,
                modifiers: 0,
            })
            .unwrap();
        let f4 = client.poll_tx_frame().unwrap();
        match server.receive_sxp_frame(&f4, 30_050).unwrap() {
            FabricEvent::InputReceived { seq, .. } => assert_eq!(seq, 4),
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(server.last_rx_seq(), 4);
    }

    #[test]
    fn worker_heartbeat_reaping_updates_active_offload_workers_stats() {
        let (mut host, mut worker_peer) = make_session_pair(0x0F10_AD01, 32, 32);
        host.register_offload_worker(1, "node-1", 2, 1_000).unwrap();
        host.register_offload_worker(2, "node-2", 2, 1_000).unwrap();
        assert_eq!(host.stats().active_offload_workers, 2);

        host.offload_scheduler_mut()
            .submit_job(sample_job(77, 2))
            .unwrap();
        let a0 = host.dispatch_offload_chunk(1, 1_000).expect("chunk 0");
        assert_eq!(a0.worker_id, 1);

        // Keep worker 2 alive via SXP9 WorkerHeartbeat; let worker 1 go stale (>10s).
        worker_peer
            .send_offload_msg(&OffloadWireMsg::WorkerHeartbeat {
                worker_id: 2,
                timestamp_ms: 9_000,
            })
            .unwrap();
        let hb_wire = worker_peer.poll_tx_frame().unwrap();
        host.receive_sxp_frame(&hb_wire, 9_000).unwrap();

        // Advance clock to 12_000ms (worker 1 last seen at 1_000 -> stale; host RX at 9_000 -> alive).
        let _ = host.tick(12_000); // may send heartbeat first
        let act = host.tick(12_001);
        match act {
            TickAction::WorkersReaped(reclaimed) => {
                assert_eq!(reclaimed.len(), 1);
                assert_eq!(reclaimed[0].previous_worker_id, 1);
                assert!(!reclaimed[0].permanently_failed);
            }
            other => panic!("expected WorkersReaped, got {:?}", other),
        }
        assert_eq!(host.stats().active_offload_workers, 1);
    }

    #[test]
    fn control_and_offload_wire_codecs_zero_panic_on_malformed_inputs() {
        assert_eq!(FabricControlMsg::decode(&[]), Err(FabricError::Truncated));
        assert_eq!(
            FabricControlMsg::decode(b"BAD!1234"),
            Err(FabricError::InvalidMagic)
        );
        assert_eq!(
            FabricControlMsg::decode(&[b'S', b'X', b'F', b'C', 99, 0, 1, 0]),
            Err(FabricError::UnsupportedVersion(99))
        );
        assert_eq!(
            FabricControlMsg::decode(&[b'S', b'X', b'F', b'C', 1, 0, 250, 0]),
            Err(FabricError::InvalidControlKind(250))
        );

        assert_eq!(OffloadWireMsg::decode(&[]), Err(FabricError::Truncated));
        assert_eq!(
            OffloadWireMsg::decode(b"NOPE"),
            Err(FabricError::InvalidOffloadMessage)
        );
        assert_eq!(
            OffloadWireMsg::decode(b"SXOA1234"),
            Err(FabricError::Truncated)
        );
        assert_eq!(
            OffloadWireMsg::decode(b"SXOC1234"),
            Err(FabricError::Truncated)
        );
        assert_eq!(
            OffloadWireMsg::decode(b"SXOH1234"),
            Err(FabricError::Truncated)
        );
    }
}
