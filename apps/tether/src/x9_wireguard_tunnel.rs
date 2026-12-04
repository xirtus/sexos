// SPDX-License-Identifier: GPL-3.0-only
//! Live Tether `SXP9` over WireGuard Encrypted Peer Tunnel.
//!
//! `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` authenticated peer tunnel
//! multiplexing SexOS continuity and real-time remote streams over a single
//! WireGuard-framed datagram pipe:
//! - **Channels (`TunnelChannel`):**
//!   - `RemoteAudio` (priority tier 0 — jitter-sensitive audio)
//!   - `RemoteWebGpu240Hz` (priority tier 1 — 240 Hz Remote WebGPU frame stream)
//!   - `TabTeleportSxtp` (priority tier 2 — `SXTP` v1 tab-teleport payloads)
//!   - `ContinuitySxcn` (priority tier 3 — `SXCN` v1 universal clipboard & DnD)
//! - **Wire Framing:** Every channel payload is wrapped in an `SXP9` frame
//!   (`FrameFlags::ENCRYPTED`), fragmented to fit strictly within `TUNNEL_MTU = 1280`
//!   bytes, encrypted with pure-Rust RFC 8439 ChaCha20, and authenticated with a
//!   constant-time HMAC-SHA256-128 tag over header AAD + ciphertext.
//! - **Anti-Replay:** Strict 64-bit sliding window (`AntiReplayWindow`) updated only
//!   after AEAD authentication succeeds.
//! - **Liveness & Recovery:** Periodic WireGuard keepalive heartbeats, idle timeout
//!   detection, and capped exponential reconnect backoff with fresh epoch handshake.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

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
use x9_proto::{
    decode_frame as sxp_decode_frame, encode_frame as sxp_encode_frame, FrameFlags, X9Error,
    FRAME_HEADER_LEN, MAX_FRAME_PAYLOAD,
};

// ============================================================================
// Wire Constants & Tunnel Limits
// ============================================================================

/// WireGuard-framed tunnel MTU (IPv6 minimum safe datagram size).
pub const TUNNEL_MTU: usize = 1280;
/// 3-byte protocol signature placed in outer header bytes `[1..4]`.
pub const WG_X9_TAG: [u8; 3] = *b"WG9";
/// Outer WireGuard-framed header size (plaintext AAD):
/// `kind(1) + tag(3) + receiver_index(4) + counter(8) = 16` bytes.
pub const WG_OUTER_HEADER_LEN: usize = 16;
/// Encrypted inner fragment header size:
/// `msg_id(4) + channel(1) + flags(1) + frag_idx(2) + frag_cnt(2) + chunk_len(2) + total_len(4) = 16` bytes.
pub const FRAG_HEADER_LEN: usize = 16;
/// Truncated HMAC-SHA256-128 authentication tag length in bytes.
pub const AEAD_TAG_LEN: usize = 16;
/// Handshake payload size (`epoch(4) + sender_index(4) + nonce(16) = 24` bytes).
pub const HANDSHAKE_BODY_LEN: usize = 24;
/// Maximum payload bytes carried in a single transport fragment (`1280 - 48 = 1232`).
pub const MAX_FRAGMENT_PAYLOAD: usize =
    TUNNEL_MTU - WG_OUTER_HEADER_LEN - FRAG_HEADER_LEN - AEAD_TAG_LEN;

/// Canonical `SXP9` stream ID for `RemoteAudio`.
pub const STREAM_REMOTE_AUDIO: u32 = 2;
/// Canonical `SXP9` stream ID for `RemoteWebGpu240Hz`.
pub const STREAM_REMOTE_WEBGPU_240HZ: u32 = 3;
/// Canonical `SXP9` stream ID for `ContinuitySxcn` (`SXCN` v1).
pub const STREAM_CONTINUITY_SXCN: u32 = 5;
/// Canonical `SXP9` stream ID for `TabTeleportSxtp` (`SXTP` v1).
pub const STREAM_TAB_TELEPORT_SXTP: u32 = 6;

/// Default maximum concurrent in-flight reassembly messages.
pub const DEFAULT_MAX_REASSEMBLY_SLOTS: usize = 32;
/// Default bounded total reassembly memory across all in-flight messages (2 MiB).
pub const DEFAULT_MAX_REASSEMBLY_BYTES: usize = 2 * 1024 * 1024;
/// Default stale reassembly slot timeout (milliseconds).
pub const DEFAULT_REASSEMBLY_TIMEOUT_MS: u64 = 5_000;
/// Default maximum queued fragments per priority tier.
pub const DEFAULT_MAX_QUEUE_PER_CHANNEL: usize = 512;
/// Default keepalive heartbeat interval (milliseconds).
pub const DEFAULT_KEEPALIVE_INTERVAL_MS: u64 = 10_000;
/// Default keepalive idle timeout before transitioning to `Reconnecting` (milliseconds).
pub const DEFAULT_KEEPALIVE_TIMEOUT_MS: u64 = 30_000;
/// Default initial reconnect backoff (milliseconds).
pub const DEFAULT_RECONNECT_BASE_BACKOFF_MS: u64 = 500;
/// Default maximum reconnect backoff cap (milliseconds).
pub const DEFAULT_RECONNECT_MAX_BACKOFF_MS: u64 = 30_000;

/// Fragment flag indicating the last fragment of a message.
const FRAG_FLAG_FINAL: u8 = 1 << 0;

// ============================================================================
// Channels, Packet Kinds, States & Errors
// ============================================================================

/// Multiplexed Tether channels carried over [`X9WireGuardTunnel`].
///
/// Ordered strictly by scheduling priority (lowest discriminant = highest priority):
/// `RemoteAudio (0) > RemoteWebGpu240Hz (1) > TabTeleportSxtp (2) > ContinuitySxcn (3)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum TunnelChannel {
    RemoteAudio = 0,
    RemoteWebGpu240Hz = 1,
    TabTeleportSxtp = 2,
    ContinuitySxcn = 3,
}

impl TunnelChannel {
    /// Strict scheduling order from highest priority to lowest priority.
    pub const PRIORITY_ORDER: [Self; 4] = [
        Self::RemoteAudio,
        Self::RemoteWebGpu240Hz,
        Self::TabTeleportSxtp,
        Self::ContinuitySxcn,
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
            Self::RemoteAudio => STREAM_REMOTE_AUDIO,
            Self::RemoteWebGpu240Hz => STREAM_REMOTE_WEBGPU_240HZ,
            Self::TabTeleportSxtp => STREAM_TAB_TELEPORT_SXTP,
            Self::ContinuitySxcn => STREAM_CONTINUITY_SXCN,
        }
    }

    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::RemoteAudio),
            1 => Some(Self::RemoteWebGpu240Hz),
            2 => Some(Self::TabTeleportSxtp),
            3 => Some(Self::ContinuitySxcn),
            _ => None,
        }
    }

    #[inline]
    pub const fn from_stream_id(stream_id: u32) -> Option<Self> {
        match stream_id {
            STREAM_REMOTE_AUDIO => Some(Self::RemoteAudio),
            STREAM_REMOTE_WEBGPU_240HZ => Some(Self::RemoteWebGpu240Hz),
            STREAM_TAB_TELEPORT_SXTP => Some(Self::TabTeleportSxtp),
            STREAM_CONTINUITY_SXCN => Some(Self::ContinuitySxcn),
            _ => None,
        }
    }

    #[inline]
    pub const fn is_realtime(self) -> bool {
        matches!(self, Self::RemoteAudio | Self::RemoteWebGpu240Hz)
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::RemoteAudio => "Remote Audio",
            Self::RemoteWebGpu240Hz => "240 Hz Remote WebGPU",
            Self::TabTeleportSxtp => "SXTP Tab Teleport",
            Self::ContinuitySxcn => "SXCN Continuity",
        }
    }
}

/// WireGuard-framed packet type byte in outer header byte `0`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WireGuardPacketKind {
    HandshakeInit = 1,
    HandshakeResp = 2,
    TransportData = 4,
    Keepalive = 5,
}

impl WireGuardPacketKind {
    #[inline]
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::HandshakeInit),
            2 => Some(Self::HandshakeResp),
            4 => Some(Self::TransportData),
            5 => Some(Self::Keepalive),
            _ => None,
        }
    }
}

/// Peer role determines directional ChaCha20 + HMAC-SHA256-128 key separation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelRole {
    Initiator,
    Responder,
}

/// Lifecycle state of an [`X9WireGuardTunnel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelState {
    Disconnected,
    Handshaking,
    Connected,
    Reconnecting,
}

/// Errors returned by [`X9WireGuardTunnel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelError {
    NotConnected,
    PacketTooShort,
    PacketExceedsMtu(usize),
    InvalidHeader,
    ReceiverIndexMismatch { expected: u32, got: u32 },
    AuthenticationFailed,
    ReplayRejected(u64),
    PayloadTooLarge(usize),
    QueueFull(TunnelChannel),
    InvalidChannel(u8),
    InvalidFragmentHeader,
    ReassemblyCapacityExceeded,
    StreamChannelMismatch { expected: u32, got: u32 },
    CounterExhausted,
    X9(X9Error),
}

impl From<X9Error> for TunnelError {
    fn from(e: X9Error) -> Self {
        Self::X9(e)
    }
}

/// An authenticated WireGuard-framed datagram (`wire_bytes.len() <= TUNNEL_MTU`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelPacket {
    pub kind: WireGuardPacketKind,
    pub receiver_index: u32,
    pub counter: u64,
    pub channel: Option<TunnelChannel>,
    pub wire_bytes: Vec<u8>,
}

impl TunnelPacket {
    /// Returns the raw encrypted wire datagram bytes.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.wire_bytes
    }

    /// Consumes the packet and returns the raw wire bytes.
    #[inline]
    pub fn into_bytes(self) -> Vec<u8> {
        self.wire_bytes
    }

    /// Parses outer WireGuard header metadata from raw wire bytes without decrypting.
    pub fn from_wire(wire_bytes: Vec<u8>) -> Result<Self, TunnelError> {
        if wire_bytes.len() < WG_OUTER_HEADER_LEN + AEAD_TAG_LEN {
            return Err(TunnelError::PacketTooShort);
        }
        if wire_bytes.len() > TUNNEL_MTU {
            return Err(TunnelError::PacketExceedsMtu(wire_bytes.len()));
        }
        if wire_bytes[1..4] != WG_X9_TAG {
            return Err(TunnelError::InvalidHeader);
        }
        let kind = WireGuardPacketKind::from_u8(wire_bytes[0]).ok_or(TunnelError::InvalidHeader)?;
        let receiver_index = read_u32_le(&wire_bytes[4..8]);
        let counter = read_u64_le(&wire_bytes[8..16]);
        Ok(Self {
            kind,
            receiver_index,
            counter,
            channel: None,
            wire_bytes,
        })
    }
}

/// Events produced when receiving packets or advancing tunnel timers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelEvent {
    HandshakeEstablished {
        epoch: u32,
        peer_index: u32,
    },
    KeepaliveReceived {
        counter: u64,
    },
    FragmentBuffered {
        message_id: u32,
        channel: TunnelChannel,
        received_frags: u16,
        total_frags: u16,
    },
    Message {
        channel: TunnelChannel,
        sxp_seq: u32,
        payload: Vec<u8>,
    },
    KeepaliveTimedOut {
        attempt: u32,
        next_backoff_ms: u64,
    },
    ReconnectAttempt {
        attempt: u32,
        backoff_ms: u64,
    },
}

/// Configuration for [`X9WireGuardTunnel`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TunnelConfig {
    pub role: TunnelRole,
    pub local_index: u32,
    pub peer_index: u32,
    pub shared_secret: [u8; 32],
    pub mtu: usize,
    pub keepalive_interval_ms: u64,
    pub keepalive_timeout_ms: u64,
    pub reconnect_base_backoff_ms: u64,
    pub reconnect_max_backoff_ms: u64,
    pub max_reassembly_slots: usize,
    pub max_reassembly_bytes: usize,
    pub reassembly_timeout_ms: u64,
    pub max_queue_per_channel: usize,
}

impl TunnelConfig {
    /// Creates a tunnel configuration with canonical SexOS Tether defaults.
    pub const fn new(
        role: TunnelRole,
        local_index: u32,
        peer_index: u32,
        shared_secret: [u8; 32],
    ) -> Self {
        Self {
            role,
            local_index,
            peer_index,
            shared_secret,
            mtu: TUNNEL_MTU,
            keepalive_interval_ms: DEFAULT_KEEPALIVE_INTERVAL_MS,
            keepalive_timeout_ms: DEFAULT_KEEPALIVE_TIMEOUT_MS,
            reconnect_base_backoff_ms: DEFAULT_RECONNECT_BASE_BACKOFF_MS,
            reconnect_max_backoff_ms: DEFAULT_RECONNECT_MAX_BACKOFF_MS,
            max_reassembly_slots: DEFAULT_MAX_REASSEMBLY_SLOTS,
            max_reassembly_bytes: DEFAULT_MAX_REASSEMBLY_BYTES,
            reassembly_timeout_ms: DEFAULT_REASSEMBLY_TIMEOUT_MS,
            max_queue_per_channel: DEFAULT_MAX_QUEUE_PER_CHANNEL,
        }
    }

    /// Effective per-fragment payload cap respecting configured MTU (clamped to `TUNNEL_MTU`).
    #[inline]
    pub const fn max_fragment_payload(&self) -> usize {
        let effective_mtu = if self.mtu > TUNNEL_MTU {
            TUNNEL_MTU
        } else {
            self.mtu
        };
        let overhead = WG_OUTER_HEADER_LEN + FRAG_HEADER_LEN + AEAD_TAG_LEN;
        if effective_mtu > overhead {
            effective_mtu - overhead
        } else {
            64
        }
    }
}

/// Cumulative runtime telemetry for [`X9WireGuardTunnel`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TunnelMetrics {
    pub packets_tx: u64,
    pub packets_rx: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub fragments_tx: u64,
    pub fragments_rx: u64,
    pub messages_reassembled: u64,
    pub keepalives_tx: u64,
    pub keepalives_rx: u64,
    pub keepalive_timeouts: u64,
    pub auth_failures: u64,
    pub replay_rejects: u64,
    pub reassembly_drops: u64,
    pub reconnect_attempts: u32,
    pub current_backoff_ms: u64,
    pub channel_messages_tx: [u64; 4],
    pub channel_messages_rx: [u64; 4],
}

// ============================================================================
// Pure-Rust Constant-Time Crypto Primitives (SHA-256, HMAC-SHA256-128, ChaCha20)
// ============================================================================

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

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buf[self.buf_len..64] {
                *b = 0;
            }
            let block = self.buf;
            self.compress(&block);
            self.buf = [0u8; 64];
            self.buf_len = 0;
        }
        for b in &mut self.buf[self.buf_len..56] {
            *b = 0;
        }
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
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

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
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

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// Computes HMAC-SHA256 truncated to 128 bits (`AEAD_TAG_LEN`) over `aad` and `ciphertext`.
fn hmac_sha256_128(key: &[u8; 32], aad: &[u8], ciphertext: &[u8]) -> [u8; AEAD_TAG_LEN] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }

    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(aad);
    inner.update(ciphertext);
    inner.update(&(aad.len() as u64).to_le_bytes());
    inner.update(&(ciphertext.len() as u64).to_le_bytes());
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    let full = outer.finalize();

    let mut tag = [0u8; AEAD_TAG_LEN];
    tag.copy_from_slice(&full[..AEAD_TAG_LEN]);
    tag
}

/// Constant-time 16-byte equality check (no early-exit branches).
#[inline]
fn ct_eq_16(a: &[u8; AEAD_TAG_LEN], b: &[u8; AEAD_TAG_LEN]) -> bool {
    let mut diff = 0u8;
    for i in 0..AEAD_TAG_LEN {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

#[inline]
fn chacha_quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(16);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(12);

    s[a] = s[a].wrapping_add(s[b]);
    s[d] ^= s[a];
    s[d] = s[d].rotate_left(8);

    s[c] = s[c].wrapping_add(s[d]);
    s[b] ^= s[c];
    s[b] = s[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], block_counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut initial = [0u32; 16];
    // RFC 8439 "expand 32-byte k"
    initial[0] = 0x6170_7865;
    initial[1] = 0x3320_646e;
    initial[2] = 0x7962_2d32;
    initial[3] = 0x6b20_6574;
    for i in 0..8 {
        initial[4 + i] = read_u32_le(&key[i * 4..i * 4 + 4]);
    }
    initial[12] = block_counter;
    initial[13] = read_u32_le(&nonce[0..4]);
    initial[14] = read_u32_le(&nonce[4..8]);
    initial[15] = read_u32_le(&nonce[8..12]);

    let mut state = initial;
    for _ in 0..10 {
        // Column rounds
        chacha_quarter_round(&mut state, 0, 4, 8, 12);
        chacha_quarter_round(&mut state, 1, 5, 9, 13);
        chacha_quarter_round(&mut state, 2, 6, 10, 14);
        chacha_quarter_round(&mut state, 3, 7, 11, 15);
        // Diagonal rounds
        chacha_quarter_round(&mut state, 0, 5, 10, 15);
        chacha_quarter_round(&mut state, 1, 6, 11, 12);
        chacha_quarter_round(&mut state, 2, 7, 8, 13);
        chacha_quarter_round(&mut state, 3, 4, 9, 14);
    }

    let mut out = [0u8; 64];
    for i in 0..16 {
        let word = state[i].wrapping_add(initial[i]);
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Applies the RFC 8439 ChaCha20 keystream in-place to `buf`.
fn chacha20_apply_keystream(key: &[u8; 32], nonce: &[u8; 12], buf: &mut [u8]) {
    let mut block_counter: u32 = 1;
    let mut offset = 0;
    while offset < buf.len() {
        let keystream = chacha20_block(key, block_counter, nonce);
        let take = (buf.len() - offset).min(64);
        for i in 0..take {
            buf[offset + i] ^= keystream[i];
        }
        offset += take;
        block_counter = block_counter.wrapping_add(1);
    }
}

/// Derives a 32-byte domain-separated subkey from `shared_secret`, `epoch`, and `label`.
fn derive_subkey(shared_secret: &[u8; 32], epoch: u32, label: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"SexOS-Tether-WGX9-v1|");
    h.update(shared_secret);
    h.update(&epoch.to_le_bytes());
    h.update(label);
    h.finalize()
}

/// Directional AEAD key schedule (Encrypt-then-MAC: ChaCha20 + HMAC-SHA256-128).
#[derive(Clone, Copy, Debug)]
struct DirectionalKeys {
    tx_enc: [u8; 32],
    tx_auth: [u8; 32],
    rx_enc: [u8; 32],
    rx_auth: [u8; 32],
}

impl DirectionalKeys {
    fn derive(shared_secret: &[u8; 32], epoch: u32, role: TunnelRole) -> Self {
        let i2r_enc = derive_subkey(shared_secret, epoch, b"i2r-enc");
        let i2r_auth = derive_subkey(shared_secret, epoch, b"i2r-auth");
        let r2i_enc = derive_subkey(shared_secret, epoch, b"r2i-enc");
        let r2i_auth = derive_subkey(shared_secret, epoch, b"r2i-auth");
        match role {
            TunnelRole::Initiator => Self {
                tx_enc: i2r_enc,
                tx_auth: i2r_auth,
                rx_enc: r2i_enc,
                rx_auth: r2i_auth,
            },
            TunnelRole::Responder => Self {
                tx_enc: r2i_enc,
                tx_auth: r2i_auth,
                rx_enc: i2r_enc,
                rx_auth: i2r_auth,
            },
        }
    }
}

#[inline]
fn make_nonce(receiver_index: u32, counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(&receiver_index.to_le_bytes());
    nonce[4..12].copy_from_slice(&counter.to_le_bytes());
    nonce
}

// ============================================================================
// 64-bit Sliding Anti-Replay Window (RFC 6479 / WireGuard Style)
// ============================================================================

/// Strict 64-bit sliding anti-replay window.
///
/// Tracks the highest authenticated packet counter (`highest`) and a 64-bit
/// bitmap of seen counters in `[highest.saturating_sub(63) ..= highest]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AntiReplayWindow {
    initialized: bool,
    highest: u64,
    bitmap: u64,
}

impl AntiReplayWindow {
    /// Width of the sliding replay window in packets.
    pub const WINDOW_SIZE: u64 = 64;

    pub const fn new() -> Self {
        Self {
            initialized: false,
            highest: 0,
            bitmap: 0,
        }
    }

    pub fn reset(&mut self) {
        self.initialized = false;
        self.highest = 0;
        self.bitmap = 0;
    }

    #[inline]
    pub const fn highest_counter(&self) -> Option<u64> {
        if self.initialized {
            Some(self.highest)
        } else {
            None
        }
    }

    /// Read-only check whether `counter` is eligible (not duplicate, not older than window).
    pub const fn check(&self, counter: u64) -> bool {
        if !self.initialized {
            return true;
        }
        if counter > self.highest {
            return true;
        }
        let delta = self.highest - counter;
        if delta >= Self::WINDOW_SIZE {
            return false;
        }
        (self.bitmap & (1u64 << delta)) == 0
    }

    /// Commits an already-authenticated `counter` into the sliding window.
    ///
    /// Returns `false` if `counter` is a duplicate or falls behind the 64-packet window.
    pub fn record(&mut self, counter: u64) -> bool {
        if !self.check(counter) {
            return false;
        }
        if !self.initialized {
            self.initialized = true;
            self.highest = counter;
            self.bitmap = 1u64;
            return true;
        }
        if counter > self.highest {
            let shift = counter - self.highest;
            if shift >= Self::WINDOW_SIZE {
                self.bitmap = 1u64;
            } else {
                self.bitmap = (self.bitmap << shift) | 1u64;
            }
            self.highest = counter;
        } else {
            let delta = self.highest - counter;
            self.bitmap |= 1u64 << delta;
        }
        true
    }
}

// ============================================================================
// Fragmentation & Bounded Out-of-Order Reassembly
// ============================================================================

#[derive(Clone, Debug)]
struct QueuedFragment {
    message_id: u32,
    channel: TunnelChannel,
    frag_index: u16,
    frag_count: u16,
    total_len: u32,
    chunk: Vec<u8>,
}

struct ReassemblySlot {
    message_id: u32,
    channel: TunnelChannel,
    frag_count: u16,
    received_frags: u16,
    total_len: usize,
    created_ms: u64,
    chunks: Vec<Option<Vec<u8>>>,
    stored_bytes: usize,
}

impl ReassemblySlot {
    fn new(
        message_id: u32,
        channel: TunnelChannel,
        frag_count: u16,
        total_len: usize,
        now_ms: u64,
    ) -> Self {
        Self {
            message_id,
            channel,
            frag_count,
            received_frags: 0,
            total_len,
            created_ms: now_ms,
            chunks: vec![None; frag_count as usize],
            stored_bytes: 0,
        }
    }
}

// ============================================================================
// X9WireGuardTunnel
// ============================================================================

/// Live Tether `SXP9`-over-WireGuard encrypted peer tunnel.
pub struct X9WireGuardTunnel {
    cfg: TunnelConfig,
    state: TunnelState,
    epoch: u32,
    keys: DirectionalKeys,
    tx_counter: u64,
    rx_replay: AntiReplayWindow,
    next_message_id: u32,
    next_sxp_seq: [u32; 4],
    tx_queues: [VecDeque<QueuedFragment>; 4],
    reassembly: Vec<ReassemblySlot>,
    reassembly_bytes: usize,
    last_tx_ms: u64,
    last_rx_ms: u64,
    next_reconnect_ms: u64,
    metrics: TunnelMetrics,
}

impl X9WireGuardTunnel {
    /// Creates a new tunnel in [`TunnelState::Disconnected`] state.
    ///
    /// Call [`start_handshake`](Self::start_handshake) (or [`mark_connected_for_epoch`](Self::mark_connected_for_epoch)
    /// when keys are pre-provisioned by Collar) to transition to `Connected`.
    pub fn new(cfg: TunnelConfig, now_ms: u64) -> Self {
        let keys = DirectionalKeys::derive(&cfg.shared_secret, 1, cfg.role);
        Self {
            cfg,
            state: TunnelState::Disconnected,
            epoch: 1,
            keys,
            tx_counter: 0,
            rx_replay: AntiReplayWindow::new(),
            next_message_id: 1,
            next_sxp_seq: [1; 4],
            tx_queues: [
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
            ],
            reassembly: Vec::new(),
            reassembly_bytes: 0,
            last_tx_ms: now_ms,
            last_rx_ms: now_ms,
            next_reconnect_ms: 0,
            metrics: TunnelMetrics::default(),
        }
    }

    #[inline]
    pub const fn state(&self) -> TunnelState {
        self.state
    }

    #[inline]
    pub const fn epoch(&self) -> u32 {
        self.epoch
    }

    #[inline]
    pub const fn config(&self) -> &TunnelConfig {
        &self.cfg
    }

    #[inline]
    pub const fn metrics(&self) -> &TunnelMetrics {
        &self.metrics
    }

    #[inline]
    pub const fn replay_window(&self) -> &AntiReplayWindow {
        &self.rx_replay
    }

    /// Returns total queued outbound fragments across all priority tiers.
    pub fn pending_tx_fragments(&self) -> usize {
        self.tx_queues.iter().map(|q| q.len()).sum()
    }

    /// Returns queued outbound fragments for a specific channel.
    pub fn pending_channel_fragments(&self, channel: TunnelChannel) -> usize {
        self.tx_queues[channel.index()].len()
    }

    /// Returns number of active in-flight reassembly slots.
    pub fn active_reassembly_slots(&self) -> usize {
        self.reassembly.len()
    }

    /// Initiates an authenticated WireGuard handshake for the current epoch.
    pub fn start_handshake(&mut self, now_ms: u64) -> Result<TunnelPacket, TunnelError> {
        self.state = TunnelState::Handshaking;
        self.keys = DirectionalKeys::derive(&self.cfg.shared_secret, self.epoch, self.cfg.role);
        self.tx_counter = 0;
        self.rx_replay.reset();
        self.clear_reassembly();

        let body = self.build_handshake_body(now_ms);
        let pkt = self.seal_packet(
            WireGuardPacketKind::HandshakeInit,
            None,
            &body,
            now_ms,
        )?;
        Ok(pkt)
    }

    /// Directly activates a pre-paired session for `epoch` (e.g., after Collar key graft).
    pub fn mark_connected_for_epoch(&mut self, epoch: u32, now_ms: u64) {
        self.epoch = epoch.max(1);
        self.keys = DirectionalKeys::derive(&self.cfg.shared_secret, self.epoch, self.cfg.role);
        self.tx_counter = 0;
        self.rx_replay.reset();
        self.clear_reassembly();
        self.state = TunnelState::Connected;
        self.last_tx_ms = now_ms;
        self.last_rx_ms = now_ms;
        self.metrics.reconnect_attempts = 0;
        self.metrics.current_backoff_ms = 0;
    }

    /// Wraps `payload` in an `SXP9` frame (`FrameFlags::ENCRYPTED`), fragments it
    /// to fit strictly inside `TUNNEL_MTU` (1280 bytes), and enqueues the fragments
    /// into `channel`'s priority queue.
    ///
    /// Returns the number of fragments enqueued.
    pub fn enqueue_message(
        &mut self,
        channel: TunnelChannel,
        payload: &[u8],
    ) -> Result<usize, TunnelError> {
        if self.state != TunnelState::Connected {
            return Err(TunnelError::NotConnected);
        }
        if payload.len() > MAX_FRAME_PAYLOAD {
            return Err(TunnelError::PayloadTooLarge(payload.len()));
        }

        let ch_idx = channel.index();
        let sxp_seq = self.next_sxp_seq[ch_idx];
        self.next_sxp_seq[ch_idx] = sxp_seq.wrapping_add(1);

        let sxp_total = FRAME_HEADER_LEN
            .checked_add(payload.len())
            .ok_or(TunnelError::PayloadTooLarge(payload.len()))?;
        let mut sxp_bytes = vec![0u8; sxp_total];
        sxp_encode_frame(
            FrameFlags::ENCRYPTED,
            sxp_seq,
            channel.stream_id(),
            payload,
            &mut sxp_bytes,
        )?;

        let max_chunk = self.cfg.max_fragment_payload();
        let frag_count = sxp_bytes.len().div_ceil(max_chunk);
        if frag_count == 0 || frag_count > u16::MAX as usize {
            return Err(TunnelError::PayloadTooLarge(sxp_bytes.len()));
        }

        let queue = &mut self.tx_queues[ch_idx];
        if queue.len().saturating_add(frag_count) > self.cfg.max_queue_per_channel {
            return Err(TunnelError::QueueFull(channel));
        }

        let msg_id = self.next_message_id;
        self.next_message_id = self.next_message_id.wrapping_add(1).max(1);
        let total_len_u32 = sxp_bytes.len() as u32;

        for (idx, chunk) in sxp_bytes.chunks(max_chunk).enumerate() {
            queue.push_back(QueuedFragment {
                message_id: msg_id,
                channel,
                frag_index: idx as u16,
                frag_count: frag_count as u16,
                total_len: total_len_u32,
                chunk: chunk.to_vec(),
            });
        }

        self.metrics.channel_messages_tx[ch_idx] =
            self.metrics.channel_messages_tx[ch_idx].saturating_add(1);
        Ok(frag_count)
    }

    /// Pops and seals the next highest-priority outbound [`TunnelPacket`].
    ///
    /// Strictly serves priority tiers in order:
    /// `RemoteAudio > RemoteWebGpu240Hz > TabTeleportSxtp > ContinuitySxcn`,
    /// allowing 240 Hz Remote WebGPU frames to preempt remaining fragments of a
    /// bulk `SXCN` clipboard transfer.
    pub fn pop_next_packet(&mut self, now_ms: u64) -> Result<Option<TunnelPacket>, TunnelError> {
        if self.state != TunnelState::Connected {
            return Err(TunnelError::NotConnected);
        }

        for ch in TunnelChannel::PRIORITY_ORDER {
            if let Some(frag) = self.tx_queues[ch.index()].pop_front() {
                let mut plaintext = Vec::with_capacity(FRAG_HEADER_LEN + frag.chunk.len());
                let is_final = frag.frag_index + 1 == frag.frag_count;
                let flags = if is_final { FRAG_FLAG_FINAL } else { 0 };
                plaintext.extend_from_slice(&frag.message_id.to_le_bytes());
                plaintext.push(frag.channel as u8);
                plaintext.push(flags);
                plaintext.extend_from_slice(&frag.frag_index.to_le_bytes());
                plaintext.extend_from_slice(&frag.frag_count.to_le_bytes());
                plaintext.extend_from_slice(&(frag.chunk.len() as u16).to_le_bytes());
                plaintext.extend_from_slice(&frag.total_len.to_le_bytes());
                plaintext.extend_from_slice(&frag.chunk);

                let pkt = self.seal_packet(
                    WireGuardPacketKind::TransportData,
                    Some(frag.channel),
                    &plaintext,
                    now_ms,
                )?;
                self.metrics.fragments_tx = self.metrics.fragments_tx.saturating_add(1);
                return Ok(Some(pkt));
            }
        }

        Ok(None)
    }

    /// Drains up to `max_packets` outbound packets in strict priority order.
    pub fn drain_packets(
        &mut self,
        max_packets: usize,
        now_ms: u64,
    ) -> Result<Vec<TunnelPacket>, TunnelError> {
        let mut out = Vec::new();
        for _ in 0..max_packets {
            match self.pop_next_packet(now_ms)? {
                Some(pkt) => out.push(pkt),
                None => break,
            }
        }
        Ok(out)
    }

    /// Builds and seals an authenticated WireGuard keepalive heartbeat packet.
    pub fn build_keepalive(&mut self, now_ms: u64) -> Result<TunnelPacket, TunnelError> {
        if self.state != TunnelState::Connected {
            return Err(TunnelError::NotConnected);
        }
        let pkt = self.seal_packet(WireGuardPacketKind::Keepalive, None, &[], now_ms)?;
        self.metrics.keepalives_tx = self.metrics.keepalives_tx.saturating_add(1);
        Ok(pkt)
    }

    /// Advances tunnel keepalive, reassembly eviction, and exponential reconnect backoff timers.
    ///
    /// Returns any outbound packets to transmit (keepalive or reconnect handshake)
    /// and any lifecycle [`TunnelEvent`] notifications.
    pub fn poll_timers(&mut self, now_ms: u64) -> Result<(Vec<TunnelPacket>, Vec<TunnelEvent>), TunnelError> {
        let mut out_packets = Vec::new();
        let mut out_events = Vec::new();

        self.evict_stale_reassembly(now_ms);

        match self.state {
            TunnelState::Connected => {
                if now_ms.saturating_sub(self.last_rx_ms) >= self.cfg.keepalive_timeout_ms {
                    self.metrics.keepalive_timeouts =
                        self.metrics.keepalive_timeouts.saturating_add(1);
                    self.state = TunnelState::Reconnecting;
                    self.metrics.reconnect_attempts = 1;
                    let backoff = self.compute_backoff_ms(0);
                    self.metrics.current_backoff_ms = backoff;
                    self.next_reconnect_ms = now_ms.saturating_add(backoff);
                    self.clear_reassembly();
                    out_events.push(TunnelEvent::KeepaliveTimedOut {
                        attempt: self.metrics.reconnect_attempts,
                        next_backoff_ms: backoff,
                    });
                } else if now_ms.saturating_sub(self.last_tx_ms) >= self.cfg.keepalive_interval_ms {
                    let ka = self.build_keepalive(now_ms)?;
                    out_packets.push(ka);
                }
            }
            TunnelState::Reconnecting => {
                if now_ms >= self.next_reconnect_ms {
                    let attempt = self.metrics.reconnect_attempts;
                    let backoff = self.compute_backoff_ms(attempt);
                    self.epoch = self.epoch.wrapping_add(1).max(1);
                    self.keys =
                        DirectionalKeys::derive(&self.cfg.shared_secret, self.epoch, self.cfg.role);
                    self.tx_counter = 0;
                    self.rx_replay.reset();

                    let body = self.build_handshake_body(now_ms);
                    let pkt = self.seal_packet(
                        WireGuardPacketKind::HandshakeInit,
                        None,
                        &body,
                        now_ms,
                    )?;
                    out_packets.push(pkt);
                    out_events.push(TunnelEvent::ReconnectAttempt {
                        attempt,
                        backoff_ms: backoff,
                    });

                    self.metrics.reconnect_attempts = attempt.saturating_add(1);
                    self.metrics.current_backoff_ms = backoff;
                    self.next_reconnect_ms = now_ms.saturating_add(backoff);
                }
            }
            TunnelState::Disconnected | TunnelState::Handshaking => {}
        }

        Ok((out_packets, out_events))
    }

    /// Authenticates, decrypts, anti-replay checks, and processes an inbound WireGuard datagram.
    ///
    /// Returns `(optional_reply_packet, event)`. A reply packet is produced when
    /// receiving a `HandshakeInit` (returns `HandshakeResp`).
    pub fn receive_wire(
        &mut self,
        wire: &[u8],
        now_ms: u64,
    ) -> Result<(Option<TunnelPacket>, TunnelEvent), TunnelError> {
        if wire.len() < WG_OUTER_HEADER_LEN + AEAD_TAG_LEN {
            return Err(TunnelError::PacketTooShort);
        }
        if wire.len() > TUNNEL_MTU {
            return Err(TunnelError::PacketExceedsMtu(wire.len()));
        }
        if wire[1..4] != WG_X9_TAG {
            return Err(TunnelError::InvalidHeader);
        }

        let kind = WireGuardPacketKind::from_u8(wire[0]).ok_or(TunnelError::InvalidHeader)?;
        let receiver_index = read_u32_le(&wire[4..8]);
        let counter = read_u64_le(&wire[8..16]);

        if receiver_index != self.cfg.local_index {
            return Err(TunnelError::ReceiverIndexMismatch {
                expected: self.cfg.local_index,
                got: receiver_index,
            });
        }

        let aad = &wire[..WG_OUTER_HEADER_LEN];
        let tag_start = wire.len() - AEAD_TAG_LEN;
        let ciphertext = &wire[WG_OUTER_HEADER_LEN..tag_start];
        let mut received_tag = [0u8; AEAD_TAG_LEN];
        received_tag.copy_from_slice(&wire[tag_start..]);

        // Handshake packets are authenticated with the dedicated epoch-0 handshake key
        // so reconnect attempts across any number of dropped epochs authenticate cleanly,
        // then rotate transport keys to the negotiated session epoch.
        let mut plaintext = ciphertext.to_vec();
        match kind {
            WireGuardPacketKind::HandshakeInit | WireGuardPacketKind::HandshakeResp => {
                self.verify_and_decrypt_handshake(
                    aad,
                    ciphertext,
                    &received_tag,
                    receiver_index,
                    counter,
                    &mut plaintext,
                )?;
            }
            WireGuardPacketKind::TransportData | WireGuardPacketKind::Keepalive => {
                // Fast pre-check before decryption, but DO NOT mutate window until AEAD tag passes!
                if !self.rx_replay.check(counter) {
                    self.metrics.replay_rejects = self.metrics.replay_rejects.saturating_add(1);
                    return Err(TunnelError::ReplayRejected(counter));
                }
                let expected_tag = hmac_sha256_128(&self.keys.rx_auth, aad, ciphertext);
                if !ct_eq_16(&expected_tag, &received_tag) {
                    self.metrics.auth_failures = self.metrics.auth_failures.saturating_add(1);
                    return Err(TunnelError::AuthenticationFailed);
                }
                if !self.rx_replay.record(counter) {
                    self.metrics.replay_rejects = self.metrics.replay_rejects.saturating_add(1);
                    return Err(TunnelError::ReplayRejected(counter));
                }
                let nonce = make_nonce(receiver_index, counter);
                chacha20_apply_keystream(&self.keys.rx_enc, &nonce, &mut plaintext);
            }
        }

        self.metrics.packets_rx = self.metrics.packets_rx.saturating_add(1);
        self.metrics.bytes_rx = self.metrics.bytes_rx.saturating_add(wire.len() as u64);
        self.last_rx_ms = now_ms;

        match kind {
            WireGuardPacketKind::HandshakeInit => {
                if plaintext.len() != HANDSHAKE_BODY_LEN {
                    return Err(TunnelError::InvalidHeader);
                }
                let peer_epoch = read_u32_le(&plaintext[0..4]);
                let peer_index = read_u32_le(&plaintext[4..8]);
                self.epoch = peer_epoch.max(1);
                self.keys =
                    DirectionalKeys::derive(&self.cfg.shared_secret, self.epoch, self.cfg.role);
                self.tx_counter = 0;
                self.rx_replay.reset();
                let _ = self.rx_replay.record(counter);
                self.clear_reassembly();
                self.state = TunnelState::Connected;
                self.metrics.reconnect_attempts = 0;
                self.metrics.current_backoff_ms = 0;

                let resp_body = self.build_handshake_body(now_ms);
                let resp = self.seal_packet(
                    WireGuardPacketKind::HandshakeResp,
                    None,
                    &resp_body,
                    now_ms,
                )?;
                Ok((
                    Some(resp),
                    TunnelEvent::HandshakeEstablished {
                        epoch: self.epoch,
                        peer_index,
                    },
                ))
            }
            WireGuardPacketKind::HandshakeResp => {
                if plaintext.len() != HANDSHAKE_BODY_LEN {
                    return Err(TunnelError::InvalidHeader);
                }
                let peer_epoch = read_u32_le(&plaintext[0..4]);
                let peer_index = read_u32_le(&plaintext[4..8]);
                self.epoch = peer_epoch.max(1);
                self.rx_replay.reset();
                let _ = self.rx_replay.record(counter);
                self.state = TunnelState::Connected;
                self.metrics.reconnect_attempts = 0;
                self.metrics.current_backoff_ms = 0;
                Ok((
                    None,
                    TunnelEvent::HandshakeEstablished {
                        epoch: self.epoch,
                        peer_index,
                    },
                ))
            }
            WireGuardPacketKind::Keepalive => {
                self.metrics.keepalives_rx = self.metrics.keepalives_rx.saturating_add(1);
                Ok((None, TunnelEvent::KeepaliveReceived { counter }))
            }
            WireGuardPacketKind::TransportData => {
                self.metrics.fragments_rx = self.metrics.fragments_rx.saturating_add(1);
                let event = self.process_transport_fragment(&plaintext, now_ms)?;
                Ok((None, event))
            }
        }
    }

    // ------------------------------------------------------------------------
    // Internal Helpers
    // ------------------------------------------------------------------------

    fn verify_and_decrypt_handshake(
        &mut self,
        aad: &[u8],
        ciphertext: &[u8],
        received_tag: &[u8; AEAD_TAG_LEN],
        receiver_index: u32,
        counter: u64,
        plaintext: &mut [u8],
    ) -> Result<(), TunnelError> {
        let hs_keys = DirectionalKeys::derive(&self.cfg.shared_secret, 0, self.cfg.role);
        let expected_tag = hmac_sha256_128(&hs_keys.rx_auth, aad, ciphertext);
        if ct_eq_16(&expected_tag, received_tag) {
            let nonce = make_nonce(receiver_index, counter);
            chacha20_apply_keystream(&hs_keys.rx_enc, &nonce, plaintext);
            return Ok(());
        }
        self.metrics.auth_failures = self.metrics.auth_failures.saturating_add(1);
        Err(TunnelError::AuthenticationFailed)
    }

    fn build_handshake_body(&self, now_ms: u64) -> [u8; HANDSHAKE_BODY_LEN] {
        let mut body = [0u8; HANDSHAKE_BODY_LEN];
        body[0..4].copy_from_slice(&self.epoch.to_le_bytes());
        body[4..8].copy_from_slice(&self.cfg.local_index.to_le_bytes());
        body[8..16].copy_from_slice(&now_ms.to_le_bytes());
        let tag_mix = derive_subkey(&self.cfg.shared_secret, self.epoch, b"hs-nonce");
        body[16..24].copy_from_slice(&tag_mix[0..8]);
        body
    }

    fn seal_packet(
        &mut self,
        kind: WireGuardPacketKind,
        channel: Option<TunnelChannel>,
        plaintext: &[u8],
        now_ms: u64,
    ) -> Result<TunnelPacket, TunnelError> {
        let total_len = WG_OUTER_HEADER_LEN + plaintext.len() + AEAD_TAG_LEN;
        if total_len > TUNNEL_MTU {
            return Err(TunnelError::PacketExceedsMtu(total_len));
        }
        if self.tx_counter == u64::MAX {
            return Err(TunnelError::CounterExhausted);
        }
        let counter = self.tx_counter;
        self.tx_counter += 1;

        let mut wire = Vec::with_capacity(total_len);
        wire.push(kind as u8);
        wire.extend_from_slice(&WG_X9_TAG);
        wire.extend_from_slice(&self.cfg.peer_index.to_le_bytes());
        wire.extend_from_slice(&counter.to_le_bytes());

        let ct_start = wire.len();
        wire.extend_from_slice(plaintext);

        let active_keys = match kind {
            WireGuardPacketKind::HandshakeInit | WireGuardPacketKind::HandshakeResp => {
                DirectionalKeys::derive(&self.cfg.shared_secret, 0, self.cfg.role)
            }
            WireGuardPacketKind::TransportData | WireGuardPacketKind::Keepalive => self.keys,
        };

        let nonce = make_nonce(self.cfg.peer_index, counter);
        chacha20_apply_keystream(&active_keys.tx_enc, &nonce, &mut wire[ct_start..]);

        let tag = hmac_sha256_128(
            &active_keys.tx_auth,
            &wire[..WG_OUTER_HEADER_LEN],
            &wire[ct_start..],
        );
        wire.extend_from_slice(&tag);

        self.last_tx_ms = now_ms;
        self.metrics.packets_tx = self.metrics.packets_tx.saturating_add(1);
        self.metrics.bytes_tx = self.metrics.bytes_tx.saturating_add(wire.len() as u64);

        Ok(TunnelPacket {
            kind,
            receiver_index: self.cfg.peer_index,
            counter,
            channel,
            wire_bytes: wire,
        })
    }

    fn process_transport_fragment(
        &mut self,
        plaintext: &[u8],
        now_ms: u64,
    ) -> Result<TunnelEvent, TunnelError> {
        if plaintext.len() < FRAG_HEADER_LEN {
            return Err(TunnelError::InvalidFragmentHeader);
        }
        let message_id = read_u32_le(&plaintext[0..4]);
        let channel =
            TunnelChannel::from_u8(plaintext[4]).ok_or(TunnelError::InvalidChannel(plaintext[4]))?;
        let flags = plaintext[5];
        let frag_index = u16::from_le_bytes([plaintext[6], plaintext[7]]);
        let frag_count = u16::from_le_bytes([plaintext[8], plaintext[9]]);
        let chunk_len = u16::from_le_bytes([plaintext[10], plaintext[11]]) as usize;
        let total_len = read_u32_le(&plaintext[12..16]) as usize;

        if frag_count == 0 || frag_index >= frag_count {
            return Err(TunnelError::InvalidFragmentHeader);
        }
        if (flags & !FRAG_FLAG_FINAL) != 0 {
            return Err(TunnelError::InvalidFragmentHeader);
        }
        if plaintext.len() != FRAG_HEADER_LEN + chunk_len {
            return Err(TunnelError::InvalidFragmentHeader);
        }
        if total_len < FRAME_HEADER_LEN || total_len > FRAME_HEADER_LEN + MAX_FRAME_PAYLOAD {
            return Err(TunnelError::InvalidFragmentHeader);
        }

        let chunk = &plaintext[FRAG_HEADER_LEN..];

        // Fast path: single-fragment message (zero reassembly slot allocation).
        if frag_count == 1 {
            if chunk.len() != total_len {
                return Err(TunnelError::InvalidFragmentHeader);
            }
            return self.decode_reassembled_sxp9(channel, chunk);
        }

        // Multi-fragment out-of-order reassembly.
        let slot_pos = self
            .reassembly
            .iter()
            .position(|s| s.message_id == message_id && s.channel == channel);

        let slot_idx = match slot_pos {
            Some(idx) => {
                let slot = &self.reassembly[idx];
                if slot.frag_count != frag_count || slot.total_len != total_len {
                    return Err(TunnelError::InvalidFragmentHeader);
                }
                idx
            }
            None => {
                if self.reassembly.len() >= self.cfg.max_reassembly_slots
                    || self.reassembly_bytes.saturating_add(chunk.len())
                        > self.cfg.max_reassembly_bytes
                {
                    self.metrics.reassembly_drops = self.metrics.reassembly_drops.saturating_add(1);
                    return Err(TunnelError::ReassemblyCapacityExceeded);
                }
                self.reassembly.push(ReassemblySlot::new(
                    message_id,
                    channel,
                    frag_count,
                    total_len,
                    now_ms,
                ));
                self.reassembly.len() - 1
            }
        };

        let slot = &mut self.reassembly[slot_idx];
        if slot.chunks[frag_index as usize].is_none() {
            if self.reassembly_bytes.saturating_add(chunk.len()) > self.cfg.max_reassembly_bytes {
                self.metrics.reassembly_drops = self.metrics.reassembly_drops.saturating_add(1);
                return Err(TunnelError::ReassemblyCapacityExceeded);
            }
            slot.chunks[frag_index as usize] = Some(chunk.to_vec());
            slot.received_frags += 1;
            slot.stored_bytes += chunk.len();
            self.reassembly_bytes += chunk.len();
        }

        if slot.received_frags < slot.frag_count {
            return Ok(TunnelEvent::FragmentBuffered {
                message_id,
                channel,
                received_frags: slot.received_frags,
                total_frags: slot.frag_count,
            });
        }

        // Complete! Remove slot and assemble contiguous SXP9 frame.
        let completed = self.reassembly.swap_remove(slot_idx);
        self.reassembly_bytes = self.reassembly_bytes.saturating_sub(completed.stored_bytes);

        if completed.stored_bytes != completed.total_len {
            self.metrics.reassembly_drops = self.metrics.reassembly_drops.saturating_add(1);
            return Err(TunnelError::InvalidFragmentHeader);
        }

        let mut assembled = Vec::with_capacity(completed.total_len);
        for part in completed.chunks {
            let bytes = part.ok_or(TunnelError::InvalidFragmentHeader)?;
            assembled.extend_from_slice(&bytes);
        }

        self.decode_reassembled_sxp9(channel, &assembled)
    }

    fn decode_reassembled_sxp9(
        &mut self,
        channel: TunnelChannel,
        sxp_bytes: &[u8],
    ) -> Result<TunnelEvent, TunnelError> {
        let (hdr, payload, consumed) = sxp_decode_frame(sxp_bytes)?;
        if consumed != sxp_bytes.len() {
            return Err(TunnelError::InvalidFragmentHeader);
        }
        if hdr.stream_id != channel.stream_id() {
            return Err(TunnelError::StreamChannelMismatch {
                expected: channel.stream_id(),
                got: hdr.stream_id,
            });
        }

        self.metrics.messages_reassembled = self.metrics.messages_reassembled.saturating_add(1);
        self.metrics.channel_messages_rx[channel.index()] =
            self.metrics.channel_messages_rx[channel.index()].saturating_add(1);

        Ok(TunnelEvent::Message {
            channel,
            sxp_seq: hdr.seq,
            payload: payload.to_vec(),
        })
    }

    fn compute_backoff_ms(&self, attempt_exp: u32) -> u64 {
        let shift = attempt_exp.min(16);
        let scaled = self
            .cfg
            .reconnect_base_backoff_ms
            .saturating_mul(1u64 << shift);
        scaled.min(self.cfg.reconnect_max_backoff_ms)
    }

    fn evict_stale_reassembly(&mut self, now_ms: u64) {
        let timeout = self.cfg.reassembly_timeout_ms;
        let mut i = 0;
        while i < self.reassembly.len() {
            if now_ms.saturating_sub(self.reassembly[i].created_ms) >= timeout {
                let evicted = self.reassembly.swap_remove(i);
                self.reassembly_bytes =
                    self.reassembly_bytes.saturating_sub(evicted.stored_bytes);
                self.metrics.reassembly_drops = self.metrics.reassembly_drops.saturating_add(1);
            } else {
                i += 1;
            }
        }
    }

    fn clear_reassembly(&mut self) {
        self.reassembly.clear();
        self.reassembly_bytes = 0;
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
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn test_secret() -> [u8; 32] {
        let mut s = [0u8; 32];
        for (i, b) in s.iter_mut().enumerate() {
            *b = 0xA5u8.wrapping_add((i as u8).wrapping_mul(13));
        }
        s
    }

    fn make_connected_pair() -> (X9WireGuardTunnel, X9WireGuardTunnel) {
        let secret = test_secret();
        let mut init = X9WireGuardTunnel::new(
            TunnelConfig::new(TunnelRole::Initiator, 0x1001, 0x2002, secret),
            1_000,
        );
        let mut resp = X9WireGuardTunnel::new(
            TunnelConfig::new(TunnelRole::Responder, 0x2002, 0x1001, secret),
            1_000,
        );

        let hs_init = init.start_handshake(1_000).expect("handshake init");
        assert_eq!(hs_init.kind, WireGuardPacketKind::HandshakeInit);
        assert!(hs_init.as_bytes().len() <= TUNNEL_MTU);

        let (hs_resp_opt, ev_resp) = resp
            .receive_wire(hs_init.as_bytes(), 1_005)
            .expect("responder accepts handshake");
        assert_eq!(
            ev_resp,
            TunnelEvent::HandshakeEstablished {
                epoch: 1,
                peer_index: 0x1001,
            }
        );
        let hs_resp = hs_resp_opt.expect("responder emits HandshakeResp");
        assert_eq!(hs_resp.kind, WireGuardPacketKind::HandshakeResp);

        let (reply_opt, ev_init) = init
            .receive_wire(hs_resp.as_bytes(), 1_010)
            .expect("initiator accepts handshake resp");
        assert!(reply_opt.is_none());
        assert_eq!(
            ev_init,
            TunnelEvent::HandshakeEstablished {
                epoch: 1,
                peer_index: 0x2002,
            }
        );
        assert_eq!(init.state(), TunnelState::Connected);
        assert_eq!(resp.state(), TunnelState::Connected);
        (init, resp)
    }

    #[test]
    fn test_multichannel_sxcn_sxtp_webgpu_audio_multiplexing() {
        let (mut tx, mut rx) = make_connected_pair();

        let sxcn_payload = b"SXCN\x01clipboard-text/plain:hello-sexos";
        let sxtp_payload = b"SXTP\x01https://kaleidoscope.local/gpu-tab";
        let webgpu_payload = b"WGPU240HZ:frame#42:tile-delta-bytes";
        let audio_payload = b"XA\x01pcm-adpcm-48khz-frame";

        tx.enqueue_message(TunnelChannel::ContinuitySxcn, sxcn_payload)
            .expect("enqueue SXCN");
        tx.enqueue_message(TunnelChannel::TabTeleportSxtp, sxtp_payload)
            .expect("enqueue SXTP");
        tx.enqueue_message(TunnelChannel::RemoteWebGpu240Hz, webgpu_payload)
            .expect("enqueue WebGPU");
        tx.enqueue_message(TunnelChannel::RemoteAudio, audio_payload)
            .expect("enqueue Audio");

        let pkts = tx.drain_packets(16, 1_020).expect("drain");
        assert_eq!(pkts.len(), 4);

        let mut received = Vec::new();
        for pkt in &pkts {
            assert!(pkt.as_bytes().len() <= TUNNEL_MTU);
            let (_, ev) = rx.receive_wire(pkt.as_bytes(), 1_025).expect("rx");
            match ev {
                TunnelEvent::Message {
                    channel, payload, ..
                } => received.push((channel, payload)),
                other => panic!("unexpected event: {:?}", other),
            }
        }

        // Strict priority order: Audio -> WebGPU 240Hz -> SXTP -> SXCN
        assert_eq!(received[0], (TunnelChannel::RemoteAudio, audio_payload.to_vec()));
        assert_eq!(
            received[1],
            (TunnelChannel::RemoteWebGpu240Hz, webgpu_payload.to_vec())
        );
        assert_eq!(
            received[2],
            (TunnelChannel::TabTeleportSxtp, sxtp_payload.to_vec())
        );
        assert_eq!(
            received[3],
            (TunnelChannel::ContinuitySxcn, sxcn_payload.to_vec())
        );
        assert_eq!(rx.metrics().messages_reassembled, 4);
    }

    #[test]
    fn test_mtu_1280_fragmentation_and_out_of_order_reassembly() {
        let (mut tx, mut rx) = make_connected_pair();

        // 5,000-byte SXCN clipboard blob requires 5 fragments at MTU 1280 (MAX_FRAGMENT_PAYLOAD = 1232).
        let mut big_payload = Vec::with_capacity(5_000);
        for i in 0..5_000usize {
            big_payload.push(((i * 37 + 11) & 0xff) as u8);
        }

        let frag_count = tx
            .enqueue_message(TunnelChannel::ContinuitySxcn, &big_payload)
            .expect("enqueue big clipboard");
        assert_eq!(frag_count, 5);

        let pkts = tx.drain_packets(16, 1_100).expect("drain");
        assert_eq!(pkts.len(), 5);
        for p in &pkts {
            assert!(
                p.as_bytes().len() <= TUNNEL_MTU,
                "packet len {} exceeded MTU {}",
                p.as_bytes().len(),
                TUNNEL_MTU
            );
        }

        // Deliver out of order: [3, 0, 4, 1, 2]
        let order = [3usize, 0, 4, 1, 2];
        let mut final_payload = None;
        for (step, &idx) in order.iter().enumerate() {
            let (_, ev) = rx
                .receive_wire(pkts[idx].as_bytes(), 1_110 + step as u64)
                .expect("rx fragment");
            if step < 4 {
                match ev {
                    TunnelEvent::FragmentBuffered {
                        channel,
                        received_frags,
                        total_frags,
                        ..
                    } => {
                        assert_eq!(channel, TunnelChannel::ContinuitySxcn);
                        assert_eq!(received_frags as usize, step + 1);
                        assert_eq!(total_frags, 5);
                    }
                    other => panic!("expected FragmentBuffered, got {:?}", other),
                }
            } else {
                match ev {
                    TunnelEvent::Message {
                        channel, payload, ..
                    } => {
                        assert_eq!(channel, TunnelChannel::ContinuitySxcn);
                        final_payload = Some(payload);
                    }
                    other => panic!("expected reassembled Message, got {:?}", other),
                }
            }
        }

        assert_eq!(final_payload.as_deref(), Some(big_payload.as_slice()));
        assert_eq!(rx.active_reassembly_slots(), 0);
        assert_eq!(tx.metrics().fragments_tx, 5);
        assert_eq!(rx.metrics().fragments_rx, 5);
    }

    #[test]
    fn test_tampered_ciphertext_header_and_tag_rejection() {
        let (mut tx, mut rx) = make_connected_pair();

        tx.enqueue_message(TunnelChannel::TabTeleportSxtp, b"SXTP-sensitive-tab-state")
            .expect("enqueue");
        let pkt = tx.pop_next_packet(1_200).expect("pop").expect("packet");
        let original = pkt.into_bytes();

        // 1. Tamper ciphertext byte
        let mut bad_ct = original.clone();
        bad_ct[WG_OUTER_HEADER_LEN + 2] ^= 0x01;
        assert_eq!(
            rx.receive_wire(&bad_ct, 1_205),
            Err(TunnelError::AuthenticationFailed)
        );

        // 2. Tamper authentication tag byte
        let mut bad_tag = original.clone();
        let last = bad_tag.len() - 1;
        bad_tag[last] ^= 0x80;
        assert_eq!(
            rx.receive_wire(&bad_tag, 1_206),
            Err(TunnelError::AuthenticationFailed)
        );

        // 3. Tamper AAD counter byte (must fail auth and NOT advance replay window)
        let mut bad_aad = original.clone();
        bad_aad[8] ^= 0x10;
        assert_eq!(
            rx.receive_wire(&bad_aad, 1_207),
            Err(TunnelError::AuthenticationFailed)
        );

        assert_eq!(rx.metrics().auth_failures, 3);

        // 4. Genuine untouched packet still succeeds because forged packets did not poison replay state!
        let (_, ev) = rx.receive_wire(&original, 1_208).expect("genuine packet");
        match ev {
            TunnelEvent::Message {
                channel, payload, ..
            } => {
                assert_eq!(channel, TunnelChannel::TabTeleportSxtp);
                assert_eq!(payload, b"SXTP-sensitive-tab-state");
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    #[test]
    fn test_64bit_anti_replay_duplicate_and_window_edge_rejection() {
        let (mut tx, mut rx) = make_connected_pair();

        // Produce 70 packets (counters 1..=70; counter 0 was HandshakeInit).
        let mut packets = Vec::new();
        for i in 0u8..70 {
            tx.enqueue_message(TunnelChannel::RemoteWebGpu240Hz, &[i; 16])
                .expect("enqueue");
            packets.push(tx.pop_next_packet(1_300 + i as u64).expect("pop").unwrap());
        }

        // Accept packet 0 (counter 1)
        rx.receive_wire(packets[0].as_bytes(), 1_400)
            .expect("first accept");
        // Immediate duplicate must be rejected
        assert_eq!(
            rx.receive_wire(packets[0].as_bytes(), 1_401),
            Err(TunnelError::ReplayRejected(packets[0].counter))
        );

        // Jump ahead to packet 69 (counter 70)
        rx.receive_wire(packets[69].as_bytes(), 1_402)
            .expect("jump ahead");

        // Packet 6 (counter 7): 70 - 7 = 63 (exact oldest edge still inside 64-bit window) -> ACCEPT
        rx.receive_wire(packets[6].as_bytes(), 1_403)
            .expect("edge inside window");
        // Duplicate of that edge packet -> REJECT
        assert_eq!(
            rx.receive_wire(packets[6].as_bytes(), 1_404),
            Err(TunnelError::ReplayRejected(packets[6].counter))
        );

        // Packet 5 (counter 6): 70 - 6 = 64 (fell behind 64-bit window) -> REJECT
        assert_eq!(
            rx.receive_wire(packets[5].as_bytes(), 1_405),
            Err(TunnelError::ReplayRejected(packets[5].counter))
        );

        assert_eq!(rx.metrics().replay_rejects, 3);
    }

    #[test]
    fn test_keepalive_heartbeat_timeout_and_exponential_reconnect_backoff() {
        let (mut init, mut resp) = make_connected_pair();

        // At t = 11_010 (10s since last TX at 1_010), keepalive heartbeat is emitted.
        let (pkts, evs) = init.poll_timers(11_010).expect("poll keepalive");
        assert_eq!(pkts.len(), 1);
        assert!(evs.is_empty());
        assert_eq!(pkts[0].kind, WireGuardPacketKind::Keepalive);
        assert_eq!(init.metrics().keepalives_tx, 1);

        // Responder authenticates keepalive.
        let (_, ka_ev) = resp
            .receive_wire(pkts[0].as_bytes(), 11_015)
            .expect("rx keepalive");
        assert_eq!(
            ka_ev,
            TunnelEvent::KeepaliveReceived {
                counter: pkts[0].counter
            }
        );
        assert_eq!(resp.metrics().keepalives_rx, 1);

        // Simulate peer silence until timeout (last_rx_ms = 1_010, timeout = 30_000 -> 31_010).
        let (pkts, evs) = init.poll_timers(31_010).expect("poll timeout");
        assert!(pkts.is_empty());
        assert_eq!(init.state(), TunnelState::Reconnecting);
        assert_eq!(init.metrics().keepalive_timeouts, 1);
        assert_eq!(
            evs,
            vec![TunnelEvent::KeepaliveTimedOut {
                attempt: 1,
                next_backoff_ms: 500,
            }]
        );

        // Before backoff elapses (31_400 < 31_510): no attempt yet.
        let (pkts, evs) = init.poll_timers(31_400).expect("before backoff");
        assert!(pkts.is_empty() && evs.is_empty());

        // Attempt 1 fires at 31_510 -> next backoff doubles to 1_000 ms.
        let (pkts1, evs1) = init.poll_timers(31_510).expect("attempt 1");
        assert_eq!(pkts1.len(), 1);
        assert_eq!(pkts1[0].kind, WireGuardPacketKind::HandshakeInit);
        assert_eq!(
            evs1,
            vec![TunnelEvent::ReconnectAttempt {
                attempt: 1,
                backoff_ms: 1_000,
            }]
        );

        // Attempt 2 fires at 32_510 -> next backoff doubles to 2_000 ms.
        let (pkts2, evs2) = init.poll_timers(32_510).expect("attempt 2");
        assert_eq!(pkts2.len(), 1);
        assert_eq!(
            evs2,
            vec![TunnelEvent::ReconnectAttempt {
                attempt: 2,
                backoff_ms: 2_000,
            }]
        );

        // Responder answers attempt 2 handshake -> reconnect succeeds & backoff resets!
        let (resp_pkt, _) = resp
            .receive_wire(pkts2[0].as_bytes(), 32_515)
            .expect("resp accepts reconnect");
        let (_, init_ev) = init
            .receive_wire(resp_pkt.unwrap().as_bytes(), 32_520)
            .expect("init completes reconnect");
        assert!(matches!(init_ev, TunnelEvent::HandshakeEstablished { .. }));
        assert_eq!(init.state(), TunnelState::Connected);
        assert_eq!(init.epoch(), 3);
        assert_eq!(resp.epoch(), 3);
        assert_eq!(init.metrics().reconnect_attempts, 0);
        assert_eq!(init.metrics().current_backoff_ms, 0);

        // Post-reconnect traffic encrypts & authenticates under rotated epoch 3 keys!
        init.enqueue_message(TunnelChannel::RemoteWebGpu240Hz, b"post-reconnect-frame")
            .expect("enqueue after reconnect");
        let post_pkt = init.pop_next_packet(32_525).expect("pop").unwrap();
        let (_, post_ev) = resp
            .receive_wire(post_pkt.as_bytes(), 32_530)
            .expect("rx after reconnect");
        assert_eq!(
            post_ev,
            TunnelEvent::Message {
                channel: TunnelChannel::RemoteWebGpu240Hz,
                sxp_seq: 1,
                payload: b"post-reconnect-frame".to_vec(),
            }
        );
    }

    #[test]
    fn test_priority_scheduling_webgpu_240hz_preempts_bulk_clipboard() {
        let (mut tx, mut rx) = make_connected_pair();

        // Queue a 4,000-byte bulk SXCN clipboard transfer (4 fragments).
        let bulk_clipboard = vec![0x42u8; 4_000];
        let bulk_frags = tx
            .enqueue_message(TunnelChannel::ContinuitySxcn, &bulk_clipboard)
            .expect("enqueue bulk clipboard");
        assert_eq!(bulk_frags, 4);

        // Send only the first fragment of the bulk clipboard.
        let first_bulk = tx.pop_next_packet(2_000).expect("pop").expect("frag 0");
        assert_eq!(first_bulk.channel, Some(TunnelChannel::ContinuitySxcn));

        // Now a 240 Hz Remote WebGPU frame arrives while 3 bulk fragments remain queued!
        let webgpu_frame = b"WEBGPU-240HZ-FRAME-99";
        tx.enqueue_message(TunnelChannel::RemoteWebGpu240Hz, webgpu_frame)
            .expect("enqueue webgpu");

        // Next packet MUST be the 240 Hz WebGPU frame, preempting the remaining bulk clipboard!
        let next_pkt = tx.pop_next_packet(2_004).expect("pop").expect("webgpu");
        assert_eq!(next_pkt.channel, Some(TunnelChannel::RemoteWebGpu240Hz));

        // Receiver processes both: first bulk fragment buffers, then WebGPU frame delivers immediately.
        let (_, ev1) = rx.receive_wire(first_bulk.as_bytes(), 2_005).expect("rx bulk 0");
        assert!(matches!(ev1, TunnelEvent::FragmentBuffered { .. }));

        let (_, ev2) = rx.receive_wire(next_pkt.as_bytes(), 2_006).expect("rx webgpu");
        assert_eq!(
            ev2,
            TunnelEvent::Message {
                channel: TunnelChannel::RemoteWebGpu240Hz,
                sxp_seq: 1,
                payload: webgpu_frame.to_vec(),
            }
        );

        // Drain the remaining 3 bulk clipboard fragments -> clipboard completes cleanly.
        let rest = tx.drain_packets(10, 2_010).expect("drain rest");
        assert_eq!(rest.len(), 3);
        let mut last_ev = None;
        for p in &rest {
            assert_eq!(p.channel, Some(TunnelChannel::ContinuitySxcn));
            let (_, ev) = rx.receive_wire(p.as_bytes(), 2_015).expect("rx rest");
            last_ev = Some(ev);
        }
        assert_eq!(
            last_ev,
            Some(TunnelEvent::Message {
                channel: TunnelChannel::ContinuitySxcn,
                sxp_seq: 1,
                payload: bulk_clipboard,
            })
        );
    }

    #[test]
    fn test_stale_reassembly_eviction_and_bounded_capacity() {
        let mut cfg = TunnelConfig::new(TunnelRole::Responder, 0x2002, 0x1001, test_secret());
        cfg.max_reassembly_slots = 2;
        cfg.reassembly_timeout_ms = 2_000;

        let mut tx = X9WireGuardTunnel::new(
            TunnelConfig::new(TunnelRole::Initiator, 0x1001, 0x2002, test_secret()),
            1_000,
        );
        let mut rx = X9WireGuardTunnel::new(cfg, 1_000);
        tx.mark_connected_for_epoch(1, 1_000);
        rx.mark_connected_for_epoch(1, 1_000);

        // Send only 1st fragment of 3 separate multi-fragment messages.
        let mut first_frags = Vec::new();
        for n in 0..3u8 {
            tx.enqueue_message(TunnelChannel::ContinuitySxcn, &vec![n; 2_600])
                .expect("enqueue");
            let pkts = tx.drain_packets(10, 1_010 + n as u64).expect("drain");
            assert!(pkts.len() >= 2);
            first_frags.push(pkts[0].clone());
        }

        rx.receive_wire(first_frags[0].as_bytes(), 1_050).expect("slot 1");
        rx.receive_wire(first_frags[1].as_bytes(), 1_051).expect("slot 2");
        assert_eq!(rx.active_reassembly_slots(), 2);

        // 3rd concurrent incomplete message exceeds max_reassembly_slots = 2 -> bounded rejection.
        assert_eq!(
            rx.receive_wire(first_frags[2].as_bytes(), 1_052),
            Err(TunnelError::ReassemblyCapacityExceeded)
        );
        assert_eq!(rx.metrics().reassembly_drops, 1);

        // Advance time past reassembly_timeout_ms (2_000ms) -> stale slots evicted cleanly.
        let _ = rx.poll_timers(3_100).expect("evict stale");
        assert_eq!(rx.active_reassembly_slots(), 0);
        assert_eq!(rx.metrics().reassembly_drops, 3);
    }

    #[test]
    fn test_receiver_index_and_packet_length_validation() {
        let (mut tx, mut rx) = make_connected_pair();

        tx.enqueue_message(TunnelChannel::RemoteAudio, b"audio-frame")
            .expect("enqueue");
        let pkt = tx.pop_next_packet(3_000).expect("pop").unwrap();

        // Wrong receiver_index rejected before decryption
        let mut bad_idx = pkt.as_bytes().to_vec();
        bad_idx[4..8].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        assert_eq!(
            rx.receive_wire(&bad_idx, 3_005),
            Err(TunnelError::ReceiverIndexMismatch {
                expected: 0x2002,
                got: 0xDEAD_BEEF,
            })
        );

        // Truncated packet rejected
        assert_eq!(
            rx.receive_wire(&pkt.as_bytes()[..12], 3_006),
            Err(TunnelError::PacketTooShort)
        );

        // Oversized packet (> MTU 1280) rejected
        let oversized = vec![0u8; TUNNEL_MTU + 1];
        assert_eq!(
            rx.receive_wire(&oversized, 3_007),
            Err(TunnelError::PacketExceedsMtu(TUNNEL_MTU + 1))
        );

        // TunnelPacket::from_wire round-trip metadata check
        let parsed = TunnelPacket::from_wire(pkt.as_bytes().to_vec()).expect("from_wire");
        assert_eq!(parsed.kind, WireGuardPacketKind::TransportData);
        assert_eq!(parsed.receiver_index, 0x2002);
        assert_eq!(parsed.counter, pkt.counter);
    }

    #[test]
    fn test_anti_replay_window_unit_boundaries() {
        let mut w = AntiReplayWindow::new();
        assert_eq!(w.highest_counter(), None);
        assert!(w.record(0));
        assert!(!w.record(0));
        assert!(w.record(63));
        assert!(!w.record(0)); // 63 - 0 = 63, already seen
        assert!(w.record(1)); // 63 - 1 = 62, unseen -> accept
        assert!(!w.record(1));
        assert!(w.record(64)); // shifts window to [1..=64]; 0 falls out
        assert!(!w.check(0));
        assert!(!w.record(0));
        assert!(w.record(500)); // jump > 64 resets bitmap to only bit 0
        assert_eq!(w.highest_counter(), Some(500));
        assert!(w.record(437)); // 500 - 437 = 63 -> inside window
        assert!(!w.record(436)); // 500 - 436 = 64 -> outside window
    }

    #[test]
    fn test_bidirectional_directional_keys_and_wrong_secret_rejection() {
        let (mut init, mut resp) = make_connected_pair();

        // Responder -> Initiator (reverse direction uses separate r2i keys)
        resp.enqueue_message(TunnelChannel::TabTeleportSxtp, b"SXTP-from-responder")
            .expect("resp enqueue");
        let r2i = resp.pop_next_packet(4_000).expect("resp pop").unwrap();
        let (_, ev) = init
            .receive_wire(r2i.as_bytes(), 4_005)
            .expect("init rx from resp");
        assert_eq!(
            ev,
            TunnelEvent::Message {
                channel: TunnelChannel::TabTeleportSxtp,
                sxp_seq: 1,
                payload: b"SXTP-from-responder".to_vec(),
            }
        );

        // Peer with wrong shared secret cannot authenticate handshake or transport packets
        let mut wrong_secret = test_secret();
        wrong_secret[0] ^= 0xFF;
        let mut rogue = X9WireGuardTunnel::new(
            TunnelConfig::new(TunnelRole::Initiator, 0x1001, 0x2002, wrong_secret),
            4_000,
        );
        rogue.mark_connected_for_epoch(1, 4_000);
        // Advance past counter 0 (already used by HandshakeInit) so anti-replay passes
        // and AEAD tag verification rejects the wrong-secret packet.
        let _ = rogue.build_keepalive(4_005).expect("rogue ka");
        rogue
            .enqueue_message(TunnelChannel::ContinuitySxcn, b"spoofed-clipboard")
            .expect("rogue enqueue");
        let spoofed = rogue.pop_next_packet(4_010).expect("rogue pop").unwrap();
        assert_eq!(
            resp.receive_wire(spoofed.as_bytes(), 4_015),
            Err(TunnelError::AuthenticationFailed)
        );
    }
}
