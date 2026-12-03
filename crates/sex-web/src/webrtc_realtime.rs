// SPDX-License-Identifier: GPL-3.0-only
//! Real-Time WebRTC ICE/STUN, DTLS-SRTP Replay Protection, RTP/RTCP Video Packetization &
//! `RTCDataChannel` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) for Kaleidoscope.
//!
//! Designed for low-latency real-time media and data transport (Discord Voice/Video, Google Meet):
//! - **RFC 8445 ICE Agent & RFC 5389 STUN Binding Codec** ([`IceAgent`], [`IceCandidate`],
//!   [`IcePair`], [`StunMessage`]):
//!   exact RFC 8445 candidate priority and pair priority formulas, STUN magic cookie `0x2112A442`
//!   framing with IEEE 802.3 CRC-32 `FINGERPRINT` (`^ 0x5354554E`), connectivity check state
//!   machine (`Frozen -> Waiting -> InProgress -> Succeeded | Failed`), and pair nomination.
//! - **RFC 3711 SRTP Replay Window & ROC Protection** ([`SrtpSession`], [`SrtpReplayWindow`]):
//!   64-bit sliding anti-replay window with RFC 3711 Appendix A Rollover Counter (ROC) packet
//!   index estimation, SHA-256-CTR payload confidentiality, and constant-time HMAC-SHA256-80
//!   authentication rejecting duplicate, too-old, and tampered packets deterministically.
//! - **RFC 3550 / RFC 7741 / RFC 4585 RTP/RTCP Video Packetizer & Congestion Control**
//!   ([`RtpPacket`], [`Vp8RtpPacketizer`], [`Vp8FrameReassembler`], [`RtcpFeedback`],
//!   [`RembController`]):
//!   MTU-sized VP8 keyframe/interframe fragmentation with marker bit on the final packet,
//!   out-of-order reassembly across 16-bit sequence wrap-around, `NACK` list & `PLI` generation,
//!   and `REMB` bitrate adaptation.
//! - **W3C `RTCDataChannel`** ([`DataChannel`], [`ChannelReliability`]):
//!   ordered vs unordered delivery, `ReliableOrdered` / `PartialRetransmits(u16)` /
//!   `PartialLifetimeMs(u32)` retransmission and expiration drops with forward-TSN unblocking,
//!   and `bufferedAmount` / `bufferedAmountLowThreshold` backpressure events.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

// ============================================================================
// Constants
// ============================================================================

/// RFC 5389 §6 STUN magic cookie (`0x2112A442`).
pub const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;

/// RFC 5389 §15.5 STUN `FINGERPRINT` XOR constant (`"STUN"` = `0x5354554E`).
pub const STUN_FINGERPRINT_XOR: u32 = 0x5354_554E;

/// Fixed STUN message header length in bytes.
pub const STUN_HEADER_LEN: usize = 20;

/// Minimum RTP fixed header size in bytes (RFC 3550 §5.1).
pub const RTP_MIN_HEADER_LEN: usize = 12;

/// SRTP authentication tag length (HMAC-SHA256-80 = 10 bytes, RFC 3711 §5.2).
pub const SRTP_AUTH_TAG_LEN: usize = 10;

/// Default MTU for VP8 RTP packetization.
pub const DEFAULT_RTP_MTU: usize = 1200;

/// Default maximum `RTCDataChannel` send buffer size (16 MiB).
pub const DEFAULT_DC_MAX_BUFFERED: usize = 16 * 1024 * 1024;

// ============================================================================
// Pure-Rust Primitives: CRC-32 (IEEE 802.3) & SHA-256 / HMAC-SHA256
// ============================================================================

/// Compute IEEE 802.3 CRC-32 (reflected polynomial `0xEDB88320`) used by STUN `FINGERPRINT`.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

const SHA256_IV: [u32; 8] = [
    0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab,
    0x5be0_cd19,
];

fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut w = [0u32; 64];
    for (i, chunk) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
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

fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut state = SHA256_IV;
    let mut block = [0u8; 64];
    let mut block_len = 0usize;
    let mut total_bits = 0u64;

    for part in parts {
        total_bits = total_bits.wrapping_add((part.len() as u64).wrapping_mul(8));
        let mut offset = 0;
        while offset < part.len() {
            let take = (64 - block_len).min(part.len() - offset);
            block[block_len..block_len + take].copy_from_slice(&part[offset..offset + take]);
            block_len += take;
            offset += take;
            if block_len == 64 {
                sha256_compress(&mut state, &block);
                block_len = 0;
            }
        }
    }

    block[block_len] = 0x80;
    block_len += 1;
    if block_len > 56 {
        for b in &mut block[block_len..64] {
            *b = 0;
        }
        sha256_compress(&mut state, &block);
        block = [0u8; 64];
        block_len = 0;
    }
    for b in &mut block[block_len..56] {
        *b = 0;
    }
    block[56..64].copy_from_slice(&total_bits.to_be_bytes());
    sha256_compress(&mut state, &block);

    let mut out = [0u8; 32];
    for (i, word) in state.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(&[key]);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }

    let mut inner_parts: Vec<&[u8]> = Vec::with_capacity(parts.len() + 1);
    inner_parts.push(&ipad);
    for p in parts {
        inner_parts.push(p);
    }
    let inner = sha256(&inner_parts);
    sha256(&[&opad, &inner])
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ============================================================================
// 1. RFC 8445 ICE Agent & RFC 5389 STUN Binding Codec
// ============================================================================

/// Network transport address for ICE candidates and STUN `XOR-MAPPED-ADDRESS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IceIp {
    /// IPv4 address octets.
    V4([u8; 4]),
    /// IPv6 address octets.
    V6([u8; 16]),
}

impl IceIp {
    /// Returns `true` if both addresses belong to the same IP family.
    pub fn same_family(&self, other: &Self) -> bool {
        matches!(
            (self, other),
            (IceIp::V4(_), IceIp::V4(_)) | (IceIp::V6(_), IceIp::V6(_))
        )
    }
}

/// Socket endpoint (`IP` + `port`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IceAddress {
    pub ip: IceIp,
    pub port: u16,
}

impl IceAddress {
    /// Construct an IPv4 socket address.
    pub const fn v4(a: u8, b: u8, c: u8, d: u8, port: u16) -> Self {
        Self {
            ip: IceIp::V4([a, b, c, d]),
            port,
        }
    }

    /// Construct an IPv6 socket address.
    pub const fn v6(octets: [u8; 16], port: u16) -> Self {
        Self {
            ip: IceIp::V6(octets),
            port,
        }
    }
}

/// ICE candidate type per RFC 8445 §5.1.2.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IceCandidateType {
    /// Local interface address (`type_preference = 126`).
    Host,
    /// Peer-reflexive address discovered during checks (`type_preference = 110`).
    Prflx,
    /// Server-reflexive address from STUN (`type_preference = 100`).
    Srflx,
    /// Relayed address from TURN (`type_preference = 0`).
    Relay,
}

impl IceCandidateType {
    /// Recommended RFC 8445 §5.1.2.2 type preference.
    pub const fn default_type_preference(self) -> u8 {
        match self {
            Self::Host => 126,
            Self::Prflx => 110,
            Self::Srflx => 100,
            Self::Relay => 0,
        }
    }
}

/// Compute exact RFC 8445 §5.1.2.1 candidate priority:
/// `priority = (2^24) * type_preference + (2^8) * local_preference + (256 - component_id)`.
pub const fn compute_candidate_priority(
    candidate_type: IceCandidateType,
    local_preference: u16,
    component_id: u8,
) -> u32 {
    let type_pref = candidate_type.default_type_preference() as u32;
    let local_pref = local_preference as u32;
    let comp = if component_id == 0 {
        1u32
    } else {
        component_id as u32
    };
    (type_pref << 24) | (local_pref << 8) | ((256 - comp) & 0xFF)
}

/// Compute exact RFC 8445 §5.7.2 candidate pair priority:
/// `pair_priority = 2^32 * min(G, D) + 2 * max(G, D) + (G > D ? 1 : 0)`,
/// where `G` is the controlling agent's candidate priority and `D` is the controlled agent's.
pub const fn compute_pair_priority(controlling_priority: u32, controlled_priority: u32) -> u64 {
    let g = controlling_priority as u64;
    let d = controlled_priority as u64;
    let (min_gd, max_gd, tie) = if g > d {
        (d, g, 1u64)
    } else {
        (g, d, 0u64)
    };
    (min_gd << 32) + (max_gd << 1) + tie
}

/// An ICE transport candidate (RFC 8445 §5.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IceCandidate {
    /// Foundation string used to group candidates for unfreezing.
    pub foundation: String,
    /// Component ID (`1` = RTP, `2` = RTCP).
    pub component_id: u8,
    /// Candidate type (`Host`, `Srflx`, `Prflx`, `Relay`).
    pub candidate_type: IceCandidateType,
    /// Transport address.
    pub address: IceAddress,
    /// Computed or signaled RFC 8445 priority.
    pub priority: u32,
}

impl IceCandidate {
    /// Create a candidate with priority computed per RFC 8445 §5.1.2.1.
    pub fn new(
        foundation: impl Into<String>,
        component_id: u8,
        candidate_type: IceCandidateType,
        address: IceAddress,
        local_preference: u16,
    ) -> Self {
        let comp = if component_id == 0 { 1 } else { component_id };
        let priority = compute_candidate_priority(candidate_type, local_preference, comp);
        Self {
            foundation: foundation.into(),
            component_id: comp,
            candidate_type,
            address,
            priority,
        }
    }
}

/// ICE agent role (RFC 8445 §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceRole {
    Controlling,
    Controlled,
}

/// RFC 8445 §5.7.4 connectivity check state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceCheckState {
    Frozen,
    Waiting,
    InProgress,
    Succeeded,
    Failed,
}

/// Overall ICE agent connection state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IceConnectionState {
    New,
    Checking,
    Connected,
    Completed,
    Failed,
}

/// A local + remote candidate pair on the ICE checklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IcePair {
    pub local: IceCandidate,
    pub remote: IceCandidate,
    /// Pair foundation (`local.foundation + ":" + remote.foundation`).
    pub foundation: String,
    /// RFC 8445 §5.7.2 pair priority.
    pub priority: u64,
    /// Connectivity check state.
    pub state: IceCheckState,
    /// Whether this pair has been nominated for media transport.
    pub nominated: bool,
    /// Active STUN transaction ID while `InProgress`.
    pub active_tx_id: Option<[u8; 12]>,
    /// Timestamp (ms) when the current check was transmitted.
    pub last_check_ms: u64,
}

/// STUN message class (RFC 5389 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StunClass {
    Request,
    Indication,
    SuccessResponse,
    ErrorResponse,
}

/// STUN message method (12-bit, RFC 5389 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StunMethod {
    Binding,
    Other(u16),
}

impl StunMethod {
    const fn to_u16(self) -> u16 {
        match self {
            Self::Binding => 0x0001,
            Self::Other(v) => v & 0x0FFF,
        }
    }

    const fn from_u16(v: u16) -> Self {
        match v & 0x0FFF {
            0x0001 => Self::Binding,
            other => Self::Other(other),
        }
    }
}

/// Supported STUN attributes (RFC 5389 / RFC 8445).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StunAttribute {
    /// `USERNAME` (`0x0006`).
    Username(String),
    /// `ERROR-CODE` (`0x0009`).
    ErrorCode { code: u16, reason: String },
    /// `XOR-MAPPED-ADDRESS` (`0x0020`).
    XorMappedAddress(IceAddress),
    /// `PRIORITY` (`0x0024`).
    Priority(u32),
    /// `USE-CANDIDATE` (`0x0025`).
    UseCandidate,
    /// `ICE-CONTROLLED` (`0x8029`).
    IceControlled(u64),
    /// `ICE-CONTROLLING` (`0x802A`).
    IceControlling(u64),
    /// `FINGERPRINT` (`0x8028`, CRC-32 XOR `0x5354554E`).
    Fingerprint(u32),
    /// Unrecognized attribute preserved verbatim.
    Unknown { attr_type: u16, value: Vec<u8> },
}

/// Errors returned by STUN codec operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StunError {
    PacketTooShort,
    InvalidHeaderBits,
    InvalidMagicCookie,
    UnalignedLength,
    TruncatedPayload,
    InvalidAttribute,
    MissingFingerprint,
    FingerprintMismatch,
}

/// RFC 5389 STUN message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StunMessage {
    pub class: StunClass,
    pub method: StunMethod,
    pub transaction_id: [u8; 12],
    pub attributes: Vec<StunAttribute>,
}

impl StunMessage {
    /// Construct a STUN Binding Request.
    pub fn binding_request(transaction_id: [u8; 12]) -> Self {
        Self {
            class: StunClass::Request,
            method: StunMethod::Binding,
            transaction_id,
            attributes: Vec::new(),
        }
    }

    /// Construct a STUN Binding Success Response with `XOR-MAPPED-ADDRESS`.
    pub fn binding_success_response(transaction_id: [u8; 12], mapped: IceAddress) -> Self {
        Self {
            class: StunClass::SuccessResponse,
            method: StunMethod::Binding,
            transaction_id,
            attributes: vec![StunAttribute::XorMappedAddress(mapped)],
        }
    }

    /// Construct a STUN Binding Error Response.
    pub fn binding_error_response(
        transaction_id: [u8; 12],
        code: u16,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            class: StunClass::ErrorResponse,
            method: StunMethod::Binding,
            transaction_id,
            attributes: vec![StunAttribute::ErrorCode {
                code,
                reason: reason.into(),
            }],
        }
    }

    fn encode_msg_type(class: StunClass, method: StunMethod) -> u16 {
        let m = method.to_u16();
        let c: u16 = match class {
            StunClass::Request => 0b00,
            StunClass::Indication => 0b01,
            StunClass::SuccessResponse => 0b10,
            StunClass::ErrorResponse => 0b11,
        };
        let c0 = (c & 1) << 4;
        let c1 = ((c >> 1) & 1) << 8;
        let m_low = m & 0x000F;
        let m_mid = (m & 0x0070) << 1;
        let m_high = (m & 0x0F80) << 2;
        m_low | c0 | m_mid | c1 | m_high
    }

    fn decode_msg_type(raw: u16) -> (StunClass, StunMethod) {
        let c0 = (raw >> 4) & 1;
        let c1 = (raw >> 8) & 1;
        let class = match (c1 << 1) | c0 {
            0b00 => StunClass::Request,
            0b01 => StunClass::Indication,
            0b10 => StunClass::SuccessResponse,
            _ => StunClass::ErrorResponse,
        };
        let m_low = raw & 0x000F;
        let m_mid = (raw >> 1) & 0x0070;
        let m_high = (raw >> 2) & 0x0F80;
        (class, StunMethod::from_u16(m_low | m_mid | m_high))
    }

    /// Encode this STUN message and append an RFC 5389 §15.5 CRC-32 `FINGERPRINT` attribute.
    pub fn encode_with_fingerprint(&self) -> Vec<u8> {
        let mut attrs_buf = Vec::new();
        for attr in &self.attributes {
            if matches!(attr, StunAttribute::Fingerprint(_)) {
                continue;
            }
            Self::encode_attr(attr, &self.transaction_id, &mut attrs_buf);
        }

        // Message length includes the 8-byte FINGERPRINT attribute (4-byte TLV header + 4-byte CRC).
        let msg_len = (attrs_buf.len() + 8) as u16;
        let msg_type = Self::encode_msg_type(self.class, self.method);

        let mut out = Vec::with_capacity(STUN_HEADER_LEN + attrs_buf.len() + 8);
        out.extend_from_slice(&msg_type.to_be_bytes());
        out.extend_from_slice(&msg_len.to_be_bytes());
        out.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        out.extend_from_slice(&self.transaction_id);
        out.extend_from_slice(&attrs_buf);

        let fp = crc32_ieee(&out) ^ STUN_FINGERPRINT_XOR;
        out.extend_from_slice(&0x8028u16.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&fp.to_be_bytes());
        out
    }

    fn encode_attr(attr: &StunAttribute, tx_id: &[u8; 12], out: &mut Vec<u8>) {
        let (attr_type, value): (u16, Vec<u8>) = match attr {
            StunAttribute::Username(u) => (0x0006, u.as_bytes().to_vec()),
            StunAttribute::ErrorCode { code, reason } => {
                let mut v = vec![0, 0, (*code / 100) as u8 & 0x07, (*code % 100) as u8];
                v.extend_from_slice(reason.as_bytes());
                (0x0009, v)
            }
            StunAttribute::XorMappedAddress(addr) => {
                let xport = (addr.port ^ ((STUN_MAGIC_COOKIE >> 16) as u16)).to_be_bytes();
                let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
                let mut v = match addr.ip {
                    IceIp::V4(o) => vec![0, 0x01, xport[0], xport[1], o[0] ^ cookie[0], o[1] ^ cookie[1], o[2] ^ cookie[2], o[3] ^ cookie[3]],
                    IceIp::V6(o) => {
                        let mut b = vec![0, 0x02, xport[0], xport[1]];
                        for i in 0..4 { b.push(o[i] ^ cookie[i]); }
                        for i in 0..12 { b.push(o[4 + i] ^ tx_id[i]); }
                        b
                    }
                };
                v.shrink_to_fit();
                (0x0020, v)
            }
            StunAttribute::Priority(p) => (0x0024, p.to_be_bytes().to_vec()),
            StunAttribute::UseCandidate => (0x0025, Vec::new()),
            StunAttribute::IceControlled(tb) => (0x8029, tb.to_be_bytes().to_vec()),
            StunAttribute::IceControlling(tb) => (0x802A, tb.to_be_bytes().to_vec()),
            StunAttribute::Fingerprint(fp) => (0x8028, fp.to_be_bytes().to_vec()),
            StunAttribute::Unknown { attr_type, value } => (*attr_type, value.clone()),
        };
        out.extend_from_slice(&attr_type.to_be_bytes());
        out.extend_from_slice(&(value.len() as u16).to_be_bytes());
        out.extend_from_slice(&value);
        for _ in 0..((4 - (value.len() % 4)) % 4) { out.push(0); }
    }

    /// Decode a STUN message from raw bytes, verifying the magic cookie and CRC-32 `FINGERPRINT`.
    pub fn decode(bytes: &[u8], require_fingerprint: bool) -> Result<Self, StunError> {
        if bytes.len() < STUN_HEADER_LEN { return Err(StunError::PacketTooShort); }
        let raw_type = u16::from_be_bytes([bytes[0], bytes[1]]);
        if raw_type & 0xC000 != 0 { return Err(StunError::InvalidHeaderBits); }
        let msg_len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        if msg_len % 4 != 0 { return Err(StunError::UnalignedLength); }
        if u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) != STUN_MAGIC_COOKIE {
            return Err(StunError::InvalidMagicCookie);
        }
        let total_len = STUN_HEADER_LEN + msg_len;
        if bytes.len() < total_len { return Err(StunError::TruncatedPayload); }

        let mut tx_id = [0u8; 12];
        tx_id.copy_from_slice(&bytes[8..20]);
        let (class, method) = Self::decode_msg_type(raw_type);
        let (mut attributes, mut cursor, mut saw_fingerprint) = (Vec::new(), STUN_HEADER_LEN, false);

        while cursor < total_len {
            if cursor + 4 > total_len { return Err(StunError::InvalidAttribute); }
            let attr_start = cursor;
            let attr_type = u16::from_be_bytes([bytes[cursor], bytes[cursor + 1]]);
            let attr_len = u16::from_be_bytes([bytes[cursor + 2], bytes[cursor + 3]]) as usize;
            cursor += 4;
            if cursor + attr_len > total_len { return Err(StunError::InvalidAttribute); }
            let val = &bytes[cursor..cursor + attr_len];
            cursor += (attr_len + 3) & !3;
            if cursor > total_len { return Err(StunError::InvalidAttribute); }

            let attr = match attr_type {
                0x0006 => StunAttribute::Username(core::str::from_utf8(val).map_err(|_| StunError::InvalidAttribute)?.to_string()),
                0x0009 if val.len() >= 4 => StunAttribute::ErrorCode {
                    code: u16::from(val[2] & 0x07) * 100 + u16::from(val[3]),
                    reason: core::str::from_utf8(&val[4..]).map_err(|_| StunError::InvalidAttribute)?.to_string(),
                },
                0x0020 if val.len() >= 4 => {
                    let port = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
                    let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
                    match val[1] {
                        0x01 if val.len() == 8 => {
                            let mut ip = [0u8; 4];
                            for i in 0..4 { ip[i] = val[4 + i] ^ cookie[i]; }
                            StunAttribute::XorMappedAddress(IceAddress { ip: IceIp::V4(ip), port })
                        }
                        0x02 if val.len() == 20 => {
                            let mut ip = [0u8; 16];
                            for i in 0..4 { ip[i] = val[4 + i] ^ cookie[i]; }
                            for i in 0..12 { ip[4 + i] = val[8 + i] ^ tx_id[i]; }
                            StunAttribute::XorMappedAddress(IceAddress { ip: IceIp::V6(ip), port })
                        }
                        _ => return Err(StunError::InvalidAttribute),
                    }
                }
                0x0024 => StunAttribute::Priority(u32::from_be_bytes(val.try_into().map_err(|_| StunError::InvalidAttribute)?)),
                0x0025 => StunAttribute::UseCandidate,
                0x8029 => StunAttribute::IceControlled(u64::from_be_bytes(val.try_into().map_err(|_| StunError::InvalidAttribute)?)),
                0x802A => StunAttribute::IceControlling(u64::from_be_bytes(val.try_into().map_err(|_| StunError::InvalidAttribute)?)),
                0x8028 => {
                    let got = u32::from_be_bytes(val.try_into().map_err(|_| StunError::InvalidAttribute)?);
                    if got != crc32_ieee(&bytes[..attr_start]) ^ STUN_FINGERPRINT_XOR {
                        return Err(StunError::FingerprintMismatch);
                    }
                    saw_fingerprint = true;
                    StunAttribute::Fingerprint(got)
                }
                0x0009 | 0x0020 => return Err(StunError::InvalidAttribute),
                other => StunAttribute::Unknown { attr_type: other, value: val.to_vec() },
            };
            attributes.push(attr);
        }

        if require_fingerprint && !saw_fingerprint { return Err(StunError::MissingFingerprint); }
        Ok(Self { class, method, transaction_id: tx_id, attributes })
    }

    /// Returns `true` if `USE-CANDIDATE` is present in this message.
    pub fn has_use_candidate(&self) -> bool {
        self.attributes
            .iter()
            .any(|a| matches!(a, StunAttribute::UseCandidate))
    }

    /// Extracts `XOR-MAPPED-ADDRESS` if present.
    pub fn xor_mapped_address(&self) -> Option<IceAddress> {
        self.attributes.iter().find_map(|a| match a {
            StunAttribute::XorMappedAddress(addr) => Some(*addr),
            _ => None,
        })
    }
}

/// RFC 8445 ICE Agent managing candidate gathering, checklist pairing, connectivity checks,
/// and pair nomination.
#[derive(Debug, Clone)]
pub struct IceAgent {
    pub role: IceRole,
    pub tie_breaker: u64,
    pub local_ufrag: String,
    pub remote_ufrag: String,
    pub local_candidates: Vec<IceCandidate>,
    pub remote_candidates: Vec<IceCandidate>,
    pub checklist: Vec<IcePair>,
    pub nominated_pair_index: Option<usize>,
    pub state: IceConnectionState,
}

impl IceAgent {
    /// Create a new ICE agent.
    pub fn new(
        role: IceRole,
        tie_breaker: u64,
        local_ufrag: impl Into<String>,
        remote_ufrag: impl Into<String>,
    ) -> Self {
        Self {
            role,
            tie_breaker,
            local_ufrag: local_ufrag.into(),
            remote_ufrag: remote_ufrag.into(),
            local_candidates: Vec::new(),
            remote_candidates: Vec::new(),
            checklist: Vec::new(),
            nominated_pair_index: None,
            state: IceConnectionState::New,
        }
    }

    /// Add a local candidate.
    pub fn add_local_candidate(&mut self, candidate: IceCandidate) {
        self.local_candidates.push(candidate);
    }

    /// Add a remote candidate.
    pub fn add_remote_candidate(&mut self, candidate: IceCandidate) {
        self.remote_candidates.push(candidate);
    }

    /// Form the sorted RFC 8445 §5.7 checklist and unfreeze the highest-priority pair per
    /// foundation (`Frozen -> Waiting`).
    pub fn form_checklist(&mut self) {
        self.checklist.clear();
        self.nominated_pair_index = None;

        for local in &self.local_candidates {
            for remote in &self.remote_candidates {
                if local.component_id != remote.component_id {
                    continue;
                }
                if !local.address.ip.same_family(&remote.address.ip) {
                    continue;
                }
                let priority = match self.role {
                    IceRole::Controlling => compute_pair_priority(local.priority, remote.priority),
                    IceRole::Controlled => compute_pair_priority(remote.priority, local.priority),
                };
                let mut foundation =
                    String::with_capacity(local.foundation.len() + 1 + remote.foundation.len());
                foundation.push_str(&local.foundation);
                foundation.push(':');
                foundation.push_str(&remote.foundation);

                self.checklist.push(IcePair {
                    local: local.clone(),
                    remote: remote.clone(),
                    foundation,
                    priority,
                    state: IceCheckState::Frozen,
                    nominated: false,
                    active_tx_id: None,
                    last_check_ms: 0,
                });
            }
        }

        // Sort descending by RFC 8445 pair priority.
        self.checklist.sort_by(|a, b| b.priority.cmp(&a.priority));

        // RFC 8445 §5.7.4: unfreeze the highest-priority pair for each unique pair foundation.
        let mut seen_foundations: Vec<String> = Vec::new();
        for pair in &mut self.checklist {
            if !seen_foundations.iter().any(|f| f == &pair.foundation) {
                pair.state = IceCheckState::Waiting;
                seen_foundations.push(pair.foundation.clone());
            }
        }

        if !self.checklist.is_empty() {
            self.state = IceConnectionState::Checking;
        }
    }

    /// Select the next eligible candidate pair (`Waiting`, or unfreezing a `Frozen` pair if none
    /// are `Waiting`), transition it to `InProgress`, and build its STUN Binding Request.
    pub fn start_next_check(
        &mut self,
        tx_id: [u8; 12],
        now_ms: u64,
        use_candidate: bool,
    ) -> Option<(usize, Vec<u8>)> {
        let idx = self
            .checklist
            .iter()
            .position(|p| p.state == IceCheckState::Waiting)
            .or_else(|| {
                self.checklist
                    .iter()
                    .position(|p| p.state == IceCheckState::Frozen)
            })?;

        let local_priority = self.checklist[idx].local.priority;
        self.checklist[idx].state = IceCheckState::InProgress;
        self.checklist[idx].active_tx_id = Some(tx_id);
        self.checklist[idx].last_check_ms = now_ms;

        let mut username =
            String::with_capacity(self.remote_ufrag.len() + 1 + self.local_ufrag.len());
        username.push_str(&self.remote_ufrag);
        username.push(':');
        username.push_str(&self.local_ufrag);

        let mut msg = StunMessage::binding_request(tx_id);
        msg.attributes.push(StunAttribute::Username(username));
        msg.attributes
            .push(StunAttribute::Priority(local_priority));
        match self.role {
            IceRole::Controlling => {
                msg.attributes
                    .push(StunAttribute::IceControlling(self.tie_breaker));
                if use_candidate {
                    msg.attributes.push(StunAttribute::UseCandidate);
                }
            }
            IceRole::Controlled => {
                msg.attributes
                    .push(StunAttribute::IceControlled(self.tie_breaker));
            }
        }

        Some((idx, msg.encode_with_fingerprint()))
    }

    /// Process a STUN response for an `InProgress` connectivity check.
    /// Returns the index of the updated checklist pair on success.
    pub fn handle_stun_response(&mut self, raw: &[u8]) -> Result<Option<usize>, StunError> {
        let msg = StunMessage::decode(raw, true)?;
        let idx = match self
            .checklist
            .iter()
            .position(|p| p.state == IceCheckState::InProgress && p.active_tx_id == Some(msg.transaction_id))
        {
            Some(i) => i,
            None => return Ok(None),
        };

        self.checklist[idx].active_tx_id = None;

        match msg.class {
            StunClass::SuccessResponse => {
                self.checklist[idx].state = IceCheckState::Succeeded;
                let foundation = self.checklist[idx].foundation.clone();
                // Unfreeze other Frozen pairs sharing the same foundation.
                for pair in &mut self.checklist {
                    if pair.state == IceCheckState::Frozen && pair.foundation == foundation {
                        pair.state = IceCheckState::Waiting;
                    }
                }
                if self.state == IceConnectionState::Checking {
                    self.state = IceConnectionState::Connected;
                }
            }
            StunClass::ErrorResponse => {
                self.checklist[idx].state = IceCheckState::Failed;
                self.update_failed_state();
            }
            _ => {}
        }

        Ok(Some(idx))
    }

    /// Mark any `InProgress` checks that have exceeded `timeout_ms` as `Failed`.
    pub fn expire_in_progress(&mut self, now_ms: u64, timeout_ms: u64) -> usize {
        let mut expired = 0;
        for pair in &mut self.checklist {
            if pair.state == IceCheckState::InProgress
                && now_ms.saturating_sub(pair.last_check_ms) >= timeout_ms
            {
                pair.state = IceCheckState::Failed;
                pair.active_tx_id = None;
                expired += 1;
            }
        }
        if expired > 0 {
            self.update_failed_state();
        }
        expired
    }

    fn update_failed_state(&mut self) {
        if self.nominated_pair_index.is_none()
            && !self.checklist.is_empty()
            && self
                .checklist
                .iter()
                .all(|p| p.state == IceCheckState::Failed)
        {
            self.state = IceConnectionState::Failed;
        }
    }

    /// Nominate the highest-priority `Succeeded` pair (controlling agent) and produce a
    /// `USE-CANDIDATE` STUN Binding Request.
    pub fn nominate_best_pair(&mut self, tx_id: [u8; 12]) -> Option<(usize, Vec<u8>)> {
        if self.role != IceRole::Controlling {
            return None;
        }
        let idx = self
            .checklist
            .iter()
            .position(|p| p.state == IceCheckState::Succeeded)?;

        for pair in &mut self.checklist {
            pair.nominated = false;
        }
        self.checklist[idx].nominated = true;
        self.nominated_pair_index = Some(idx);
        self.state = IceConnectionState::Completed;

        let mut msg = StunMessage::binding_request(tx_id);
        msg.attributes
            .push(StunAttribute::Priority(self.checklist[idx].local.priority));
        msg.attributes
            .push(StunAttribute::IceControlling(self.tie_breaker));
        msg.attributes.push(StunAttribute::UseCandidate);
        Some((idx, msg.encode_with_fingerprint()))
    }

    /// Controlled agent: accept nomination when a peer sends a STUN Binding Request with
    /// `USE-CANDIDATE` from `remote_addr`.
    pub fn handle_incoming_check(
        &mut self,
        raw: &[u8],
        remote_addr: IceAddress,
    ) -> Result<Vec<u8>, StunError> {
        let msg = StunMessage::decode(raw, true)?;
        if msg.class == StunClass::Request && msg.method == StunMethod::Binding {
            if self.role == IceRole::Controlled && msg.has_use_candidate() {
                if let Some(idx) = self
                    .checklist
                    .iter()
                    .position(|p| p.remote.address == remote_addr && p.state == IceCheckState::Succeeded)
                {
                    self.checklist[idx].nominated = true;
                    self.nominated_pair_index = Some(idx);
                    self.state = IceConnectionState::Completed;
                }
            }
            let resp = StunMessage::binding_success_response(msg.transaction_id, remote_addr);
            return Ok(resp.encode_with_fingerprint());
        }
        Ok(Vec::new())
    }

    /// Return the currently nominated pair, if any.
    pub fn nominated_pair(&self) -> Option<&IcePair> {
        self.nominated_pair_index
            .and_then(|idx| self.checklist.get(idx))
    }
}

// ============================================================================
// 2. RFC 3550 RTP Packet Framing
// ============================================================================

/// Errors returned by RTP encoding/decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RtpError {
    PacketTooShort,
    UnsupportedVersion(u8),
    TruncatedHeader,
    InvalidPadding,
}

/// RFC 3550 RTP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket {
    pub version: u8,
    pub padding: bool,
    pub extension: bool,
    pub marker: bool,
    pub payload_type: u8,
    pub sequence_number: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub csrc: Vec<u32>,
    pub payload: Vec<u8>,
}

impl RtpPacket {
    /// Create a standard RTPv2 packet.
    pub fn new(
        payload_type: u8,
        sequence_number: u16,
        timestamp: u32,
        ssrc: u32,
        marker: bool,
        payload: Vec<u8>,
    ) -> Self {
        Self {
            version: 2,
            padding: false,
            extension: false,
            marker,
            payload_type: payload_type & 0x7F,
            sequence_number,
            timestamp,
            ssrc,
            csrc: Vec::new(),
            payload,
        }
    }

    /// Serialize RTP header only (used by SRTP).
    pub fn encode_header(&self) -> Vec<u8> {
        let cc = (self.csrc.len().min(15)) as u8;
        let b0 = ((self.version & 0x03) << 6)
            | (u8::from(self.padding) << 5)
            | (u8::from(self.extension) << 4)
            | cc;
        let b1 = (u8::from(self.marker) << 7) | (self.payload_type & 0x7F);

        let mut out = Vec::with_capacity(RTP_MIN_HEADER_LEN + (cc as usize) * 4);
        out.push(b0);
        out.push(b1);
        out.extend_from_slice(&self.sequence_number.to_be_bytes());
        out.extend_from_slice(&self.timestamp.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        for &c in self.csrc.iter().take(15) {
            out.extend_from_slice(&c.to_be_bytes());
        }
        out
    }

    /// Serialize full RTP packet (header + payload).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.encode_header();
        out.extend_from_slice(&self.payload);
        out
    }

    /// Parse an RTP packet from wire bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, RtpError> {
        if bytes.len() < RTP_MIN_HEADER_LEN {
            return Err(RtpError::PacketTooShort);
        }
        let version = bytes[0] >> 6;
        if version != 2 {
            return Err(RtpError::UnsupportedVersion(version));
        }
        let padding = (bytes[0] & 0x20) != 0;
        let extension = (bytes[0] & 0x10) != 0;
        let cc = (bytes[0] & 0x0F) as usize;
        let marker = (bytes[1] & 0x80) != 0;
        let payload_type = bytes[1] & 0x7F;
        let sequence_number = u16::from_be_bytes([bytes[2], bytes[3]]);
        let timestamp = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let ssrc = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);

        let mut offset = RTP_MIN_HEADER_LEN;
        if bytes.len() < offset + cc * 4 {
            return Err(RtpError::TruncatedHeader);
        }
        let mut csrc = Vec::with_capacity(cc);
        for _ in 0..cc {
            csrc.push(u32::from_be_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]));
            offset += 4;
        }

        if extension {
            if bytes.len() < offset + 4 {
                return Err(RtpError::TruncatedHeader);
            }
            let ext_words = u16::from_be_bytes([bytes[offset + 2], bytes[offset + 3]]) as usize;
            offset += 4 + ext_words * 4;
            if bytes.len() < offset {
                return Err(RtpError::TruncatedHeader);
            }
        }

        let mut payload_end = bytes.len();
        if padding {
            if payload_end <= offset {
                return Err(RtpError::InvalidPadding);
            }
            let pad_len = bytes[payload_end - 1] as usize;
            if pad_len == 0 || payload_end - offset < pad_len {
                return Err(RtpError::InvalidPadding);
            }
            payload_end -= pad_len;
        }

        Ok(Self {
            version,
            padding,
            extension,
            marker,
            payload_type,
            sequence_number,
            timestamp,
            ssrc,
            csrc,
            payload: bytes[offset..payload_end].to_vec(),
        })
    }
}

// ============================================================================
// 3. RFC 3711 SRTP Replay Window & ROC Protection
// ============================================================================

/// Errors returned by SRTP protection / unprotection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrtpError {
    PacketTooShort,
    InvalidRtp(RtpError),
    ReplayDuplicate,
    ReplayTooOld,
    AuthenticationFailed,
}

/// RFC 3711 §3.3.2 64-bit sliding anti-replay window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SrtpReplayWindow {
    initialized: bool,
    highest_index: u64,
    bitmap: u64,
}

impl Default for SrtpReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl SrtpReplayWindow {
    /// Create an empty 64-bit replay window.
    pub const fn new() -> Self {
        Self {
            initialized: false,
            highest_index: 0,
            bitmap: 0,
        }
    }

    /// Highest accepted 48-bit SRTP packet index, if any.
    pub const fn highest_index(&self) -> Option<u64> {
        if self.initialized {
            Some(self.highest_index)
        } else {
            None
        }
    }

    /// Check whether `index` is acceptable (neither a duplicate nor older than the 64-packet
    /// sliding window) without mutating state.
    pub fn check(&self, index: u64) -> Result<(), SrtpError> {
        if !self.initialized {
            return Ok(());
        }
        if index > self.highest_index {
            return Ok(());
        }
        let delta = self.highest_index - index;
        if delta >= 64 {
            return Err(SrtpError::ReplayTooOld);
        }
        if (self.bitmap >> delta) & 1 != 0 {
            return Err(SrtpError::ReplayDuplicate);
        }
        Ok(())
    }

    /// Commit `index` into the replay window after authentication succeeds.
    pub fn accept(&mut self, index: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest_index = index;
            self.bitmap = 1;
            return;
        }
        if index > self.highest_index {
            let shift = index - self.highest_index;
            if shift >= 64 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << shift) | 1;
            }
            self.highest_index = index;
        } else {
            let delta = self.highest_index - index;
            if delta < 64 {
                self.bitmap |= 1u64 << delta;
            }
        }
    }
}

/// RFC 3711 DTLS-SRTP session with Rollover Counter (ROC) estimation, 64-bit anti-replay
/// protection, SHA-256-CTR payload encryption, and constant-time HMAC-SHA256-80 authentication.
#[derive(Debug, Clone)]
pub struct SrtpSession {
    enc_key: [u8; 32],
    auth_key: [u8; 32],
    salt: [u8; 14],
    // Sender state
    send_initialized: bool,
    send_last_seq: u16,
    send_roc: u32,
    // Receiver state (RFC 3711 §3.3.1 & Appendix A)
    recv_initialized: bool,
    recv_s_l: u16,
    recv_roc: u32,
    replay_window: SrtpReplayWindow,
}

impl SrtpSession {
    /// Derive SRTP encryption & authentication session keys from a DTLS-exported master key
    /// and master salt.
    pub fn new(master_key: &[u8; 16], master_salt: &[u8; 14]) -> Self {
        let enc_key = sha256(&[b"SRTP-ENC", master_key, master_salt]);
        let auth_key = sha256(&[b"SRTP-AUTH", master_key, master_salt]);
        Self {
            enc_key,
            auth_key,
            salt: *master_salt,
            send_initialized: false,
            send_last_seq: 0,
            send_roc: 0,
            recv_initialized: false,
            recv_s_l: 0,
            recv_roc: 0,
            replay_window: SrtpReplayWindow::new(),
        }
    }

    /// Current receiver Rollover Counter (ROC).
    pub const fn recv_roc(&self) -> u32 {
        self.recv_roc
    }

    /// Current sender Rollover Counter (ROC).
    pub const fn send_roc(&self) -> u32 {
        self.send_roc
    }

    /// Current receiver highest sequence number `s_l`.
    pub const fn recv_s_l(&self) -> u16 {
        self.recv_s_l
    }

    /// Read-only access to the receiver replay window.
    pub const fn replay_window(&self) -> &SrtpReplayWindow {
        &self.replay_window
    }

    /// Estimate `(v, packet_index)` for an incoming 16-bit RTP `seq` per RFC 3711 Appendix A.
    pub fn estimate_index(&self, seq: u16) -> Result<(u32, u64), SrtpError> {
        if !self.recv_initialized {
            let index = (u64::from(self.recv_roc) << 16) | u64::from(seq);
            return Ok((self.recv_roc, index));
        }

        let s_l = self.recv_s_l;
        let v = if s_l < 32_768 {
            if seq > s_l && (seq - s_l) > 32_768 {
                // Packet from previous ROC.
                self.recv_roc.checked_sub(1).ok_or(SrtpError::ReplayTooOld)?
            } else {
                self.recv_roc
            }
        } else if s_l > seq && (s_l - seq) > 32_768 {
            // Sequence number wrapped around into next ROC.
            self.recv_roc.wrapping_add(1)
        } else {
            self.recv_roc
        };

        let index = (u64::from(v) << 16) | u64::from(seq);
        Ok((v, index))
    }

    fn apply_keystream(&self, ssrc: u32, index: u64, data: &mut [u8]) {
        let ssrc_be = ssrc.to_be_bytes();
        let idx_be = index.to_be_bytes();
        let mut block_counter: u32 = 0;
        let mut offset = 0;

        while offset < data.len() {
            let ctr_be = block_counter.to_be_bytes();
            let ks = sha256(&[&self.enc_key, &self.salt, &ssrc_be, &idx_be, &ctr_be]);
            let take = (data.len() - offset).min(32);
            for i in 0..take {
                data[offset + i] ^= ks[i];
            }
            offset += take;
            block_counter = block_counter.wrapping_add(1);
        }
    }

    fn compute_auth_tag(&self, auth_portion: &[u8], roc: u32) -> [u8; SRTP_AUTH_TAG_LEN] {
        let roc_be = roc.to_be_bytes();
        let full = hmac_sha256(&self.auth_key, &[auth_portion, &roc_be]);
        let mut tag = [0u8; SRTP_AUTH_TAG_LEN];
        tag.copy_from_slice(&full[..SRTP_AUTH_TAG_LEN]);
        tag
    }

    /// Protect (encrypt + authenticate) an outgoing RTP packet into an SRTP packet.
    pub fn protect(&mut self, packet: &RtpPacket) -> Vec<u8> {
        let seq = packet.sequence_number;
        let v = if !self.send_initialized {
            self.send_initialized = true;
            self.send_last_seq = seq;
            self.send_roc
        } else if self.send_last_seq >= 32_768 && seq < self.send_last_seq && (self.send_last_seq - seq) > 32_768 {
            self.send_roc = self.send_roc.wrapping_add(1);
            self.send_last_seq = seq;
            self.send_roc
        } else if self.send_last_seq < 32_768 && seq > self.send_last_seq && (seq - self.send_last_seq) > 32_768 {
            // Out-of-order send from previous ROC.
            self.send_roc.saturating_sub(1)
        } else {
            if seq > self.send_last_seq {
                self.send_last_seq = seq;
            }
            self.send_roc
        };

        let index = (u64::from(v) << 16) | u64::from(seq);
        let header = packet.encode_header();
        let mut encrypted_payload = packet.payload.clone();
        self.apply_keystream(packet.ssrc, index, &mut encrypted_payload);

        let mut out = Vec::with_capacity(header.len() + encrypted_payload.len() + SRTP_AUTH_TAG_LEN);
        out.extend_from_slice(&header);
        out.extend_from_slice(&encrypted_payload);

        let tag = self.compute_auth_tag(&out, v);
        out.extend_from_slice(&tag);
        out
    }

    /// Unprotect (anti-replay check, authenticate, decrypt, and update ROC/window) an incoming
    /// SRTP packet. Returns `(RtpPacket, packet_index)`.
    pub fn unprotect(&mut self, raw: &[u8]) -> Result<(RtpPacket, u64), SrtpError> {
        if raw.len() < RTP_MIN_HEADER_LEN + SRTP_AUTH_TAG_LEN {
            return Err(SrtpError::PacketTooShort);
        }
        let auth_portion_len = raw.len() - SRTP_AUTH_TAG_LEN;
        let auth_portion = &raw[..auth_portion_len];
        let recv_tag = &raw[auth_portion_len..];

        let mut rtp = RtpPacket::decode(auth_portion).map_err(SrtpError::InvalidRtp)?;
        let (v, index) = self.estimate_index(rtp.sequence_number)?;

        // 1. Deterministic replay check BEFORE authentication / decryption.
        self.replay_window.check(index)?;

        // 2. Constant-time authentication check BEFORE mutating ROC or replay window.
        let expected_tag = self.compute_auth_tag(auth_portion, v);
        if !constant_time_eq(recv_tag, &expected_tag) {
            return Err(SrtpError::AuthenticationFailed);
        }

        // 3. Decrypt payload.
        self.apply_keystream(rtp.ssrc, index, &mut rtp.payload);

        // 4. Commit replay window and update (ROC, s_l) per RFC 3711 Appendix A.
        self.replay_window.accept(index);
        if !self.recv_initialized {
            self.recv_initialized = true;
            self.recv_roc = v;
            self.recv_s_l = rtp.sequence_number;
        } else {
            let current_top = (u64::from(self.recv_roc) << 16) | u64::from(self.recv_s_l);
            if index > current_top {
                self.recv_roc = v;
                self.recv_s_l = rtp.sequence_number;
            }
        }

        Ok((rtp, index))
    }
}

// ============================================================================
// 4. RTP/RTCP Video Packetizer (VP8), Out-of-Order Reassembly, NACK/PLI & REMB
// ============================================================================

/// Compare two 16-bit wrapping RTP sequence numbers (RFC 1982 serial arithmetic).
pub fn rtp_seq_cmp(a: u16, b: u16) -> Ordering {
    if a == b {
        Ordering::Equal
    } else if b.wrapping_sub(a) < 32_768 {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

/// VP8 RTP payload descriptor (RFC 7741 §4.2, 4-byte form with 15-bit PictureID).
///
/// Layout:
/// - Byte 0: `X(1)=1 | R=0 | N | S | R=0 | PID(3)=0`
/// - Byte 1: `I(1)=1 | L=0 | T=0 | K=0 | RSV=0`
/// - Bytes 2..4: `M(1)=1 | PictureID(15)`
pub const VP8_DESCRIPTOR_LEN: usize = 4;

/// RFC 7741 VP8 RTP video packetizer.
#[derive(Debug, Clone)]
pub struct Vp8RtpPacketizer {
    pub ssrc: u32,
    pub payload_type: u8,
    pub mtu: usize,
    next_seq: u16,
    next_picture_id: u16,
}

impl Vp8RtpPacketizer {
    /// Create a VP8 RTP packetizer with the specified SSRC, payload type, and MTU.
    pub fn new(ssrc: u32, payload_type: u8, mtu: usize, initial_seq: u16) -> Self {
        Self {
            ssrc,
            payload_type: payload_type & 0x7F,
            mtu: mtu.max(RTP_MIN_HEADER_LEN + VP8_DESCRIPTOR_LEN + 1),
            next_seq: initial_seq,
            next_picture_id: 0,
        }
    }

    /// Fragment a video frame into MTU-sized RTP packets with `S=1` on the first packet and
    /// `marker=true` exclusively on the final packet.
    pub fn packetize_frame(
        &mut self,
        frame_data: &[u8],
        timestamp: u32,
        is_keyframe: bool,
    ) -> Vec<RtpPacket> {
        let max_chunk = self
            .mtu
            .saturating_sub(RTP_MIN_HEADER_LEN + VP8_DESCRIPTOR_LEN)
            .max(1);
        let pic_id = self.next_picture_id & 0x7FFF;
        self.next_picture_id = self.next_picture_id.wrapping_add(1) & 0x7FFF;

        let chunks: Vec<&[u8]> = if frame_data.is_empty() {
            vec![&[][..]]
        } else {
            frame_data.chunks(max_chunk).collect()
        };
        let total = chunks.len();
        let mut packets = Vec::with_capacity(total);

        for (i, chunk) in chunks.into_iter().enumerate() {
            let is_first = i == 0;
            let is_last = i + 1 == total;
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);

            // Byte 0: X=1 (0x80), N=!is_keyframe (0x20), S=is_first (0x10)
            let b0 = 0x80u8
                | if !is_keyframe { 0x20 } else { 0x00 }
                | if is_first { 0x10 } else { 0x00 };
            // Byte 1: I=1 (0x80)
            let b1 = 0x80u8;
            // Bytes 2..4: M=1 (0x8000) | 15-bit PictureID
            let pid_field = 0x8000u16 | pic_id;
            let pid_bytes = pid_field.to_be_bytes();

            let mut payload = Vec::with_capacity(VP8_DESCRIPTOR_LEN + chunk.len());
            payload.push(b0);
            payload.push(b1);
            payload.push(pid_bytes[0]);
            payload.push(pid_bytes[1]);
            payload.extend_from_slice(chunk);

            packets.push(RtpPacket::new(
                self.payload_type,
                seq,
                timestamp,
                self.ssrc,
                is_last,
                payload,
            ));
        }

        packets
    }
}

/// A reassembled VP8 video frame emitted by [`Vp8FrameReassembler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassembledFrame {
    pub timestamp: u32,
    pub picture_id: u16,
    pub is_keyframe: bool,
    pub data: Vec<u8>,
}

/// RTCP transport-layer / payload-specific feedback messages (RFC 4585 & REMB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtcpFeedback {
    /// Generic NACK (RFC 4585 §6.2.1): list of missing 16-bit RTP sequence numbers.
    Nack {
        sender_ssrc: u32,
        media_ssrc: u32,
        lost_seqs: Vec<u16>,
    },
    /// Picture Loss Indication (RFC 4585 §6.3.1): request an immediate keyframe.
    Pli {
        sender_ssrc: u32,
        media_ssrc: u32,
    },
    /// Receiver Estimated Maximum Bitrate (`draft-alvestrand-rmcat-remb`).
    Remb {
        sender_ssrc: u32,
        ssrcs: Vec<u32>,
        bitrate_bps: u64,
    },
}

impl RtcpFeedback {
    /// Encode `RtcpFeedback` into RFC 4585 / REMB wire bytes.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Nack { sender_ssrc, media_ssrc, lost_seqs } => {
                let mut sorted = lost_seqs.clone();
                sorted.sort_by(|a, b| rtp_seq_cmp(*a, *b));
                sorted.dedup();
                let mut fcis: Vec<(u16, u16)> = Vec::new();
                let mut i = 0;
                while i < sorted.len() {
                    let pid = sorted[i];
                    let mut blp = 0u16;
                    i += 1;
                    while i < sorted.len() {
                        let diff = sorted[i].wrapping_sub(pid);
                        if (1..=16).contains(&diff) { blp |= 1u16 << (diff - 1); i += 1; } else { break; }
                    }
                    fcis.push((pid, blp));
                }
                let mut out = Vec::with_capacity(12 + fcis.len() * 4);
                out.extend_from_slice(&[(2 << 6) | 1, 205]);
                out.extend_from_slice(&((2 + fcis.len()) as u16).to_be_bytes());
                out.extend_from_slice(&sender_ssrc.to_be_bytes());
                out.extend_from_slice(&media_ssrc.to_be_bytes());
                for (pid, blp) in fcis {
                    out.extend_from_slice(&pid.to_be_bytes());
                    out.extend_from_slice(&blp.to_be_bytes());
                }
                out
            }
            Self::Pli { sender_ssrc, media_ssrc } => {
                let mut out = Vec::with_capacity(12);
                out.extend_from_slice(&[(2 << 6) | 1, 206, 0, 2]);
                out.extend_from_slice(&sender_ssrc.to_be_bytes());
                out.extend_from_slice(&media_ssrc.to_be_bytes());
                out
            }
            Self::Remb { sender_ssrc, ssrcs, bitrate_bps } => {
                let (mut mantissa, mut exp) = (*bitrate_bps, 0u8);
                while mantissa > 0x3_FFFF && exp < 63 { mantissa >>= 1; exp += 1; }
                let m32 = (mantissa as u32) & 0x3_FFFF;
                let n = ssrcs.len().min(255) as u8;
                let mut out = Vec::with_capacity(20 + (n as usize) * 4);
                out.extend_from_slice(&[(2 << 6) | 15, 206]);
                out.extend_from_slice(&((4 + n as usize) as u16).to_be_bytes());
                out.extend_from_slice(&sender_ssrc.to_be_bytes());
                out.extend_from_slice(&0u32.to_be_bytes());
                out.extend_from_slice(b"REMB");
                out.extend_from_slice(&[n, (exp << 2) | ((m32 >> 16) as u8 & 0x03), ((m32 >> 8) & 0xFF) as u8, (m32 & 0xFF) as u8]);
                for &s in ssrcs.iter().take(255) { out.extend_from_slice(&s.to_be_bytes()); }
                out
            }
        }
    }

    /// Decode an RTCP `NACK`, `PLI`, or `REMB` feedback packet.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 12 || (bytes[0] >> 6) != 2 { return None; }
        let (fmt, pt) = (bytes[0] & 0x1F, bytes[1]);
        let sender_ssrc = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let media_ssrc = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        match (pt, fmt) {
            (205, 1) => {
                let (mut lost_seqs, mut off) = (Vec::new(), 12);
                while off + 4 <= bytes.len() {
                    let pid = u16::from_be_bytes([bytes[off], bytes[off + 1]]);
                    let blp = u16::from_be_bytes([bytes[off + 2], bytes[off + 3]]);
                    lost_seqs.push(pid);
                    for bit in 0..16u16 {
                        if (blp >> bit) & 1 != 0 { lost_seqs.push(pid.wrapping_add(bit + 1)); }
                    }
                    off += 4;
                }
                Some(Self::Nack { sender_ssrc, media_ssrc, lost_seqs })
            }
            (206, 1) => Some(Self::Pli { sender_ssrc, media_ssrc }),
            (206, 15) => {
                if bytes.len() < 20 || &bytes[12..16] != b"REMB" { return None; }
                let num_ssrcs = bytes[16] as usize;
                if bytes.len() < 20 + num_ssrcs * 4 { return None; }
                let exp = bytes[17] >> 2;
                let mantissa = (u64::from(bytes[17] & 0x03) << 16) | (u64::from(bytes[18]) << 8) | u64::from(bytes[19]);
                let bitrate_bps = mantissa.checked_shl(u32::from(exp))?;
                let mut ssrcs = Vec::with_capacity(num_ssrcs);
                for i in 0..num_ssrcs {
                    let o = 20 + i * 4;
                    ssrcs.push(u32::from_be_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]));
                }
                Some(Self::Remb { sender_ssrc, ssrcs, bitrate_bps })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct BufferedVp8Packet {
    seq: u16,
    timestamp: u32,
    picture_id: u16,
    is_start: bool,
    is_end: bool,
    is_keyframe: bool,
    data: Vec<u8>,
}

/// Out-of-order VP8 frame reassembler with missing-sequence NACK tracking and PLI trigger.
#[derive(Debug, Clone)]
pub struct Vp8FrameReassembler {
    sender_ssrc: u32,
    media_ssrc: u32,
    initialized: bool,
    highest_seq: u16,
    packets: BTreeMap<u16, BufferedVp8Packet>,
    missing_seqs: BTreeMap<u16, u8>,
    keyframe_loss_detected: bool,
}

impl Vp8FrameReassembler {
    /// Create a VP8 frame reassembler for the given SSRCs.
    pub fn new(sender_ssrc: u32, media_ssrc: u32) -> Self {
        Self {
            sender_ssrc,
            media_ssrc,
            initialized: false,
            highest_seq: 0,
            packets: BTreeMap::new(),
            missing_seqs: BTreeMap::new(),
            keyframe_loss_detected: false,
        }
    }

    /// Push an incoming RTP packet (may arrive out of order). Returns a [`ReassembledFrame`]
    /// as soon as all packets of that frame are present without sequence gaps.
    pub fn push_packet(&mut self, pkt: &RtpPacket) -> Option<ReassembledFrame> {
        if pkt.payload.len() < VP8_DESCRIPTOR_LEN {
            return None;
        }
        let b0 = pkt.payload[0];
        let is_start = (b0 & 0x10) != 0;
        let is_keyframe = (b0 & 0x20) == 0;
        let pic_id = u16::from_be_bytes([pkt.payload[2], pkt.payload[3]]) & 0x7FFF;
        let seq = pkt.sequence_number;

        // Track sequence gaps for NACK generation.
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
        } else {
            match rtp_seq_cmp(seq, self.highest_seq) {
                Ordering::Greater => {
                    let mut s = self.highest_seq.wrapping_add(1);
                    while s != seq {
                        self.missing_seqs.entry(s).or_insert(0);
                        s = s.wrapping_add(1);
                    }
                    self.highest_seq = seq;
                }
                Ordering::Less => {
                    self.missing_seqs.remove(&seq);
                }
                Ordering::Equal => {}
            }
        }

        let buffered = BufferedVp8Packet {
            seq,
            timestamp: pkt.timestamp,
            picture_id: pic_id,
            is_start,
            is_end: pkt.marker,
            is_keyframe,
            data: pkt.payload[VP8_DESCRIPTOR_LEN..].to_vec(),
        };

        // If a continuation/end packet of a keyframe arrives while earlier seqs are missing,
        // flag potential keyframe loss so PLI can be requested if NACK fails.
        if is_keyframe && !self.missing_seqs.is_empty() {
            self.keyframe_loss_detected = true;
        }

        let target_ts = buffered.timestamp;
        self.packets.insert(seq, buffered);

        self.try_assemble_frame(target_ts)
    }

    fn try_assemble_frame(&mut self, timestamp: u32) -> Option<ReassembledFrame> {
        // Find start packet (is_start == true) and end packet (is_end == true) for timestamp.
        let mut start_seq = None;
        let mut end_seq = None;
        for pkt in self.packets.values() {
            if pkt.timestamp == timestamp {
                if pkt.is_start {
                    start_seq = Some(pkt.seq);
                }
                if pkt.is_end {
                    end_seq = Some(pkt.seq);
                }
            }
        }
        let (start, end) = (start_seq?, end_seq?);
        if rtp_seq_cmp(start, end) == Ordering::Greater {
            return None;
        }

        // Verify every sequence number from start..=end is present contiguously.
        let mut seqs = Vec::new();
        let mut cur = start;
        loop {
            let p = self.packets.get(&cur)?;
            if p.timestamp != timestamp {
                return None;
            }
            seqs.push(cur);
            if cur == end {
                break;
            }
            cur = cur.wrapping_add(1);
        }

        // Assemble payload in exact sequence order and remove consumed packets.
        let first = self.packets.get(&start)?;
        let picture_id = first.picture_id;
        let is_keyframe = first.is_keyframe;
        let mut data = Vec::new();
        for s in seqs {
            if let Some(p) = self.packets.remove(&s) {
                data.extend_from_slice(&p.data);
            }
        }
        if is_keyframe {
            self.keyframe_loss_detected = false;
        }

        Some(ReassembledFrame {
            timestamp,
            picture_id,
            is_keyframe,
            data,
        })
    }

    /// Generate a `NACK` feedback packet listing all currently missing RTP sequence numbers.
    pub fn generate_nack(&mut self) -> Option<RtcpFeedback> {
        if self.missing_seqs.is_empty() {
            return None;
        }
        let mut lost: Vec<u16> = self.missing_seqs.keys().copied().collect();
        lost.sort_by(|a, b| rtp_seq_cmp(*a, *b));
        for count in self.missing_seqs.values_mut() {
            *count = count.saturating_add(1);
        }
        Some(RtcpFeedback::Nack {
            sender_ssrc: self.sender_ssrc,
            media_ssrc: self.media_ssrc,
            lost_seqs: lost,
        })
    }

    /// Generate a `PLI` (Picture Loss Indication) if a keyframe packet was lost or an
    /// unrecoverable gap exceeded `max_nack_retries`.
    pub fn generate_pli_if_needed(&mut self, max_nack_retries: u8) -> Option<RtcpFeedback> {
        let retries_exceeded = self
            .missing_seqs
            .values()
            .any(|&retries| retries >= max_nack_retries);
        if self.keyframe_loss_detected || retries_exceeded {
            self.keyframe_loss_detected = false;
            Some(RtcpFeedback::Pli {
                sender_ssrc: self.sender_ssrc,
                media_ssrc: self.media_ssrc,
            })
        } else {
            None
        }
    }

    /// Current list of missing sequence numbers.
    pub fn missing_sequences(&self) -> Vec<u16> {
        let mut lost: Vec<u16> = self.missing_seqs.keys().copied().collect();
        lost.sort_by(|a, b| rtp_seq_cmp(*a, *b));
        lost
    }
}

/// REMB-driven video bitrate congestion controller.
#[derive(Debug, Clone)]
pub struct RembController {
    min_bitrate_bps: u64,
    max_bitrate_bps: u64,
    target_bitrate_bps: u64,
}

impl RembController {
    /// Create a REMB congestion controller with `[min_bps, max_bps]` bounds and initial rate.
    pub fn new(min_bps: u64, max_bps: u64, initial_bps: u64) -> Self {
        let clamped_max = max_bps.max(min_bps);
        let target = initial_bps.clamp(min_bps, clamped_max);
        Self {
            min_bitrate_bps: min_bps,
            max_bitrate_bps: clamped_max,
            target_bitrate_bps: target,
        }
    }

    /// Current target send bitrate in bits per second.
    pub const fn target_bitrate_bps(&self) -> u64 {
        self.target_bitrate_bps
    }

    /// Update target bitrate based on RTCP loss fraction (`0..=255`, where `255` = 100% loss)
    /// and an optional incoming peer `REMB` estimate.
    ///
    /// - High loss (> 10%, `loss_q8 > 25`): multiplicative decrease `target * (1 - 0.5 * loss)`.
    /// - Moderate loss (2%..=10%): hold steady.
    /// - Low loss (< 2%, `loss_q8 < 5`): ramp up by +8%.
    /// - Incoming `REMB`: caps target bitrate cleanly within `[min_bitrate_bps, max_bitrate_bps]`.
    pub fn on_feedback(&mut self, loss_fraction_q8: u8, remb_bps: Option<u64>) -> u64 {
        if loss_fraction_q8 > 25 {
            // Multiplicative decrease: scale = (512 - loss_q8) / 512
            let scale = 512u64 - u64::from(loss_fraction_q8);
            self.target_bitrate_bps = (self.target_bitrate_bps.saturating_mul(scale)) >> 9;
        } else if loss_fraction_q8 < 5 {
            // Multiplicative increase (+8%): target * 108 / 100
            self.target_bitrate_bps = self.target_bitrate_bps.saturating_mul(108) / 100;
        }

        if let Some(cap) = remb_bps {
            if cap < self.target_bitrate_bps {
                self.target_bitrate_bps = cap;
            }
        }

        self.target_bitrate_bps = self
            .target_bitrate_bps
            .clamp(self.min_bitrate_bps, self.max_bitrate_bps);
        self.target_bitrate_bps
    }

    /// Build an `RtcpFeedback::Remb` message advertising the current target bitrate.
    pub fn build_remb(&self, sender_ssrc: u32, ssrcs: Vec<u32>) -> RtcpFeedback {
        RtcpFeedback::Remb {
            sender_ssrc,
            ssrcs,
            bitrate_bps: self.target_bitrate_bps,
        }
    }
}

// ============================================================================
// 5. W3C RTCDataChannel (SCTP-style Reliability, Ordering & Backpressure)
// ============================================================================

/// Reliability mode for [`DataChannel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelReliability {
    /// Reliable, ordered delivery (never drops messages).
    ReliableOrdered,
    /// Partial reliability: drop message after `u16` retransmit attempts.
    PartialRetransmits(u16),
    /// Partial reliability: drop message after `u32` milliseconds without ACK.
    PartialLifetimeMs(u32),
}

/// Wire frame exchanged between two [`DataChannel`] endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataChannelFrame {
    /// Application data message with monotonic sequence number.
    Data { seq: u32, payload: Vec<u8> },
    /// Cumulative/selective acknowledgment for `seq`.
    Ack { seq: u32 },
    /// Forward-TSN notification telling the receiver to abandon `seq` (partial reliability).
    Abandon { seq: u32 },
}

/// Events surfaced to the application by [`DataChannel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataChannelEvent {
    /// `bufferedAmount` dropped to or below `bufferedAmountLowThreshold`.
    BufferedAmountLow,
    /// An unacknowledged message was dropped due to `PartialRetransmits` or `PartialLifetimeMs`.
    MessageDropped { seq: u32 },
}

/// Errors returned by [`DataChannel::send`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataChannelError {
    BufferFull,
}

#[derive(Debug, Clone)]
struct InFlightMessage {
    seq: u32,
    payload: Vec<u8>,
    created_at_ms: u64,
    last_sent_ms: u64,
    retransmits: u16,
}

/// W3C `RTCDataChannel` state machine supporting ordered/unordered delivery, partial reliability
/// (`PartialRetransmits` / `PartialLifetimeMs`), and `bufferedAmount` backpressure events.
#[derive(Debug, Clone)]
pub struct DataChannel {
    pub label: String,
    pub reliability: ChannelReliability,
    pub ordered: bool,
    next_send_seq: u32,
    in_flight: BTreeMap<u32, InFlightMessage>,
    buffered_amount: usize,
    buffered_amount_low_threshold: usize,
    max_buffered_amount: usize,
    low_threshold_armed: bool,
    // Receiver state
    next_deliver_seq: u32,
    reorder_buffer: BTreeMap<u32, Vec<u8>>,
    delivered_inbox: Vec<(u32, Vec<u8>)>,
    events: Vec<DataChannelEvent>,
}

impl DataChannel {
    /// Create a new `RTCDataChannel`.
    /// Note: `ChannelReliability::ReliableOrdered` always forces `ordered = true`.
    pub fn new(label: impl Into<String>, reliability: ChannelReliability, ordered: bool) -> Self {
        let effective_ordered = match reliability {
            ChannelReliability::ReliableOrdered => true,
            _ => ordered,
        };
        Self {
            label: label.into(),
            reliability,
            ordered: effective_ordered,
            next_send_seq: 0,
            in_flight: BTreeMap::new(),
            buffered_amount: 0,
            buffered_amount_low_threshold: 0,
            max_buffered_amount: DEFAULT_DC_MAX_BUFFERED,
            low_threshold_armed: false,
            next_deliver_seq: 0,
            reorder_buffer: BTreeMap::new(),
            delivered_inbox: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Current number of unacknowledged bytes queued for transmission (`bufferedAmount`).
    pub const fn buffered_amount(&self) -> usize {
        self.buffered_amount
    }

    /// Current `bufferedAmountLowThreshold` in bytes.
    pub const fn buffered_amount_low_threshold(&self) -> usize {
        self.buffered_amount_low_threshold
    }

    /// Configure `bufferedAmountLowThreshold` (W3C WebRTC §6.2).
    pub fn set_buffered_amount_low_threshold(&mut self, threshold: usize) {
        self.buffered_amount_low_threshold = threshold;
        if self.buffered_amount > threshold {
            self.low_threshold_armed = true;
        }
    }

    /// Configure maximum allowed `bufferedAmount` before [`DataChannel::send`] rejects writes.
    pub fn set_max_buffered_amount(&mut self, max_bytes: usize) {
        self.max_buffered_amount = max_bytes;
    }

    /// Queue a message for transmission, updating `bufferedAmount` and returning the initial
    /// [`DataChannelFrame::Data`] frame.
    pub fn send(
        &mut self,
        payload: Vec<u8>,
        now_ms: u64,
    ) -> Result<DataChannelFrame, DataChannelError> {
        let len = payload.len();
        if self.buffered_amount.saturating_add(len) > self.max_buffered_amount {
            return Err(DataChannelError::BufferFull);
        }

        let seq = self.next_send_seq;
        self.next_send_seq = self.next_send_seq.wrapping_add(1);
        self.buffered_amount = self.buffered_amount.saturating_add(len);
        if self.buffered_amount > self.buffered_amount_low_threshold {
            self.low_threshold_armed = true;
        }

        let msg = InFlightMessage {
            seq,
            payload: payload.clone(),
            created_at_ms: now_ms,
            last_sent_ms: now_ms,
            retransmits: 0,
        };
        self.in_flight.insert(seq, msg);

        Ok(DataChannelFrame::Data { seq, payload })
    }

    fn release_buffered(&mut self, bytes: usize) {
        self.buffered_amount = self.buffered_amount.saturating_sub(bytes);
        if self.low_threshold_armed && self.buffered_amount <= self.buffered_amount_low_threshold {
            self.low_threshold_armed = false;
            self.events.push(DataChannelEvent::BufferedAmountLow);
        }
    }

    /// Poll for retransmissions or partial-reliability expirations at `now_ms` with timeout `rto_ms`.
    pub fn poll_retransmits(&mut self, now_ms: u64, rto_ms: u64) -> Vec<DataChannelFrame> {
        let (mut outbound, mut to_drop) = (Vec::new(), Vec::new());
        for msg in self.in_flight.values_mut() {
            if let ChannelReliability::PartialLifetimeMs(max_ttl) = self.reliability {
                if now_ms.saturating_sub(msg.created_at_ms) >= u64::from(max_ttl) {
                    to_drop.push((msg.seq, msg.payload.len()));
                    continue;
                }
            }
            if now_ms.saturating_sub(msg.last_sent_ms) < rto_ms { continue; }
            if let ChannelReliability::PartialRetransmits(max_rtx) = self.reliability {
                if msg.retransmits >= max_rtx {
                    to_drop.push((msg.seq, msg.payload.len()));
                    continue;
                }
            }
            msg.retransmits = msg.retransmits.saturating_add(1);
            msg.last_sent_ms = now_ms;
            outbound.push(DataChannelFrame::Data { seq: msg.seq, payload: msg.payload.clone() });
        }
        for (seq, len) in to_drop {
            self.in_flight.remove(&seq);
            self.release_buffered(len);
            self.events.push(DataChannelEvent::MessageDropped { seq });
            outbound.push(DataChannelFrame::Abandon { seq });
        }
        outbound
    }

    /// Process an incoming [`DataChannelFrame`] from the peer.
    /// Returns an optional response frame (e.g., `Ack` for received `Data`).
    pub fn receive_frame(&mut self, frame: DataChannelFrame) -> Option<DataChannelFrame> {
        match frame {
            DataChannelFrame::Data { seq, payload } => {
                if !self.ordered {
                    self.delivered_inbox.push((seq, payload));
                } else if seq >= self.next_deliver_seq {
                    self.reorder_buffer.entry(seq).or_insert(payload);
                    self.flush_ordered();
                }
                Some(DataChannelFrame::Ack { seq })
            }
            DataChannelFrame::Ack { seq } => {
                if let Some(msg) = self.in_flight.remove(&seq) {
                    self.release_buffered(msg.payload.len());
                }
                None
            }
            DataChannelFrame::Abandon { seq } => {
                if self.ordered && seq >= self.next_deliver_seq {
                    // Advance past the abandoned sequence so subsequent ordered messages unblock.
                    self.reorder_buffer.remove(&seq);
                    if seq == self.next_deliver_seq {
                        self.next_deliver_seq = self.next_deliver_seq.wrapping_add(1);
                        self.flush_ordered();
                    }
                }
                None
            }
        }
    }

    fn flush_ordered(&mut self) {
        while let Some(payload) = self.reorder_buffer.remove(&self.next_deliver_seq) {
            self.delivered_inbox.push((self.next_deliver_seq, payload));
            self.next_deliver_seq = self.next_deliver_seq.wrapping_add(1);
        }
    }

    /// Drain all delivered application messages `(seq, payload)`.
    pub fn drain_messages(&mut self) -> Vec<(u32, Vec<u8>)> {
        core::mem::take(&mut self.delivered_inbox)
    }

    /// Drain all pending [`DataChannelEvent`] notifications.
    pub fn drain_events(&mut self) -> Vec<DataChannelEvent> {
        core::mem::take(&mut self.events)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rfc8445_candidate_and_pair_priority_ordering() {
        let host = IceCandidate::new("1", 1, IceCandidateType::Host, IceAddress::v4(192, 168, 1, 10, 5000), 65535);
        let prflx = IceCandidate::new("2", 1, IceCandidateType::Prflx, IceAddress::v4(203, 0, 113, 5, 5001), 65535);
        let srflx = IceCandidate::new("3", 1, IceCandidateType::Srflx, IceAddress::v4(203, 0, 113, 5, 5002), 65535);
        let relay = IceCandidate::new("4", 1, IceCandidateType::Relay, IceAddress::v4(198, 51, 100, 9, 5003), 65535);

        // Exact RFC 8445 §5.1.2.1 formula: (type_pref << 24) + (local_pref << 8) + (256 - component)
        assert_eq!(host.priority, (126u32 << 24) + (65535u32 << 8) + 255);
        assert_eq!(prflx.priority, (110u32 << 24) + (65535u32 << 8) + 255);
        assert_eq!(srflx.priority, (100u32 << 24) + (65535u32 << 8) + 255);
        assert_eq!(relay.priority, (65535u32 << 8) + 255);
        assert!(host.priority > prflx.priority && prflx.priority > srflx.priority && srflx.priority > relay.priority);

        // Exact RFC 8445 §5.7.2 pair priority: 2^32 * min(G,D) + 2 * max(G,D) + (G>D)
        let (g, d) = (host.priority, srflx.priority);
        let (p_gt, p_lt) = (compute_pair_priority(g, d), compute_pair_priority(d, g));
        assert_eq!(p_gt, ((d as u64) << 32) + ((g as u64) << 1) + 1);
        assert_eq!(p_lt, ((d as u64) << 32) + ((g as u64) << 1));
        assert_eq!(p_gt, p_lt + 1);

        let mut agent = IceAgent::new(IceRole::Controlling, 42, "u1", "u2");
        agent.add_local_candidate(relay);
        agent.add_local_candidate(host.clone());
        agent.add_remote_candidate(srflx);
        agent.add_remote_candidate(host);
        agent.form_checklist();

        assert_eq!(agent.checklist.len(), 4);
        assert_eq!(agent.checklist[0].local.candidate_type, IceCandidateType::Host);
        assert_eq!(agent.checklist[0].remote.candidate_type, IceCandidateType::Host);
        for w in agent.checklist.windows(2) { assert!(w[0].priority >= w[1].priority); }
    }

    #[test]
    fn test_stun_binding_codec_and_fingerprint_tamper_rejection() {
        let tx_id = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mapped = IceAddress::v4(198, 51, 100, 42, 54321);

        let mut req = StunMessage::binding_request(tx_id);
        req.attributes.push(StunAttribute::Username("remote:local".into()));
        req.attributes.push(StunAttribute::Priority(0x6E00_FFFF));
        req.attributes.push(StunAttribute::IceControlling(0xDEAD_BEEF));
        req.attributes.push(StunAttribute::UseCandidate);

        let wire = req.encode_with_fingerprint();
        assert_eq!(&wire[4..8], &STUN_MAGIC_COOKIE.to_be_bytes());
        let decoded = StunMessage::decode(&wire, true).expect("valid STUN request");
        assert_eq!((decoded.class, decoded.method, decoded.transaction_id), (StunClass::Request, StunMethod::Binding, tx_id));
        assert!(decoded.has_use_candidate());

        // Single-bit tamper MUST fail CRC-32 FINGERPRINT check.
        let mut tampered = wire.clone();
        tampered[25] ^= 0x01;
        assert_eq!(StunMessage::decode(&tampered, true), Err(StunError::FingerprintMismatch));

        // Corrupt magic cookie MUST fail.
        let mut bad_cookie = wire.clone();
        bad_cookie[4] ^= 0xFF;
        assert_eq!(StunMessage::decode(&bad_cookie, true), Err(StunError::InvalidMagicCookie));

        // IPv4 and IPv6 XOR-MAPPED-ADDRESS round-trip.
        let resp_wire = StunMessage::binding_success_response(tx_id, mapped).encode_with_fingerprint();
        let resp_dec = StunMessage::decode(&resp_wire, true).expect("valid IPv4 STUN response");
        assert_eq!(resp_dec.class, StunClass::SuccessResponse);
        assert_eq!(resp_dec.xor_mapped_address(), Some(mapped));

        let mapped_v6 = IceAddress::v6([0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7], 4433);
        let resp_v6 = StunMessage::binding_success_response(tx_id, mapped_v6).encode_with_fingerprint();
        assert_eq!(StunMessage::decode(&resp_v6, true).unwrap().xor_mapped_address(), Some(mapped_v6));
    }

    #[test]
    fn test_ice_connectivity_check_state_machine_and_nomination() {
        let mut controlling = IceAgent::new(IceRole::Controlling, 1001, "loc", "rem");
        let mut controlled = IceAgent::new(IceRole::Controlled, 2002, "rem", "loc");

        let c_host = IceCandidate::new("f1", 1, IceCandidateType::Host, IceAddress::v4(10, 0, 0, 1, 5000), 65535);
        let c_relay = IceCandidate::new("f2", 1, IceCandidateType::Relay, IceAddress::v4(198, 51, 100, 1, 6000), 65535);
        let r_host = IceCandidate::new("r1", 1, IceCandidateType::Host, IceAddress::v4(10, 0, 0, 2, 5000), 65535);
        let r_host_2 = IceCandidate::new("r1", 1, IceCandidateType::Host, IceAddress::v4(10, 0, 0, 3, 5001), 32768);

        controlling.add_local_candidate(c_host.clone());
        controlling.add_local_candidate(c_relay);
        controlling.add_remote_candidate(r_host.clone());
        controlling.add_remote_candidate(r_host_2);
        controlling.form_checklist();

        controlled.add_local_candidate(r_host.clone());
        controlled.add_remote_candidate(c_host.clone());
        controlled.form_checklist();

        // Foundation "f1:r1" has two pairs: highest is Waiting, second is Frozen.
        assert_eq!(controlling.checklist[0].state, IceCheckState::Waiting);
        assert_eq!(controlling.checklist[1].state, IceCheckState::Frozen);

        // Waiting -> InProgress -> Succeeded (unfreezes same-foundation pair 1).
        let (idx0, req0) = controlling.start_next_check([0xA1; 12], 100, false).unwrap();
        assert_eq!(idx0, 0);
        assert_eq!(controlling.checklist[0].state, IceCheckState::InProgress);
        let resp0 = controlled.handle_incoming_check(&req0, c_host.address).unwrap();
        assert_eq!(controlling.handle_stun_response(&resp0).unwrap(), Some(0));
        assert_eq!(controlling.checklist[0].state, IceCheckState::Succeeded);
        assert_eq!(controlling.checklist[1].state, IceCheckState::Waiting);
        assert_eq!(controlling.state, IceConnectionState::Connected);

        // Start check 1 and let it time out -> Failed.
        let (idx1, _) = controlling.start_next_check([0xB2; 12], 200, false).unwrap();
        assert_eq!(idx1, 1);
        assert_eq!(controlling.expire_in_progress(5200, 5000), 1);
        assert_eq!(controlling.checklist[1].state, IceCheckState::Failed);

        // Nominate best succeeded pair and confirm controlled side accepts USE-CANDIDATE.
        let (nom_idx, nom_req) = controlling.nominate_best_pair([0xC3; 12]).unwrap();
        assert_eq!(nom_idx, 0);
        assert_eq!(controlling.state, IceConnectionState::Completed);
        assert!(controlling.nominated_pair().unwrap().nominated);

        let (_, c_req) = controlled.start_next_check([0xD4; 12], 300, false).unwrap();
        let c_resp = controlling.handle_incoming_check(&c_req, r_host.address).unwrap();
        controlled.handle_stun_response(&c_resp).unwrap();
        controlled.handle_incoming_check(&nom_req, c_host.address).unwrap();
        assert_eq!(controlled.state, IceConnectionState::Completed);
        assert!(controlled.nominated_pair().is_some());
    }

    #[test]
    fn test_srtp_64bit_replay_window_and_auth_tamper() {
        let (key, salt) = ([0x11u8; 16], [0x22u8; 14]);
        let (mut sender, mut receiver) = (SrtpSession::new(&key, &salt), SrtpSession::new(&key, &salt));

        let s10 = sender.protect(&RtpPacket::new(96, 10, 90000, 0x1234_5678, false, b"frame-10".to_vec()));
        let s11 = sender.protect(&RtpPacket::new(96, 11, 90000, 0x1234_5678, false, b"frame-11".to_vec()));
        let s16 = sender.protect(&RtpPacket::new(96, 16, 90000, 0x1234_5678, false, b"frame-16".to_vec()));
        let s17 = sender.protect(&RtpPacket::new(96, 17, 90000, 0x1234_5678, false, b"frame-17".to_vec()));
        let s80 = sender.protect(&RtpPacket::new(96, 80, 93000, 0x1234_5678, true, b"frame-80".to_vec()));

        assert_eq!(receiver.unprotect(&s11).unwrap().0.payload, b"frame-11");
        assert_eq!(receiver.unprotect(&s10).unwrap().0.payload, b"frame-10");
        assert_eq!(receiver.unprotect(&s10), Err(SrtpError::ReplayDuplicate));

        // Tampered seq 80 MUST fail auth without advancing replay window.
        let mut tampered_80 = s80.clone();
        tampered_80[12] ^= 0x80;
        assert_eq!(receiver.unprotect(&tampered_80), Err(SrtpError::AuthenticationFailed));
        assert_eq!(receiver.replay_window().highest_index(), Some(11));

        assert_eq!(receiver.unprotect(&s80).unwrap().1, 80);
        // Delta=64 -> ReplayTooOld; delta=63 -> accepted; duplicate -> ReplayDuplicate.
        assert_eq!(receiver.unprotect(&s16), Err(SrtpError::ReplayTooOld));
        assert_eq!(receiver.unprotect(&s17).unwrap().0.payload, b"frame-17");
        assert_eq!(receiver.unprotect(&s17), Err(SrtpError::ReplayDuplicate));
    }

    #[test]
    fn test_srtp_sequence_wraparound_roc_increment() {
        let (key, salt) = ([0x33u8; 16], [0x44u8; 14]);
        let (mut sender, mut receiver) = (SrtpSession::new(&key, &salt), SrtpSession::new(&key, &salt));

        let s_65534 = sender.protect(&RtpPacket::new(111, 65534, 1000, 0xCAFE_BABE, false, b"pre-wrap-1".to_vec()));
        let s_65535 = sender.protect(&RtpPacket::new(111, 65535, 1960, 0xCAFE_BABE, false, b"pre-wrap-2".to_vec()));
        let s_0 = sender.protect(&RtpPacket::new(111, 0, 2920, 0xCAFE_BABE, false, b"post-wrap-0".to_vec()));
        let s_1 = sender.protect(&RtpPacket::new(111, 1, 3880, 0xCAFE_BABE, false, b"post-wrap-1".to_vec()));
        assert_eq!(sender.send_roc(), 1);

        assert_eq!(receiver.unprotect(&s_65535).unwrap().1, 65535);
        assert_eq!(receiver.recv_roc(), 0);

        let (r1, idx_1) = receiver.unprotect(&s_1).expect("seq 1 wraps ROC to 1");
        assert_eq!(r1.payload, b"post-wrap-1");
        assert_eq!(idx_1, (1u64 << 16) | 1);
        assert_eq!((receiver.recv_roc(), receiver.recv_s_l()), (1, 1));

        // Late packet from previous ROC (seq 65534, ROC=0) decrypts & authenticates cleanly.
        let (r65534, idx_65534) = receiver.unprotect(&s_65534).expect("late seq 65534");
        assert_eq!((r65534.payload.as_slice(), idx_65534), (&b"pre-wrap-1"[..], 65534));
        assert_eq!(receiver.unprotect(&s_0).unwrap().1, 1u64 << 16);
        assert_eq!(receiver.unprotect(&s_0), Err(SrtpError::ReplayDuplicate));
    }

    #[test]
    fn test_vp8_keyframe_fragmentation_and_out_of_order_reassembly() {
        let mut packetizer = Vp8RtpPacketizer::new(0xABCD_1234, 96, 200, 65534);
        let keyframe: Vec<u8> = (0..1024u32).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
        let packets = packetizer.packetize_frame(&keyframe, 90_000, true);
        assert!(packets.len() >= 6);

        for (i, p) in packets.iter().enumerate() {
            assert!(p.encode().len() <= 200);
            assert_eq!(p.marker, i + 1 == packets.len());
        }

        // Feed packets out of order across 16-bit sequence wrap-around (65534..=3).
        let mut reassembler = Vp8FrameReassembler::new(0x1111, 0xABCD_1234);
        let mut order: Vec<usize> = (0..packets.len()).rev().collect();
        order.swap(0, 2);

        let mut assembled = None;
        for idx in order {
            if let Some(frame) = reassembler.push_packet(&packets[idx]) { assembled = Some(frame); }
        }
        let frame = assembled.expect("keyframe reassembled");
        assert!(frame.is_keyframe && frame.timestamp == 90_000 && frame.data == keyframe);
        assert!(reassembler.missing_sequences().is_empty());
    }

    #[test]
    fn test_rtcp_nack_and_pli_generation_and_wire_codec() {
        let mut packetizer = Vp8RtpPacketizer::new(0x5555, 96, 120, 100);
        let packets = packetizer.packetize_frame(&vec![0x7Au8; 500], 180_000, true);
        assert!(packets.len() >= 5);

        let mut reassembler = Vp8FrameReassembler::new(0x9999, 0x5555);
        assert!(reassembler.push_packet(&packets[0]).is_none());
        assert!(reassembler.push_packet(&packets[2]).is_none());
        assert!(reassembler.push_packet(&packets[4]).is_none());

        let nack = reassembler.generate_nack().expect("NACK for missing seqs");
        assert_eq!(nack, RtcpFeedback::Nack { sender_ssrc: 0x9999, media_ssrc: 0x5555, lost_seqs: vec![101, 103] });
        assert_eq!(RtcpFeedback::decode(&nack.encode()), Some(nack));

        let pli = reassembler.generate_pli_if_needed(3).expect("PLI on keyframe loss");
        assert_eq!(pli, RtcpFeedback::Pli { sender_ssrc: 0x9999, media_ssrc: 0x5555 });
        assert_eq!(RtcpFeedback::decode(&pli.encode()), Some(pli));
    }

    #[test]
    fn test_remb_bitrate_adaptation_and_wire_codec() {
        let mut ctrl = RembController::new(150_000, 4_000_000, 1_000_000);
        assert_eq!(ctrl.on_feedback(0, None), 1_080_000);   // low loss -> ramp up +8%
        assert_eq!(ctrl.on_feedback(13, None), 1_080_000);  // moderate loss -> hold
        let decreased = ctrl.on_feedback(51, None);         // high loss -> multiplicative decrease
        assert!(decreased < 1_080_000);
        assert_eq!(ctrl.on_feedback(0, Some(600_000)), 600_000); // peer REMB cap
        assert_eq!(ctrl.on_feedback(200, Some(50_000)), 150_000); // floor clamp

        let remb = ctrl.build_remb(0xAAAA, vec![0xBBBB, 0xCCCC]);
        assert_eq!(RtcpFeedback::decode(&remb.encode()), Some(remb));
    }

    #[test]
    fn test_datachannel_reliable_ordered_vs_unordered_delivery() {
        let mut tx_ord = DataChannel::new("chat", ChannelReliability::ReliableOrdered, true);
        let mut rx_ord = DataChannel::new("chat", ChannelReliability::ReliableOrdered, true);

        let f0 = tx_ord.send(b"msg-0".to_vec(), 0).unwrap();
        let f1 = tx_ord.send(b"msg-1".to_vec(), 10).unwrap();
        let f2 = tx_ord.send(b"msg-2".to_vec(), 20).unwrap();

        let ack2 = rx_ord.receive_frame(f2).unwrap();
        assert!(rx_ord.drain_messages().is_empty());
        let ack1 = rx_ord.receive_frame(f1).unwrap();
        assert!(rx_ord.drain_messages().is_empty());
        let ack0 = rx_ord.receive_frame(f0).unwrap();

        assert_eq!(rx_ord.drain_messages(), vec![(0, b"msg-0".to_vec()), (1, b"msg-1".to_vec()), (2, b"msg-2".to_vec())]);
        for ack in [ack0, ack1, ack2] { tx_ord.receive_frame(ack); }
        assert_eq!(tx_ord.buffered_amount(), 0);

        let mut tx_u = DataChannel::new("game", ChannelReliability::PartialRetransmits(1), false);
        let mut rx_u = DataChannel::new("game", ChannelReliability::PartialRetransmits(1), false);
        let _u0 = tx_u.send(b"pos-0".to_vec(), 0).unwrap();
        let u1 = tx_u.send(b"pos-1".to_vec(), 10).unwrap();
        rx_u.receive_frame(u1);
        assert_eq!(rx_u.drain_messages(), vec![(1, b"pos-1".to_vec())]);
    }

    #[test]
    fn test_datachannel_partial_retransmits_and_ttl_drop_unblocks_ordered() {
        let mut tx = DataChannel::new("rtx", ChannelReliability::PartialRetransmits(1), true);
        let mut rx = DataChannel::new("rtx", ChannelReliability::PartialRetransmits(1), true);

        let _f0_lost = tx.send(b"lost-0".to_vec(), 0).unwrap();
        let f1 = tx.send(b"ok-1".to_vec(), 10).unwrap();
        let ack1 = rx.receive_frame(f1).unwrap();
        tx.receive_frame(ack1);
        assert!(rx.drain_messages().is_empty());

        assert_eq!(tx.poll_retransmits(100, 100), vec![DataChannelFrame::Data { seq: 0, payload: b"lost-0".to_vec() }]);
        assert_eq!(tx.poll_retransmits(200, 100), vec![DataChannelFrame::Abandon { seq: 0 }]);
        assert_eq!(tx.buffered_amount(), 0);
        assert_eq!(tx.drain_events(), vec![DataChannelEvent::BufferedAmountLow, DataChannelEvent::MessageDropped { seq: 0 }]);

        rx.receive_frame(DataChannelFrame::Abandon { seq: 0 });
        assert_eq!(rx.drain_messages(), vec![(1, b"ok-1".to_vec())]);

        // PartialLifetimeMs(50): expires at 50ms even before RTO.
        let mut tx_ttl = DataChannel::new("ttl", ChannelReliability::PartialLifetimeMs(50), false);
        let _m0 = tx_ttl.send(b"ephemeral".to_vec(), 1000).unwrap();
        assert!(tx_ttl.poll_retransmits(1030, 100).is_empty());
        assert_eq!(tx_ttl.poll_retransmits(1050, 100), vec![DataChannelFrame::Abandon { seq: 0 }]);
        assert_eq!(tx_ttl.buffered_amount(), 0);
        assert_eq!(tx_ttl.drain_events(), vec![DataChannelEvent::BufferedAmountLow, DataChannelEvent::MessageDropped { seq: 0 }]);
    }

    #[test]
    fn test_datachannel_buffered_amount_backpressure_events() {
        let mut dc = DataChannel::new("bulk", ChannelReliability::ReliableOrdered, true);
        dc.set_buffered_amount_low_threshold(10);
        dc.set_max_buffered_amount(30);

        let f0 = dc.send(vec![1u8; 12], 0).unwrap();
        let f1 = dc.send(vec![2u8; 12], 1).unwrap();
        assert_eq!(dc.buffered_amount(), 24);
        assert_eq!(dc.send(vec![3u8; 10], 2), Err(DataChannelError::BufferFull));

        if let DataChannelFrame::Data { seq, .. } = f0 { dc.receive_frame(DataChannelFrame::Ack { seq }); }
        assert_eq!(dc.buffered_amount(), 12);
        assert!(dc.drain_events().is_empty());

        if let DataChannelFrame::Data { seq, .. } = f1 { dc.receive_frame(DataChannelFrame::Ack { seq }); }
        assert_eq!(dc.buffered_amount(), 0);
        assert_eq!(dc.drain_events(), vec![DataChannelEvent::BufferedAmountLow]);

        let f2 = dc.send(vec![4u8; 4], 3).unwrap();
        if let DataChannelFrame::Data { seq, .. } = f2 { dc.receive_frame(DataChannelFrame::Ack { seq }); }
        assert!(dc.drain_events().is_empty());
    }

    #[test]
    fn test_rtp_packet_csrc_extension_and_padding_roundtrip() {
        let mut pkt = RtpPacket::new(96, 42, 123_456, 0x1122_3344, true, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        pkt.csrc = vec![0x0102_0304, 0x0506_0708];
        let wire = pkt.encode();
        assert_eq!(RtpPacket::decode(&wire).expect("valid RTP"), pkt);

        let mut padded = wire;
        padded[0] |= 0x20;
        padded.extend_from_slice(&[0x00, 0x00, 0x03]);
        assert_eq!(RtpPacket::decode(&padded).unwrap().payload, vec![0xDE, 0xAD, 0xBE, 0xEF]);
    }
}
