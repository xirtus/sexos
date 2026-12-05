// SPDX-License-Identifier: GPL-3.0-only
//! RFC 6455 WebSocket Client Protocol Engine (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - RFC 6455 §4.2.2 `Sec-WebSocket-Accept` SHA-1 + Base64 handshake verifier.
//! - [`WsFrame`] wire encoder/decoder with strict RFC 6455 validation (RSV bits, opcodes,
//!   canonical extended lengths, control frame limits, mandatory client XOR masking).
//! - [`WsClient`] state machine (`Connecting` / `Open` / `Closing` / `Closed`) with
//!   fragmented message reassembly, interleaved control frames (auto-`Pong`), UTF-8
//!   validation on `Text` frames, and close-code handshake enforcement.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// RFC 6455 §1.3 magic GUID appended to `Sec-WebSocket-Key` before SHA-1 hashing.
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Default maximum reassembled message size (16 MiB).
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum payload length allowed in any RFC 6455 control frame (`Close`, `Ping`, `Pong`).
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;

// ---------------------------------------------------------------------------
// Standard Close Codes (RFC 6455 §7.4)
// ---------------------------------------------------------------------------

pub const CLOSE_NORMAL: u16 = 1000;
pub const CLOSE_GOING_AWAY: u16 = 1001;
pub const CLOSE_PROTOCOL_ERROR: u16 = 1002;
pub const CLOSE_UNSUPPORTED_DATA: u16 = 1003;
pub const CLOSE_INVALID_PAYLOAD: u16 = 1007;
pub const CLOSE_POLICY_VIOLATION: u16 = 1008;
pub const CLOSE_MESSAGE_TOO_BIG: u16 = 1009;
pub const CLOSE_MANDATORY_EXTENSION: u16 = 1010;
pub const CLOSE_INTERNAL_ERROR: u16 = 1011;

/// Returns `true` if `code` is permitted on the wire in an RFC 6455 Close frame (§7.4.1).
pub const fn is_valid_wire_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1011 | 3000..=4999)
}

// ---------------------------------------------------------------------------
// Pure `#![no_std]` SHA-1 & Base64 (RFC 6455 Handshake)
// ---------------------------------------------------------------------------

/// Computes the 20-byte SHA-1 digest of `data` (FIPS 180-4).
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in padded.chunks_exact(64) {
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, &word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Encodes `input` into standard Base64 with `=` padding (RFC 4648).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);

        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < input.len() {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` header value for a client `Sec-WebSocket-Key`.
pub fn compute_sec_websocket_accept(sec_websocket_key: &str) -> String {
    let trimmed = sec_websocket_key.trim();
    let mut concat = Vec::with_capacity(trimmed.len() + WS_GUID.len());
    concat.extend_from_slice(trimmed.as_bytes());
    concat.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1_digest(&concat);
    base64_encode(&digest)
}

/// Returns `true` if `server_accept` matches the expected RFC 6455 `Sec-WebSocket-Accept`
/// value derived from `sec_websocket_key`.
pub fn verify_sec_websocket_accept(sec_websocket_key: &str, server_accept: &str) -> bool {
    let expected = compute_sec_websocket_accept(sec_websocket_key);
    let actual = server_accept.trim();
    if expected.len() != actual.len() {
        return false;
    }
    // Constant-time byte comparison.
    let mut diff = 0u8;
    for (a, b) in expected.bytes().zip(actual.bytes()) {
        diff |= a ^ b;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Opcodes, States, Errors, Events
// ---------------------------------------------------------------------------

/// RFC 6455 §5.2 WebSocket frame opcodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WsOpcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl WsOpcode {
    /// Parses a 4-bit opcode nibble, rejecting reserved opcodes.
    pub fn from_u8(raw: u8) -> Result<Self, WsError> {
        match raw {
            0x0 => Ok(WsOpcode::Continuation),
            0x1 => Ok(WsOpcode::Text),
            0x2 => Ok(WsOpcode::Binary),
            0x8 => Ok(WsOpcode::Close),
            0x9 => Ok(WsOpcode::Ping),
            0xA => Ok(WsOpcode::Pong),
            other => Err(WsError::InvalidOpcode(other)),
        }
    }

    /// Returns `true` if this opcode is a control frame (`Close`, `Ping`, `Pong`).
    #[inline]
    pub const fn is_control(self) -> bool {
        matches!(self, WsOpcode::Close | WsOpcode::Ping | WsOpcode::Pong)
    }
}

/// WebSocket connection lifecycle state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WsState {
    Connecting,
    Open,
    Closing,
    Closed,
}

/// Errors produced by [`WsFrame`] and [`WsClient`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsError {
    InvalidState(WsState),
    HandshakeFailed(&'static str),
    ReservedBitsSet(u8),
    InvalidOpcode(u8),
    FragmentedControlFrame,
    ControlFrameTooLarge(usize),
    NonMinimalLength,
    MalformedFrame(&'static str),
    PayloadTooLarge { size: usize, max: usize },
    UnexpectedMaskedServerFrame,
    UnexpectedContinuation,
    ExpectedContinuation,
    InvalidUtf8,
    InvalidClosePayload,
    InvalidCloseCode(u16),
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsError::InvalidState(s) => write!(f, "invalid WebSocket state: {s:?}"),
            WsError::HandshakeFailed(r) => write!(f, "WebSocket handshake failed: {r}"),
            WsError::ReservedBitsSet(rsv) => write!(f, "non-zero RSV bits: {rsv:#x}"),
            WsError::InvalidOpcode(op) => write!(f, "invalid WebSocket opcode: {op:#x}"),
            WsError::FragmentedControlFrame => write!(f, "control frame must not be fragmented"),
            WsError::ControlFrameTooLarge(n) => {
                write!(f, "control frame payload too large ({n} > 125)")
            }
            WsError::NonMinimalLength => write!(f, "non-canonical extended payload length"),
            WsError::MalformedFrame(r) => write!(f, "malformed WebSocket frame: {r}"),
            WsError::PayloadTooLarge { size, max } => {
                write!(f, "payload too large ({size} > {max})")
            }
            WsError::UnexpectedMaskedServerFrame => {
                write!(f, "server-to-client frame must not be masked")
            }
            WsError::UnexpectedContinuation => {
                write!(f, "unexpected continuation frame with no active message")
            }
            WsError::ExpectedContinuation => {
                write!(f, "expected continuation frame for fragmented message")
            }
            WsError::InvalidUtf8 => write!(f, "invalid UTF-8 in text or close-reason payload"),
            WsError::InvalidClosePayload => {
                write!(f, "close frame payload must be 0 or >= 2 bytes")
            }
            WsError::InvalidCloseCode(c) => write!(f, "invalid close status code: {c}"),
        }
    }
}

/// Decoded application-level WebSocket events emitted by [`WsClient::feed_server_bytes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsEvent {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: Option<u16>, reason: String },
}

// ---------------------------------------------------------------------------
// Wire Frame Encoder & Decoder (RFC 6455 §5.2)
// ---------------------------------------------------------------------------

/// Applies RFC 6455 §5.3 4-byte XOR masking/unmasking in place.
#[inline]
pub fn apply_xor_mask(payload: &mut [u8], mask: [u8; 4]) {
    for (i, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[i & 3];
    }
}

/// A single RFC 6455 WebSocket wire frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub rsv: u8,
    pub opcode: WsOpcode,
    pub mask: Option<[u8; 4]>,
    pub payload: Vec<u8>,
}

impl WsFrame {
    /// Creates a new unmasked frame with `rsv = 0`.
    pub fn new(fin: bool, opcode: WsOpcode, payload: Vec<u8>) -> Self {
        Self {
            fin,
            rsv: 0,
            opcode,
            mask: None,
            payload,
        }
    }

    /// Creates a new masked frame with `rsv = 0`.
    pub fn masked(fin: bool, opcode: WsOpcode, mask: [u8; 4], payload: Vec<u8>) -> Self {
        Self {
            fin,
            rsv: 0,
            opcode,
            mask: Some(mask),
            payload,
        }
    }

    /// Encodes this frame into RFC 6455 wire bytes, applying XOR masking if `self.mask` is `Some`.
    pub fn encode(&self) -> Result<Vec<u8>, WsError> {
        if self.rsv & !0x07 != 0 || self.rsv != 0 {
            return Err(WsError::ReservedBitsSet(self.rsv));
        }
        if self.opcode.is_control() {
            if !self.fin {
                return Err(WsError::FragmentedControlFrame);
            }
            if self.payload.len() > MAX_CONTROL_PAYLOAD_BYTES {
                return Err(WsError::ControlFrameTooLarge(self.payload.len()));
            }
        }

        let len = self.payload.len();
        let extra_len_bytes = if len < 126 {
            0
        } else if len <= 0xFFFF {
            2
        } else {
            8
        };
        let mask_bytes = if self.mask.is_some() { 4 } else { 0 };
        let mut out = Vec::with_capacity(2 + extra_len_bytes + mask_bytes + len);

        let b0 = ((self.fin as u8) << 7) | ((self.rsv & 0x07) << 4) | (self.opcode as u8 & 0x0F);
        out.push(b0);

        let mask_bit = if self.mask.is_some() { 0x80 } else { 0x00 };
        if len < 126 {
            out.push(mask_bit | (len as u8));
        } else if len <= 0xFFFF {
            out.push(mask_bit | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }

        if let Some(key) = self.mask {
            out.extend_from_slice(&key);
            let start = out.len();
            out.extend_from_slice(&self.payload);
            apply_xor_mask(&mut out[start..], key);
        } else {
            out.extend_from_slice(&self.payload);
        }

        Ok(out)
    }

    /// Decodes a single frame from the start of `buf`.
    ///
    /// Returns:
    /// - `Ok(Some((frame, bytes_consumed)))` on a complete valid frame.
    /// - `Ok(None)` if `buf` does not yet contain a complete frame.
    /// - `Err(WsError)` if the frame violates RFC 6455.
    pub fn decode(buf: &[u8], max_payload_bytes: usize) -> Result<Option<(Self, usize)>, WsError> {
        if buf.len() < 2 {
            return Ok(None);
        }
        let b0 = buf[0];
        let b1 = buf[1];

        let fin = (b0 & 0x80) != 0;
        let rsv = (b0 >> 4) & 0x07;
        if rsv != 0 {
            return Err(WsError::ReservedBitsSet(rsv));
        }
        let opcode = WsOpcode::from_u8(b0 & 0x0F)?;
        let masked = (b1 & 0x80) != 0;
        let len7 = b1 & 0x7F;

        if opcode.is_control() && !fin {
            return Err(WsError::FragmentedControlFrame);
        }

        let mut offset = 2usize;
        let payload_len: usize = match len7 {
            0..=125 => len7 as usize,
            126 => {
                if buf.len() < offset + 2 {
                    return Ok(None);
                }
                let raw = u16::from_be_bytes([buf[offset], buf[offset + 1]]) as usize;
                offset += 2;
                if raw < 126 {
                    return Err(WsError::NonMinimalLength);
                }
                raw
            }
            127 => {
                if buf.len() < offset + 8 {
                    return Ok(None);
                }
                let raw64 = u64::from_be_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                    buf[offset + 4],
                    buf[offset + 5],
                    buf[offset + 6],
                    buf[offset + 7],
                ]);
                offset += 8;
                if (raw64 >> 63) != 0 {
                    return Err(WsError::MalformedFrame("64-bit payload length MSB set"));
                }
                if raw64 <= 0xFFFF {
                    return Err(WsError::NonMinimalLength);
                }
                usize::try_from(raw64).map_err(|_| WsError::PayloadTooLarge {
                    size: usize::MAX,
                    max: max_payload_bytes,
                })?
            }
            _ => unreachable!(),
        };

        if opcode.is_control() && payload_len > MAX_CONTROL_PAYLOAD_BYTES {
            return Err(WsError::ControlFrameTooLarge(payload_len));
        }
        if payload_len > max_payload_bytes {
            return Err(WsError::PayloadTooLarge {
                size: payload_len,
                max: max_payload_bytes,
            });
        }

        let mask = if masked {
            if buf.len() < offset + 4 {
                return Ok(None);
            }
            let key = [
                buf[offset],
                buf[offset + 1],
                buf[offset + 2],
                buf[offset + 3],
            ];
            offset += 4;
            Some(key)
        } else {
            None
        };

        let total_len = offset.checked_add(payload_len).ok_or(WsError::PayloadTooLarge {
            size: usize::MAX,
            max: max_payload_bytes,
        })?;
        if buf.len() < total_len {
            return Ok(None);
        }

        let mut payload = buf[offset..total_len].to_vec();
        if let Some(key) = mask {
            apply_xor_mask(&mut payload, key);
        }

        Ok(Some((
            WsFrame {
                fin,
                rsv,
                opcode,
                mask,
                payload,
            },
            total_len,
        )))
    }
}

// ---------------------------------------------------------------------------
// RFC 6455 WebSocket Client State Machine
// ---------------------------------------------------------------------------

/// RFC 6455 WebSocket client protocol engine.
#[derive(Debug)]
pub struct WsClient {
    state: WsState,
    client_key: String,
    mask_state: u64,
    max_message_bytes: usize,
    rx_buf: Vec<u8>,
    frag_opcode: Option<WsOpcode>,
    frag_buf: Vec<u8>,
    outbound: Vec<Vec<u8>>,
    close_code: Option<u16>,
    close_reason: String,
}

impl WsClient {
    /// Creates a new [`WsClient`] in [`WsState::Connecting`] using `client_key` (a Base64-encoded
    /// 16-byte nonce for `Sec-WebSocket-Key`) and `mask_seed` for deterministic client XOR masking.
    pub fn new(client_key: impl Into<String>, mask_seed: u64) -> Self {
        Self {
            state: WsState::Connecting,
            client_key: client_key.into(),
            mask_state: if mask_seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                mask_seed
            },
            max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES,
            rx_buf: Vec::new(),
            frag_opcode: None,
            frag_buf: Vec::new(),
            outbound: Vec::new(),
            close_code: None,
            close_reason: String::new(),
        }
    }

    /// Configures the maximum allowed reassembled message size in bytes.
    pub fn with_max_message_bytes(mut self, max_bytes: usize) -> Self {
        self.max_message_bytes = max_bytes;
        self
    }

    /// Returns the current [`WsState`].
    #[inline]
    pub const fn state(&self) -> WsState {
        self.state
    }

    /// Returns the client's `Sec-WebSocket-Key`.
    #[inline]
    pub fn client_key(&self) -> &str {
        &self.client_key
    }

    /// Returns the recorded close code once closing/closed.
    #[inline]
    pub const fn close_code(&self) -> Option<u16> {
        self.close_code
    }

    /// Returns the recorded close reason once closing/closed.
    #[inline]
    pub fn close_reason(&self) -> &str {
        &self.close_reason
    }

    /// Builds an HTTP/1.1 WebSocket Upgrade request for `host` and `path`.
    pub fn build_handshake_request(&self, host: &str, path: &str, protocols: &[&str]) -> String {
        let norm_path = if path.is_empty() { "/" } else { path };
        let mut req = alloc::format!(
            "GET {norm_path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {}\r\n\
             Sec-WebSocket-Version: 13\r\n",
            self.client_key
        );
        if !protocols.is_empty() {
            req.push_str("Sec-WebSocket-Protocol: ");
            req.push_str(&protocols.join(", "));
            req.push_str("\r\n");
        }
        req.push_str("\r\n");
        req
    }

    /// Verifies the server's HTTP `101 Switching Protocols` handshake response headers and
    /// transitions `Connecting -> Open` on success.
    pub fn accept_handshake(
        &mut self,
        status_code: u16,
        headers: &[(&str, &str)],
    ) -> Result<(), WsError> {
        if self.state != WsState::Connecting {
            return Err(WsError::InvalidState(self.state));
        }
        if status_code != 101 {
            return Err(WsError::HandshakeFailed("expected HTTP 101 status"));
        }

        let mut upgrade_ok = false;
        let mut connection_ok = false;
        let mut accept_header: Option<&str> = None;

        for &(name, value) in headers {
            if name.eq_ignore_ascii_case("upgrade") {
                if value.trim().eq_ignore_ascii_case("websocket") {
                    upgrade_ok = true;
                }
            } else if name.eq_ignore_ascii_case("connection") {
                if value
                    .split(',')
                    .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
                {
                    connection_ok = true;
                }
            } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
                accept_header = Some(value);
            }
        }

        if !upgrade_ok {
            return Err(WsError::HandshakeFailed("missing Upgrade: websocket"));
        }
        if !connection_ok {
            return Err(WsError::HandshakeFailed("missing Connection: Upgrade"));
        }
        let accept = accept_header
            .ok_or(WsError::HandshakeFailed("missing Sec-WebSocket-Accept"))?;
        if !verify_sec_websocket_accept(&self.client_key, accept) {
            return Err(WsError::HandshakeFailed("Sec-WebSocket-Accept mismatch"));
        }

        self.state = WsState::Open;
        Ok(())
    }

    /// Generates the next non-zero 4-byte client masking key (SplitMix64).
    fn next_mask_key(&mut self) -> [u8; 4] {
        self.mask_state = self.mask_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.mask_state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let bytes = (z as u32).to_be_bytes();
        if bytes == [0, 0, 0, 0] {
            [0xA5, 0x5A, 0x3C, 0xC3]
        } else {
            bytes
        }
    }

    /// Encodes a client-to-server frame with mandatory RFC 6455 XOR masking.
    pub fn encode_client_frame(
        &mut self,
        opcode: WsOpcode,
        fin: bool,
        payload: &[u8],
    ) -> Result<Vec<u8>, WsError> {
        let mask = self.next_mask_key();
        let frame = WsFrame::masked(fin, opcode, mask, payload.to_vec());
        frame.encode()
    }

    /// Encodes a masked `Text` frame for transmission. Requires [`WsState::Open`].
    pub fn send_text(&mut self, text: &str) -> Result<Vec<u8>, WsError> {
        if self.state != WsState::Open {
            return Err(WsError::InvalidState(self.state));
        }
        self.encode_client_frame(WsOpcode::Text, true, text.as_bytes())
    }

    /// Encodes a masked `Binary` frame for transmission. Requires [`WsState::Open`].
    pub fn send_binary(&mut self, data: &[u8]) -> Result<Vec<u8>, WsError> {
        if self.state != WsState::Open {
            return Err(WsError::InvalidState(self.state));
        }
        self.encode_client_frame(WsOpcode::Binary, true, data)
    }

    /// Encodes a masked `Ping` control frame (`payload.len() <= 125`).
    pub fn send_ping(&mut self, payload: &[u8]) -> Result<Vec<u8>, WsError> {
        if !matches!(self.state, WsState::Open | WsState::Closing) {
            return Err(WsError::InvalidState(self.state));
        }
        self.encode_client_frame(WsOpcode::Ping, true, payload)
    }

    /// Encodes a masked `Pong` control frame (`payload.len() <= 125`).
    pub fn send_pong(&mut self, payload: &[u8]) -> Result<Vec<u8>, WsError> {
        if !matches!(self.state, WsState::Open | WsState::Closing) {
            return Err(WsError::InvalidState(self.state));
        }
        self.encode_client_frame(WsOpcode::Pong, true, payload)
    }

    /// Initiates a clean WebSocket close handshake (`Open -> Closing`) and returns the
    /// masked `Close` wire frame.
    pub fn initiate_close(&mut self, code: u16, reason: &str) -> Result<Vec<u8>, WsError> {
        if self.state != WsState::Open {
            return Err(WsError::InvalidState(self.state));
        }
        if !is_valid_wire_close_code(code) {
            return Err(WsError::InvalidCloseCode(code));
        }
        let reason_bytes = reason.as_bytes();
        if 2 + reason_bytes.len() > MAX_CONTROL_PAYLOAD_BYTES {
            return Err(WsError::ControlFrameTooLarge(2 + reason_bytes.len()));
        }
        let mut payload = Vec::with_capacity(2 + reason_bytes.len());
        payload.extend_from_slice(&code.to_be_bytes());
        payload.extend_from_slice(reason_bytes);

        let wire = self.encode_client_frame(WsOpcode::Close, true, &payload)?;
        self.state = WsState::Closing;
        self.close_code = Some(code);
        self.close_reason = String::from(reason);
        Ok(wire)
    }

    /// Drains any automatically queued outbound frames (such as auto-`Pong` replies to server
    /// `Ping` frames or `Close` handshake acknowledgements).
    pub fn drain_outbound(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.outbound)
    }

    /// Feeds raw bytes received from the server into the client parser/state machine.
    ///
    /// - Rejects server frames with the MASK bit set (RFC 6455 §5.1).
    /// - Handles interleaved control frames (`Ping` -> auto-queues masked `Pong`, `Pong`, `Close`)
    ///   without disrupting in-progress fragmented data messages.
    /// - Reassembles fragmented `Text`/`Binary` messages and validates UTF-8 on `Text` frames.
    pub fn feed_server_bytes(&mut self, bytes: &[u8]) -> Result<Vec<WsEvent>, WsError> {
        if !matches!(self.state, WsState::Open | WsState::Closing) {
            return Err(WsError::InvalidState(self.state));
        }
        self.rx_buf.extend_from_slice(bytes);
        let mut events = Vec::new();

        while let Some((frame, consumed)) = WsFrame::decode(&self.rx_buf, self.max_message_bytes)? {
            self.rx_buf.drain(..consumed);

            if frame.mask.is_some() {
                return Err(WsError::UnexpectedMaskedServerFrame);
            }

            match frame.opcode {
                WsOpcode::Ping => {
                    // RFC 6455 §5.5.3: automatically enqueue masked Pong with identical payload.
                    let pong_wire =
                        self.encode_client_frame(WsOpcode::Pong, true, &frame.payload)?;
                    self.outbound.push(pong_wire);
                    events.push(WsEvent::Ping(frame.payload));
                }
                WsOpcode::Pong => {
                    events.push(WsEvent::Pong(frame.payload));
                }
                WsOpcode::Close => {
                    let (code, reason) = parse_close_payload(&frame.payload)?;
                    self.close_code = code;
                    self.close_reason = reason.clone();
                    if self.state == WsState::Open {
                        // Reply with a masked Close frame echoing the close code (or 1000).
                        let reply_code = code.unwrap_or(CLOSE_NORMAL);
                        let reply_wire = self.encode_client_frame(
                            WsOpcode::Close,
                            true,
                            &reply_code.to_be_bytes(),
                        )?;
                        self.outbound.push(reply_wire);
                    }
                    self.state = WsState::Closed;
                    events.push(WsEvent::Close { code, reason });
                    break;
                }
                WsOpcode::Text | WsOpcode::Binary => {
                    if self.frag_opcode.is_some() {
                        return Err(WsError::ExpectedContinuation);
                    }
                    if frame.fin {
                        events.push(finalize_data_message(frame.opcode, frame.payload)?);
                    } else {
                        self.frag_opcode = Some(frame.opcode);
                        self.frag_buf = frame.payload;
                    }
                }
                WsOpcode::Continuation => {
                    let Some(start_op) = self.frag_opcode else {
                        return Err(WsError::UnexpectedContinuation);
                    };
                    let new_len = self.frag_buf.len().saturating_add(frame.payload.len());
                    if new_len > self.max_message_bytes {
                        return Err(WsError::PayloadTooLarge {
                            size: new_len,
                            max: self.max_message_bytes,
                        });
                    }
                    self.frag_buf.extend_from_slice(&frame.payload);
                    if frame.fin {
                        self.frag_opcode = None;
                        let assembled = core::mem::take(&mut self.frag_buf);
                        events.push(finalize_data_message(start_op, assembled)?);
                    }
                }
            }
        }

        Ok(events)
    }
}

fn finalize_data_message(opcode: WsOpcode, payload: Vec<u8>) -> Result<WsEvent, WsError> {
    match opcode {
        WsOpcode::Text => {
            let text = String::from_utf8(payload).map_err(|_| WsError::InvalidUtf8)?;
            Ok(WsEvent::Text(text))
        }
        WsOpcode::Binary => Ok(WsEvent::Binary(payload)),
        _ => Err(WsError::MalformedFrame("non-data opcode in finalize")),
    }
}

fn parse_close_payload(payload: &[u8]) -> Result<(Option<u16>, String), WsError> {
    match payload.len() {
        0 => Ok((None, String::new())),
        1 => Err(WsError::InvalidClosePayload),
        _ => {
            let code = u16::from_be_bytes([payload[0], payload[1]]);
            if !is_valid_wire_close_code(code) {
                return Err(WsError::InvalidCloseCode(code));
            }
            let reason = core::str::from_utf8(&payload[2..])
                .map_err(|_| WsError::InvalidUtf8)?
                .to_string();
            Ok((Some(code), reason))
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn rfc6455_sec_websocket_accept_vector_and_handshake() {
        // Canonical RFC 6455 §1.3 / §4.2.2 test vector.
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let expected_accept = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
        assert_eq!(compute_sec_websocket_accept(key), expected_accept);
        assert!(verify_sec_websocket_accept(key, expected_accept));
        assert!(!verify_sec_websocket_accept(key, "wrongAcceptValue00000000000="));

        let mut client = WsClient::new(key, 0x1234_5678);
        assert_eq!(client.state(), WsState::Connecting);

        let req = client.build_handshake_request("server.example.com", "/chat", &["chat"]);
        assert!(req.contains("Upgrade: websocket\r\n"));
        assert!(req.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
        assert!(req.contains("Sec-WebSocket-Protocol: chat\r\n"));

        // Mismatched Sec-WebSocket-Accept must fail and remain Connecting.
        assert!(matches!(
            client.accept_handshake(
                101,
                &[
                    ("Upgrade", "websocket"),
                    ("Connection", "Upgrade"),
                    ("Sec-WebSocket-Accept", "invalid=="),
                ],
            ),
            Err(WsError::HandshakeFailed(_))
        ));
        assert_eq!(client.state(), WsState::Connecting);

        // Valid 101 handshake transitions Connecting -> Open.
        client
            .accept_handshake(
                101,
                &[
                    ("Upgrade", "WebSocket"),
                    ("Connection", "keep-alive, Upgrade"),
                    ("Sec-WebSocket-Accept", expected_accept),
                ],
            )
            .unwrap();
        assert_eq!(client.state(), WsState::Open);
    }

    #[test]
    fn masked_client_frame_round_trip_and_extended_lengths() {
        let mut client = WsClient::new("dGhlIHNhbXBsZSBub25jZQ==", 42);
        client
            .accept_handshake(
                101,
                &[
                    ("Upgrade", "websocket"),
                    ("Connection", "Upgrade"),
                    ("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
                ],
            )
            .unwrap();

        // Short text frame (< 126 bytes).
        let wire = client.send_text("hello kaleidoscope").unwrap();
        // MASK bit MUST be set on client-to-server frames (byte 1 bit 7).
        assert_ne!(wire[1] & 0x80, 0);
        let (decoded, consumed) = WsFrame::decode(&wire, DEFAULT_MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(consumed, wire.len());
        assert!(decoded.fin);
        assert_eq!(decoded.opcode, WsOpcode::Text);
        assert!(decoded.mask.is_some());
        assert_eq!(decoded.payload, b"hello kaleidoscope");

        // Medium binary frame (126..=65535 bytes -> 16-bit extended length).
        let medium = vec![0xABu8; 300];
        let wire_med = client.send_binary(&medium).unwrap();
        assert_eq!(wire_med[1] & 0x7F, 126);
        let (dec_med, consumed_med) = WsFrame::decode(&wire_med, DEFAULT_MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(consumed_med, wire_med.len());
        assert_eq!(dec_med.opcode, WsOpcode::Binary);
        assert_eq!(dec_med.payload, medium);
    }

    #[test]
    fn fragmented_utf8_reassembly_interleaved_ping_and_close_state_machine() {
        let mut client = WsClient::new("dGhlIHNhbXBsZSBub25jZQ==", 99);
        client
            .accept_handshake(
                101,
                &[
                    ("Upgrade", "websocket"),
                    ("Connection", "Upgrade"),
                    ("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
                ],
            )
            .unwrap();

        // Split a multi-byte UTF-8 character ("🚀" = F0 9F 9A 80) across two fragments,
        // and interleave a Ping control frame in the middle.
        let frag1 = WsFrame::new(false, WsOpcode::Text, b"hi \xF0\x9F".to_vec())
            .encode()
            .unwrap();
        let ping = WsFrame::new(true, WsOpcode::Ping, b"hb-1".to_vec())
            .encode()
            .unwrap();
        let frag2 = WsFrame::new(true, WsOpcode::Continuation, b"\x9A\x80!".to_vec())
            .encode()
            .unwrap();

        let mut stream = Vec::new();
        stream.extend_from_slice(&frag1);
        stream.extend_from_slice(&ping);
        stream.extend_from_slice(&frag2);

        // Feed byte-by-byte to exercise partial-frame buffering as well.
        let mut all_events = Vec::new();
        for b in &stream {
            let ev = client.feed_server_bytes(&[*b]).unwrap();
            all_events.extend(ev);
        }

        assert_eq!(
            all_events,
            vec![
                WsEvent::Ping(b"hb-1".to_vec()),
                WsEvent::Text(String::from("hi 🚀!")),
            ]
        );

        // Auto-Pong must have been queued, masked, with matching payload "hb-1".
        let outbound = client.drain_outbound();
        assert_eq!(outbound.len(), 1);
        let (pong, _) = WsFrame::decode(&outbound[0], DEFAULT_MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(pong.opcode, WsOpcode::Pong);
        assert!(pong.mask.is_some());
        assert_eq!(pong.payload, b"hb-1");

        // Client-initiated close: Open -> Closing -> Closed upon server Close echo.
        let close_wire = client.initiate_close(CLOSE_NORMAL, "bye").unwrap();
        assert_eq!(client.state(), WsState::Closing);
        let (close_frame, _) = WsFrame::decode(&close_wire, DEFAULT_MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(close_frame.opcode, WsOpcode::Close);
        assert!(close_frame.mask.is_some());

        // Sending text while Closing is rejected.
        assert_eq!(
            client.send_text("too late"),
            Err(WsError::InvalidState(WsState::Closing))
        );

        // Server responds with Close(1000, "bye") -> transitions Closing -> Closed.
        let mut srv_close_payload = CLOSE_NORMAL.to_be_bytes().to_vec();
        srv_close_payload.extend_from_slice(b"bye");
        let srv_close = WsFrame::new(true, WsOpcode::Close, srv_close_payload)
            .encode()
            .unwrap();
        let close_events = client.feed_server_bytes(&srv_close).unwrap();
        assert_eq!(client.state(), WsState::Closed);
        assert!(client.drain_outbound().is_empty());
        assert_eq!(
            close_events,
            vec![WsEvent::Close {
                code: Some(CLOSE_NORMAL),
                reason: String::from("bye"),
            }]
        );
    }

    #[test]
    fn malformed_frames_and_invalid_utf8_are_rejected() {
        // Non-zero RSV1 bit.
        assert_eq!(
            WsFrame::decode(&[0xC1, 0x00], DEFAULT_MAX_MESSAGE_BYTES),
            Err(WsError::ReservedBitsSet(0x04))
        );
        // Reserved opcode 0x3.
        assert_eq!(
            WsFrame::decode(&[0x83, 0x00], DEFAULT_MAX_MESSAGE_BYTES),
            Err(WsError::InvalidOpcode(0x03))
        );
        // Fragmented Ping (FIN=0, opcode=0x9).
        assert_eq!(
            WsFrame::decode(&[0x09, 0x00], DEFAULT_MAX_MESSAGE_BYTES),
            Err(WsError::FragmentedControlFrame)
        );
        // Control frame > 125 bytes (len7=126, extended=126).
        assert_eq!(
            WsFrame::decode(&[0x89, 126, 0x00, 126], DEFAULT_MAX_MESSAGE_BYTES),
            Err(WsError::ControlFrameTooLarge(126))
        );
        // Non-minimal 16-bit length encoding for 10 bytes.
        assert_eq!(
            WsFrame::decode(&[0x82, 126, 0x00, 10], DEFAULT_MAX_MESSAGE_BYTES),
            Err(WsError::NonMinimalLength)
        );

        // Open client rejects masked server frame, unexpected continuation, and invalid UTF-8 text.
        let make_open = || {
            let mut c = WsClient::new("dGhlIHNhbXBsZSBub25jZQ==", 7);
            c.accept_handshake(
                101,
                &[
                    ("Upgrade", "websocket"),
                    ("Connection", "Upgrade"),
                    ("Sec-WebSocket-Accept", "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="),
                ],
            )
            .unwrap();
            c
        };

        let masked_srv = WsFrame::masked(true, WsOpcode::Text, [1, 2, 3, 4], b"bad".to_vec())
            .encode()
            .unwrap();
        assert_eq!(
            make_open().feed_server_bytes(&masked_srv),
            Err(WsError::UnexpectedMaskedServerFrame)
        );

        let stray_cont = WsFrame::new(true, WsOpcode::Continuation, b"orphan".to_vec())
            .encode()
            .unwrap();
        assert_eq!(
            make_open().feed_server_bytes(&stray_cont),
            Err(WsError::UnexpectedContinuation)
        );

        let bad_utf8 = WsFrame::new(true, WsOpcode::Text, vec![0xFF, 0xFE])
            .encode()
            .unwrap();
        assert_eq!(
            make_open().feed_server_bytes(&bad_utf8),
            Err(WsError::InvalidUtf8)
        );

        // Invalid wire close code (1005 is reserved and forbidden on the wire).
        let bad_close = WsFrame::new(true, WsOpcode::Close, 1005u16.to_be_bytes().to_vec())
            .encode()
            .unwrap();
        assert_eq!(
            make_open().feed_server_bytes(&bad_close),
            Err(WsError::InvalidCloseCode(1005))
        );

        // Server-initiated Close while Open automatically queues a masked Close reply and transitions to Closed.
        let mut open_client = make_open();
        let mut srv_going_away = CLOSE_GOING_AWAY.to_be_bytes().to_vec();
        srv_going_away.extend_from_slice(b"restarting");
        let srv_close_wire = WsFrame::new(true, WsOpcode::Close, srv_going_away)
            .encode()
            .unwrap();
        let evs = open_client.feed_server_bytes(&srv_close_wire).unwrap();
        assert_eq!(open_client.state(), WsState::Closed);
        assert_eq!(
            evs,
            vec![WsEvent::Close {
                code: Some(CLOSE_GOING_AWAY),
                reason: String::from("restarting"),
            }]
        );
        let reply = open_client.drain_outbound();
        assert_eq!(reply.len(), 1);
        let (reply_frame, _) = WsFrame::decode(&reply[0], DEFAULT_MAX_MESSAGE_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(reply_frame.opcode, WsOpcode::Close);
        assert!(reply_frame.mask.is_some());
        assert_eq!(reply_frame.payload, CLOSE_GOING_AWAY.to_be_bytes());
    }
}
