// SPDX-License-Identifier: GPL-3.0-only
//! Modern HTTP/2 (RFC 9113) frame codec & weighted stream multiplexer (`H2Mux`)
//! plus QUIC / HTTP/3 (RFC 9000 / RFC 9114) 0-RTT resumption, CID-rotating
//! connection migration, and head-of-line-free stream loss recovery (`H3Session`).
//!
//! Pure `#![no_std]` + `alloc` sans-I/O state machines designed for Kaleidoscope.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

// ============================================================================
// Part 1: RFC 9113 HTTP/2 Frame Codec & HPACK Static Table
// ============================================================================

/// RFC 9113 Section 6.5.2 default initial flow-control window size (65,535 bytes).
pub const DEFAULT_INITIAL_WINDOW: u32 = 65_535;
/// RFC 9113 Section 6.9.1 maximum flow-control window size (2^31 - 1).
pub const MAX_WINDOW_SIZE: i64 = 0x7fff_ffff;
/// RFC 9113 Section 4.2 default maximum frame payload size (16 KiB).
pub const DEFAULT_MAX_FRAME_SIZE: usize = 16_384;
/// RFC 9113 Section 4.1 maximum 24-bit frame length field.
pub const MAX_FRAME_PAYLOAD_LEN: u32 = 0x00ff_ffff;
/// Length of an RFC 9113 HTTP/2 frame header in bytes.
pub const H2_FRAME_HEADER_LEN: usize = 9;

// Frame flags
pub const FLAG_END_STREAM: u8 = 0x01;
pub const FLAG_ACK: u8 = 0x01;
pub const FLAG_END_HEADERS: u8 = 0x04;
pub const FLAG_PADDED: u8 = 0x08;
pub const FLAG_PRIORITY: u8 = 0x20;

// SETTINGS identifiers (RFC 9113 Section 6.5.2)
pub const SETTINGS_HEADER_TABLE_SIZE: u16 = 0x01;
pub const SETTINGS_ENABLE_PUSH: u16 = 0x02;
pub const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 0x03;
pub const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 0x04;
pub const SETTINGS_MAX_FRAME_SIZE: u16 = 0x05;
pub const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 0x06;

/// RFC 9113 Section 7 HTTP/2 error codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum H2ErrorCode {
    NoError = 0x0,
    ProtocolError = 0x1,
    InternalError = 0x2,
    FlowControlError = 0x3,
    SettingsTimeout = 0x4,
    StreamClosed = 0x5,
    FrameSizeError = 0x6,
    RefusedStream = 0x7,
    Cancel = 0x8,
    CompressionError = 0x9,
}

impl H2ErrorCode {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0x0 => Self::NoError,
            0x1 => Self::ProtocolError,
            0x2 => Self::InternalError,
            0x3 => Self::FlowControlError,
            0x4 => Self::SettingsTimeout,
            0x5 => Self::StreamClosed,
            0x6 => Self::FrameSizeError,
            0x7 => Self::RefusedStream,
            0x8 => Self::Cancel,
            0x9 => Self::CompressionError,
            _ => Self::InternalError,
        }
    }
}

/// RFC 9113 Section 6 HTTP/2 frame types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum H2FrameType {
    Data = 0x00,
    Headers = 0x01,
    Priority = 0x02,
    RstStream = 0x03,
    Settings = 0x04,
    Ping = 0x06,
    GoAway = 0x07,
    WindowUpdate = 0x08,
}

impl H2FrameType {
    pub fn from_u8(raw: u8) -> Result<Self, H2MuxError> {
        match raw {
            0x00 => Ok(Self::Data),
            0x01 => Ok(Self::Headers),
            0x02 => Ok(Self::Priority),
            0x03 => Ok(Self::RstStream),
            0x04 => Ok(Self::Settings),
            0x06 => Ok(Self::Ping),
            0x07 => Ok(Self::GoAway),
            0x08 => Ok(Self::WindowUpdate),
            other => Err(H2MuxError::UnknownFrameType(other)),
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// RFC 9113 Section 4.1 9-byte HTTP/2 frame header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H2FrameHeader {
    /// 24-bit payload length.
    pub length: u32,
    /// Frame type byte.
    pub frame_type: H2FrameType,
    /// Type-specific flags byte.
    pub flags: u8,
    /// 31-bit stream identifier (R bit is always cleared).
    pub stream_id: u32,
}

impl H2FrameHeader {
    pub const fn new(length: u32, frame_type: H2FrameType, flags: u8, stream_id: u32) -> Self {
        Self {
            length: length & MAX_FRAME_PAYLOAD_LEN,
            frame_type,
            flags,
            stream_id: stream_id & 0x7fff_ffff,
        }
    }

    /// Encodes the header into its exact 9-byte big-endian wire representation.
    pub fn encode(&self) -> Result<[u8; H2_FRAME_HEADER_LEN], H2MuxError> {
        if self.length > MAX_FRAME_PAYLOAD_LEN {
            return Err(H2MuxError::FrameTooLarge(self.length as usize));
        }
        let len_bytes = self.length.to_be_bytes();
        let sid_bytes = (self.stream_id & 0x7fff_ffff).to_be_bytes();
        Ok([
            len_bytes[1],
            len_bytes[2],
            len_bytes[3],
            self.frame_type.as_u8(),
            self.flags,
            sid_bytes[0],
            sid_bytes[1],
            sid_bytes[2],
            sid_bytes[3],
        ])
    }

    /// Decodes a 9-byte big-endian wire header, ignoring the reserved R bit.
    pub fn decode(bytes: &[u8]) -> Result<Self, H2MuxError> {
        if bytes.len() < H2_FRAME_HEADER_LEN {
            return Err(H2MuxError::TruncatedFrame);
        }
        let length = ((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | (bytes[2] as u32);
        let frame_type = H2FrameType::from_u8(bytes[3])?;
        let flags = bytes[4];
        let stream_id = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) & 0x7fff_ffff;
        Ok(Self {
            length,
            frame_type,
            flags,
            stream_id,
        })
    }
}

/// A complete HTTP/2 frame (9-byte header + payload bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H2Frame {
    pub header: H2FrameHeader,
    pub payload: Vec<u8>,
}

impl H2Frame {
    pub fn new(frame_type: H2FrameType, flags: u8, stream_id: u32, payload: Vec<u8>) -> Self {
        let header = H2FrameHeader::new(payload.len() as u32, frame_type, flags, stream_id);
        Self { header, payload }
    }

    pub fn data(stream_id: u32, data: Vec<u8>, end_stream: bool) -> Self {
        let flags = if end_stream { FLAG_END_STREAM } else { 0 };
        Self::new(H2FrameType::Data, flags, stream_id, data)
    }

    pub fn headers(stream_id: u32, header_block: Vec<u8>, end_stream: bool) -> Self {
        let mut flags = FLAG_END_HEADERS;
        if end_stream {
            flags |= FLAG_END_STREAM;
        }
        Self::new(H2FrameType::Headers, flags, stream_id, header_block)
    }

    pub fn priority(stream_id: u32, priority: H2StreamPriority) -> Self {
        let mut dep = priority.dependency & 0x7fff_ffff;
        if priority.exclusive {
            dep |= 0x8000_0000;
        }
        let mut payload = Vec::with_capacity(5);
        payload.extend_from_slice(&dep.to_be_bytes());
        payload.push(priority.wire_weight());
        Self::new(H2FrameType::Priority, 0, stream_id, payload)
    }

    pub fn rst_stream(stream_id: u32, code: H2ErrorCode) -> Self {
        Self::new(
            H2FrameType::RstStream,
            0,
            stream_id,
            (code as u32).to_be_bytes().to_vec(),
        )
    }

    pub fn settings(params: &[(u16, u32)]) -> Self {
        let mut payload = Vec::with_capacity(params.len() * 6);
        for &(id, val) in params {
            payload.extend_from_slice(&id.to_be_bytes());
            payload.extend_from_slice(&val.to_be_bytes());
        }
        Self::new(H2FrameType::Settings, 0, 0, payload)
    }

    pub fn settings_ack() -> Self {
        Self::new(H2FrameType::Settings, FLAG_ACK, 0, Vec::new())
    }

    pub fn ping(opaque: [u8; 8], ack: bool) -> Self {
        let flags = if ack { FLAG_ACK } else { 0 };
        Self::new(H2FrameType::Ping, flags, 0, opaque.to_vec())
    }

    pub fn goaway(last_stream_id: u32, code: H2ErrorCode, debug_data: &[u8]) -> Self {
        let mut payload = Vec::with_capacity(8 + debug_data.len());
        payload.extend_from_slice(&(last_stream_id & 0x7fff_ffff).to_be_bytes());
        payload.extend_from_slice(&(code as u32).to_be_bytes());
        payload.extend_from_slice(debug_data);
        Self::new(H2FrameType::GoAway, 0, 0, payload)
    }

    pub fn window_update(stream_id: u32, increment: u32) -> Self {
        let inc = increment & 0x7fff_ffff;
        Self::new(
            H2FrameType::WindowUpdate,
            0,
            stream_id,
            inc.to_be_bytes().to_vec(),
        )
    }

    /// Serializes the full frame (9-byte header + payload) into `out`.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), H2MuxError> {
        if self.payload.len() > MAX_FRAME_PAYLOAD_LEN as usize {
            return Err(H2MuxError::FrameTooLarge(self.payload.len()));
        }
        let mut hdr = self.header;
        hdr.length = self.payload.len() as u32;
        let wire = hdr.encode()?;
        out.extend_from_slice(&wire);
        out.extend_from_slice(&self.payload);
        Ok(())
    }

    /// Decodes a single frame from `bytes`, enforcing `max_frame_size`.
    /// Returns `(frame, total_bytes_consumed)`.
    pub fn decode(bytes: &[u8], max_frame_size: usize) -> Result<(Self, usize), H2MuxError> {
        let header = H2FrameHeader::decode(bytes)?;
        let len = header.length as usize;
        if len > max_frame_size {
            return Err(H2MuxError::FrameTooLarge(len));
        }
        let total = H2_FRAME_HEADER_LEN + len;
        if bytes.len() < total {
            return Err(H2MuxError::TruncatedFrame);
        }
        let payload = bytes[H2_FRAME_HEADER_LEN..total].to_vec();
        Ok((Self { header, payload }, total))
    }
}

// ============================================================================
// HPACK Static Table (RFC 7541 Appendix A) — O(1) Index & Name/Value Lookup
// ============================================================================

/// Complete 61-entry RFC 7541 Appendix A HPACK static table (1-based index = slot + 1).
pub const HPACK_STATIC_TABLE: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// Result of an O(1) HPACK static table lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HpackStaticMatch {
    /// Both header name and value match static table entry `index` (1-based).
    Exact(u8),
    /// Only header name matches static table entry `index` (1-based).
    NameOnly(u8),
    /// Header name is not present in the static table.
    None,
}

/// O(1) lookup by 1-based RFC 7541 static table index (1..=61).
#[inline]
pub fn hpack_static_get(index: u8) -> Option<(&'static str, &'static str)> {
    if index == 0 || (index as usize) > HPACK_STATIC_TABLE.len() {
        None
    } else {
        Some(HPACK_STATIC_TABLE[(index - 1) as usize])
    }
}

/// O(1) lookup by `(name, value)` in the HPACK static table.
/// Covers `:method`, `:scheme`, `:path`, `:status`, `content-type`, `cache-control`,
/// `etag`, `accept-encoding`, and all other RFC 7541 Appendix A entries.
#[inline]
pub fn hpack_static_lookup(name: &str, value: &str) -> HpackStaticMatch {
    match name {
        ":authority" => HpackStaticMatch::NameOnly(1),
        ":method" => match value {
            "GET" => HpackStaticMatch::Exact(2),
            "POST" => HpackStaticMatch::Exact(3),
            _ => HpackStaticMatch::NameOnly(2),
        },
        ":path" => match value {
            "/" => HpackStaticMatch::Exact(4),
            "/index.html" => HpackStaticMatch::Exact(5),
            _ => HpackStaticMatch::NameOnly(4),
        },
        ":scheme" => match value {
            "http" => HpackStaticMatch::Exact(6),
            "https" => HpackStaticMatch::Exact(7),
            _ => HpackStaticMatch::NameOnly(6),
        },
        ":status" => match value {
            "200" => HpackStaticMatch::Exact(8),
            "204" => HpackStaticMatch::Exact(9),
            "206" => HpackStaticMatch::Exact(10),
            "304" => HpackStaticMatch::Exact(11),
            "400" => HpackStaticMatch::Exact(12),
            "404" => HpackStaticMatch::Exact(13),
            "500" => HpackStaticMatch::Exact(14),
            _ => HpackStaticMatch::NameOnly(8),
        },
        "accept-charset" => HpackStaticMatch::NameOnly(15),
        "accept-encoding" => match value {
            "gzip, deflate" => HpackStaticMatch::Exact(16),
            _ => HpackStaticMatch::NameOnly(16),
        },
        "accept-language" => HpackStaticMatch::NameOnly(17),
        "accept-ranges" => HpackStaticMatch::NameOnly(18),
        "accept" => HpackStaticMatch::NameOnly(19),
        "access-control-allow-origin" => HpackStaticMatch::NameOnly(20),
        "age" => HpackStaticMatch::NameOnly(21),
        "allow" => HpackStaticMatch::NameOnly(22),
        "authorization" => HpackStaticMatch::NameOnly(23),
        "cache-control" => HpackStaticMatch::NameOnly(24),
        "content-disposition" => HpackStaticMatch::NameOnly(25),
        "content-encoding" => HpackStaticMatch::NameOnly(26),
        "content-language" => HpackStaticMatch::NameOnly(27),
        "content-length" => HpackStaticMatch::NameOnly(28),
        "content-location" => HpackStaticMatch::NameOnly(29),
        "content-range" => HpackStaticMatch::NameOnly(30),
        "content-type" => HpackStaticMatch::NameOnly(31),
        "cookie" => HpackStaticMatch::NameOnly(32),
        "date" => HpackStaticMatch::NameOnly(33),
        "etag" => HpackStaticMatch::NameOnly(34),
        "expect" => HpackStaticMatch::NameOnly(35),
        "expires" => HpackStaticMatch::NameOnly(36),
        "from" => HpackStaticMatch::NameOnly(37),
        "host" => HpackStaticMatch::NameOnly(38),
        "if-match" => HpackStaticMatch::NameOnly(39),
        "if-modified-since" => HpackStaticMatch::NameOnly(40),
        "if-none-match" => HpackStaticMatch::NameOnly(41),
        "if-range" => HpackStaticMatch::NameOnly(42),
        "if-unmodified-since" => HpackStaticMatch::NameOnly(43),
        "last-modified" => HpackStaticMatch::NameOnly(44),
        "link" => HpackStaticMatch::NameOnly(45),
        "location" => HpackStaticMatch::NameOnly(46),
        "max-forwards" => HpackStaticMatch::NameOnly(47),
        "proxy-authenticate" => HpackStaticMatch::NameOnly(48),
        "proxy-authorization" => HpackStaticMatch::NameOnly(49),
        "range" => HpackStaticMatch::NameOnly(50),
        "referer" => HpackStaticMatch::NameOnly(51),
        "refresh" => HpackStaticMatch::NameOnly(52),
        "retry-after" => HpackStaticMatch::NameOnly(53),
        "server" => HpackStaticMatch::NameOnly(54),
        "set-cookie" => HpackStaticMatch::NameOnly(55),
        "strict-transport-security" => HpackStaticMatch::NameOnly(56),
        "transfer-encoding" => HpackStaticMatch::NameOnly(57),
        "user-agent" => HpackStaticMatch::NameOnly(58),
        "vary" => HpackStaticMatch::NameOnly(59),
        "via" => HpackStaticMatch::NameOnly(60),
        "www-authenticate" => HpackStaticMatch::NameOnly(61),
        _ => HpackStaticMatch::None,
    }
}

fn encode_hpack_int(out: &mut Vec<u8>, prefix_bits: u8, prefix_mask: u8, value: usize) {
    let max_prefix = (1usize << prefix_bits) - 1;
    if value < max_prefix {
        out.push(prefix_mask | (value as u8));
    } else {
        out.push(prefix_mask | (max_prefix as u8));
        let mut rem = value - max_prefix;
        while rem >= 128 {
            out.push(((rem & 0x7f) as u8) | 0x80);
            rem >>= 7;
        }
        out.push(rem as u8);
    }
}

fn decode_hpack_int(input: &[u8], pos: &mut usize, prefix_bits: u8) -> Result<usize, H2MuxError> {
    if *pos >= input.len() {
        return Err(H2MuxError::HpackError);
    }
    let max_prefix = (1usize << prefix_bits) - 1;
    let first = (input[*pos] as usize) & max_prefix;
    *pos += 1;
    if first < max_prefix {
        return Ok(first);
    }
    let mut value = max_prefix;
    let mut shift = 0u32;
    loop {
        if *pos >= input.len() || shift >= 28 {
            return Err(H2MuxError::HpackError);
        }
        let b = input[*pos];
        *pos += 1;
        value = value
            .checked_add(((b & 0x7f) as usize) << shift)
            .ok_or(H2MuxError::HpackError)?;
        if (b & 0x80) == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

fn encode_hpack_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    encode_hpack_int(out, 7, 0x00, bytes.len());
    out.extend_from_slice(bytes);
}

fn decode_hpack_str(input: &[u8], pos: &mut usize) -> Result<String, H2MuxError> {
    if *pos >= input.len() {
        return Err(H2MuxError::HpackError);
    }
    let huffman = (input[*pos] & 0x80) != 0;
    if huffman {
        return Err(H2MuxError::HpackError);
    }
    let len = decode_hpack_int(input, pos, 7)?;
    if *pos + len > input.len() {
        return Err(H2MuxError::HpackError);
    }
    let slice = &input[*pos..*pos + len];
    *pos += len;
    let text = core::str::from_utf8(slice).map_err(|_| H2MuxError::HpackError)?;
    Ok(text.to_string())
}

/// Encodes headers using RFC 7541 static indexed & literal-without-indexing representations.
pub fn hpack_encode_headers(headers: &[(&str, &str)], out: &mut Vec<u8>) {
    for &(name, value) in headers {
        match hpack_static_lookup(name, value) {
            HpackStaticMatch::Exact(idx) => {
                // Indexed Header Field Representation (Section 6.1): 1xxxxxxx
                encode_hpack_int(out, 7, 0x80, idx as usize);
            }
            HpackStaticMatch::NameOnly(idx) => {
                // Literal Header Field without Indexing — Indexed Name (Section 6.2.2): 0000xxxx
                encode_hpack_int(out, 4, 0x00, idx as usize);
                encode_hpack_str(out, value);
            }
            HpackStaticMatch::None => {
                // Literal Header Field without Indexing — New Name (Section 6.2.2): 0x00
                out.push(0x00);
                encode_hpack_str(out, name);
                encode_hpack_str(out, value);
            }
        }
    }
}

/// Decodes a static-table HPACK header block produced by `hpack_encode_headers`.
pub fn hpack_decode_headers(input: &[u8]) -> Result<Vec<(String, String)>, H2MuxError> {
    let mut pos = 0usize;
    let mut headers = Vec::new();
    while pos < input.len() {
        let first = input[pos];
        if (first & 0x80) != 0 {
            let idx = decode_hpack_int(input, &mut pos, 7)?;
            if idx == 0 || idx > HPACK_STATIC_TABLE.len() {
                return Err(H2MuxError::HpackError);
            }
            let (name, value) = HPACK_STATIC_TABLE[idx - 1];
            headers.push((name.to_string(), value.to_string()));
        } else if (first & 0xf0) == 0x00 || (first & 0xf0) == 0x10 {
            let idx = decode_hpack_int(input, &mut pos, 4)?;
            let name = if idx == 0 {
                decode_hpack_str(input, &mut pos)?
            } else if idx <= HPACK_STATIC_TABLE.len() {
                HPACK_STATIC_TABLE[idx - 1].0.to_string()
            } else {
                return Err(H2MuxError::HpackError);
            };
            let value = decode_hpack_str(input, &mut pos)?;
            headers.push((name, value));
        } else {
            return Err(H2MuxError::HpackError);
        }
    }
    Ok(headers)
}

// ============================================================================
// Part 2: HTTP/2 Stream Multiplexer (`H2Mux`)
// ============================================================================

/// RFC 9113 Section 5.1 stream lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H2StreamState {
    Idle,
    Open,
    HalfClosedLocal,
    HalfClosedRemote,
    Closed,
}

/// RFC 9113 stream priority (weight 1..=256, optional dependency stream ID).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H2StreamPriority {
    /// Effective scheduling weight in `1..=256` (wire value + 1).
    pub weight: u16,
    /// Optional parent stream dependency (0 = root).
    pub dependency: u32,
    /// Exclusive dependency flag.
    pub exclusive: bool,
}

impl H2StreamPriority {
    pub const DEFAULT_WEIGHT: u16 = 16;

    pub fn new(weight: u16, dependency: u32, exclusive: bool) -> Self {
        Self {
            weight: weight.clamp(1, 256),
            dependency: dependency & 0x7fff_ffff,
            exclusive,
        }
    }

    pub fn from_wire(dep_word: u32, wire_weight: u8) -> Self {
        Self {
            weight: (wire_weight as u16) + 1,
            dependency: dep_word & 0x7fff_ffff,
            exclusive: (dep_word & 0x8000_0000) != 0,
        }
    }

    pub fn wire_weight(self) -> u8 {
        (self.weight.clamp(1, 256) - 1) as u8
    }
}

impl Default for H2StreamPriority {
    fn default() -> Self {
        Self::new(Self::DEFAULT_WEIGHT, 0, false)
    }
}

/// Events emitted by `H2Mux` when decoding peer frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum H2MuxEvent {
    Headers {
        stream_id: u32,
        headers: Vec<(String, String)>,
        end_stream: bool,
    },
    Data {
        stream_id: u32,
        data: Vec<u8>,
        end_stream: bool,
    },
    Priority {
        stream_id: u32,
        priority: H2StreamPriority,
    },
    RstStream {
        stream_id: u32,
        code: H2ErrorCode,
    },
    Settings {
        params: Vec<(u16, u32)>,
    },
    SettingsAck,
    PingAck {
        opaque: [u8; 8],
    },
    GoAway {
        last_stream_id: u32,
        code: H2ErrorCode,
    },
    WindowUpdate {
        stream_id: u32,
        increment: u32,
    },
}

/// Errors returned by `H2Frame` / `H2Mux`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H2MuxError {
    TruncatedFrame,
    UnknownFrameType(u8),
    FrameTooLarge(usize),
    ProtocolError,
    FlowControlError,
    InvalidStreamId(u32),
    StreamClosed(u32),
    GoingAway,
    HpackError,
}

struct MuxStream {
    state: H2StreamState,
    priority: H2StreamPriority,
    send_window: i64,
    recv_window: i64,
    pending_headers: Option<(Vec<u8>, bool)>,
    pending_data: VecDeque<u8>,
    end_after_data: bool,
    /// Deficit counter for weighted deficit round-robin TX scheduling (in bytes).
    deficit: i64,
}

impl MuxStream {
    fn new(
        state: H2StreamState,
        priority: H2StreamPriority,
        send_window: i64,
        recv_window: i64,
    ) -> Self {
        Self {
            state,
            priority,
            send_window,
            recv_window,
            pending_headers: None,
            pending_data: VecDeque::new(),
            end_after_data: false,
            deficit: 0,
        }
    }

    fn has_pending_tx(&self, conn_send_window: i64) -> bool {
        if self.state == H2StreamState::Closed || self.state == H2StreamState::HalfClosedLocal {
            return false;
        }
        if self.pending_headers.is_some() {
            return true;
        }
        if !self.pending_data.is_empty() {
            return self.send_window > 0 && conn_send_window > 0;
        }
        self.end_after_data
    }
}

/// RFC 9113 HTTP/2 Stream Multiplexer with per-stream + connection flow control
/// and weighted deficit round-robin (WDRR) TX scheduling.
pub struct H2Mux {
    is_client: bool,
    next_stream_id: u32,
    conn_send_window: i64,
    conn_recv_window: i64,
    peer_initial_window: i64,
    local_initial_window: i64,
    peer_max_frame_size: usize,
    local_max_frame_size: usize,
    /// Base quantum (bytes per weight unit) for WDRR scheduling.
    wdrr_quantum_unit: i64,
    streams: BTreeMap<u32, MuxStream>,
    /// Round-robin ring of stream IDs eligible for WDRR scheduling.
    sched_ring: VecDeque<u32>,
    /// High-priority control frame TX queue (`SETTINGS`, `PING`, `WINDOW_UPDATE`, etc.).
    control_tx: VecDeque<H2Frame>,
    /// Incoming events for the caller.
    events: VecDeque<H2MuxEvent>,
    /// Peer `GOAWAY` last stream ID if received.
    peer_goaway: Option<u32>,
}

impl H2Mux {
    /// Creates a client-side multiplexer (initiates odd stream IDs: 1, 3, 5, ...).
    pub fn new_client() -> Self {
        Self::new(true)
    }

    /// Creates a server-side multiplexer (initiates even stream IDs: 2, 4, 6, ...).
    pub fn new_server() -> Self {
        Self::new(false)
    }

    fn new(is_client: bool) -> Self {
        Self {
            is_client,
            next_stream_id: if is_client { 1 } else { 2 },
            conn_send_window: DEFAULT_INITIAL_WINDOW as i64,
            conn_recv_window: DEFAULT_INITIAL_WINDOW as i64,
            peer_initial_window: DEFAULT_INITIAL_WINDOW as i64,
            local_initial_window: DEFAULT_INITIAL_WINDOW as i64,
            peer_max_frame_size: DEFAULT_MAX_FRAME_SIZE,
            local_max_frame_size: DEFAULT_MAX_FRAME_SIZE,
            wdrr_quantum_unit: 64,
            streams: BTreeMap::new(),
            sched_ring: VecDeque::new(),
            control_tx: VecDeque::new(),
            events: VecDeque::new(),
            peer_goaway: None,
        }
    }

    pub fn conn_send_window(&self) -> i64 {
        self.conn_send_window
    }

    pub fn conn_recv_window(&self) -> i64 {
        self.conn_recv_window
    }

    pub fn peer_max_frame_size(&self) -> usize {
        self.peer_max_frame_size
    }

    pub fn set_wdrr_quantum_unit(&mut self, bytes_per_weight: i64) {
        self.wdrr_quantum_unit = bytes_per_weight.max(1);
    }

    pub fn stream_send_window(&self, stream_id: u32) -> Option<i64> {
        self.streams.get(&stream_id).map(|s| s.send_window)
    }

    pub fn stream_recv_window(&self, stream_id: u32) -> Option<i64> {
        self.streams.get(&stream_id).map(|s| s.recv_window)
    }

    pub fn stream_state(&self, stream_id: u32) -> Option<H2StreamState> {
        self.streams.get(&stream_id).map(|s| s.state)
    }

    pub fn stream_priority(&self, stream_id: u32) -> Option<H2StreamPriority> {
        self.streams.get(&stream_id).map(|s| s.priority)
    }

    /// Opens a new locally-initiated stream with HPACK-encoded headers and priority weight.
    pub fn open_stream(
        &mut self,
        headers: &[(&str, &str)],
        weight: u16,
        end_stream: bool,
    ) -> Result<u32, H2MuxError> {
        if self.peer_goaway.is_some() {
            return Err(H2MuxError::GoingAway);
        }
        let stream_id = self.next_stream_id;
        if stream_id > 0x7fff_fffd {
            return Err(H2MuxError::InvalidStreamId(stream_id));
        }
        self.next_stream_id += 2;

        let mut block = Vec::new();
        hpack_encode_headers(headers, &mut block);

        let mut stream = MuxStream::new(
            H2StreamState::Open,
            H2StreamPriority::new(weight, 0, false),
            self.peer_initial_window,
            self.local_initial_window,
        );
        stream.pending_headers = Some((block, end_stream));
        self.streams.insert(stream_id, stream);
        self.sched_ring.push_back(stream_id);
        Ok(stream_id)
    }

    /// Queues `DATA` payload bytes for an open stream.
    pub fn send_data(
        &mut self,
        stream_id: u32,
        data: &[u8],
        end_stream: bool,
    ) -> Result<(), H2MuxError> {
        let stream = self
            .streams
            .get_mut(&stream_id)
            .ok_or(H2MuxError::InvalidStreamId(stream_id))?;
        if stream.state == H2StreamState::Closed || stream.state == H2StreamState::HalfClosedLocal {
            return Err(H2MuxError::StreamClosed(stream_id));
        }
        stream.pending_data.extend(data.iter().copied());
        if end_stream {
            stream.end_after_data = true;
        }
        if !self.sched_ring.contains(&stream_id) {
            self.sched_ring.push_back(stream_id);
        }
        Ok(())
    }

    /// Updates a stream's priority weight/dependency and queues a `PRIORITY` frame.
    pub fn set_stream_priority(
        &mut self,
        stream_id: u32,
        priority: H2StreamPriority,
    ) -> Result<(), H2MuxError> {
        if stream_id == 0 || priority.dependency == stream_id {
            return Err(H2MuxError::ProtocolError);
        }
        if let Some(stream) = self.streams.get_mut(&stream_id) {
            stream.priority = priority;
        }
        self.control_tx
            .push_back(H2Frame::priority(stream_id, priority));
        Ok(())
    }

    pub fn send_settings(&mut self, params: &[(u16, u32)]) {
        for &(id, val) in params {
            if id == SETTINGS_INITIAL_WINDOW_SIZE && (val as i64) <= MAX_WINDOW_SIZE {
                self.local_initial_window = val as i64;
            } else if id == SETTINGS_MAX_FRAME_SIZE
                && (val as usize) >= DEFAULT_MAX_FRAME_SIZE
                && val <= MAX_FRAME_PAYLOAD_LEN
            {
                self.local_max_frame_size = val as usize;
            }
        }
        self.control_tx.push_back(H2Frame::settings(params));
    }

    pub fn send_ping(&mut self, opaque: [u8; 8]) {
        self.control_tx.push_back(H2Frame::ping(opaque, false));
    }

    pub fn send_rst_stream(&mut self, stream_id: u32, code: H2ErrorCode) -> Result<(), H2MuxError> {
        if stream_id == 0 {
            return Err(H2MuxError::ProtocolError);
        }
        if let Some(stream) = self.streams.get_mut(&stream_id) {
            stream.state = H2StreamState::Closed;
            stream.pending_headers = None;
            stream.pending_data.clear();
            stream.end_after_data = false;
        }
        self.control_tx
            .push_back(H2Frame::rst_stream(stream_id, code));
        Ok(())
    }

    pub fn send_goaway(&mut self, last_stream_id: u32, code: H2ErrorCode, debug_data: &[u8]) {
        self.control_tx
            .push_back(H2Frame::goaway(last_stream_id, code, debug_data));
    }

    /// Grants receive flow-control credit for a stream (and the connection) by emitting
    /// `WINDOW_UPDATE` frames and replenishing the local receive windows.
    pub fn ack_recv(&mut self, stream_id: u32, bytes: u32) -> Result<(), H2MuxError> {
        if bytes == 0 || (bytes as i64) > MAX_WINDOW_SIZE {
            return Err(H2MuxError::ProtocolError);
        }
        let next_conn = self.conn_recv_window + (bytes as i64);
        if next_conn > MAX_WINDOW_SIZE {
            return Err(H2MuxError::FlowControlError);
        }
        if stream_id != 0 {
            let stream = self
                .streams
                .get_mut(&stream_id)
                .ok_or(H2MuxError::InvalidStreamId(stream_id))?;
            let next_stream = stream.recv_window + (bytes as i64);
            if next_stream > MAX_WINDOW_SIZE {
                return Err(H2MuxError::FlowControlError);
            }
            stream.recv_window = next_stream;
            self.control_tx
                .push_back(H2Frame::window_update(stream_id, bytes));
        }
        self.conn_recv_window = next_conn;
        self.control_tx.push_back(H2Frame::window_update(0, bytes));
        Ok(())
    }

    /// Selects and returns the next frame to transmit.
    ///
    /// Control frames are emitted first; active streams are scheduled using
    /// Weighted Deficit Round-Robin (WDRR) based on each stream's priority weight
    /// while strictly honoring both per-stream and connection send windows.
    pub fn poll_tx_frame(&mut self) -> Option<H2Frame> {
        if let Some(ctrl) = self.control_tx.pop_front() {
            return Some(ctrl);
        }

        let ring_len = self.sched_ring.len();
        if ring_len == 0 {
            return None;
        }

        // First pass: if any stream in the ring has pending HEADERS, emit HEADERS
        // so streams open promptly before DATA competition.
        for _ in 0..ring_len {
            let sid = self.sched_ring.pop_front()?;
            let has_headers = self
                .streams
                .get(&sid)
                .map(|s| s.pending_headers.is_some())
                .unwrap_or(false);
            if has_headers {
                let stream = self.streams.get_mut(&sid)?;
                let (block, end_stream) = stream.pending_headers.take()?;
                if end_stream {
                    stream.state = match stream.state {
                        H2StreamState::HalfClosedRemote => H2StreamState::Closed,
                        _ => H2StreamState::HalfClosedLocal,
                    };
                }
                if stream.state != H2StreamState::Closed {
                    self.sched_ring.push_back(sid);
                }
                return Some(H2Frame::headers(sid, block, end_stream));
            }
            self.sched_ring.push_back(sid);
        }

        // Second pass: Weighted Deficit Round-Robin for DATA / empty END_STREAM frames.
        // We scan up to `ring_len` streams; each eligible stream receives a quantum
        // proportional to its weight (`weight * wdrr_quantum_unit`), capped by its
        // send window, the connection send window, and `peer_max_frame_size`.
        let mut checked = 0;
        let max_checks = ring_len * 2;
        while checked < max_checks {
            let sid = match self.sched_ring.pop_front() {
                Some(id) => id,
                None => return None,
            };
            checked += 1;

            let (eligible, closed) = match self.streams.get(&sid) {
                Some(s) => (
                    s.has_pending_tx(self.conn_send_window),
                    s.state == H2StreamState::Closed || s.state == H2StreamState::HalfClosedLocal,
                ),
                None => (false, true),
            };

            if closed {
                continue;
            }
            if !eligible {
                self.sched_ring.push_back(sid);
                continue;
            }

            let stream = self.streams.get_mut(&sid)?;

            // Handle zero-byte END_STREAM if all data has already been sent.
            if stream.pending_data.is_empty() && stream.end_after_data {
                stream.end_after_data = false;
                stream.state = match stream.state {
                    H2StreamState::HalfClosedRemote => H2StreamState::Closed,
                    _ => H2StreamState::HalfClosedLocal,
                };
                return Some(H2Frame::data(sid, Vec::new(), true));
            }

            let quantum = (stream.priority.weight as i64) * self.wdrr_quantum_unit;
            stream.deficit += quantum;

            let avail_window = stream.send_window.min(self.conn_send_window).max(0) as usize;
            let budget = (stream.deficit.max(0) as usize)
                .min(avail_window)
                .min(self.peer_max_frame_size)
                .min(stream.pending_data.len());

            if budget == 0 {
                self.sched_ring.push_back(sid);
                continue;
            }

            let mut chunk = Vec::with_capacity(budget);
            for _ in 0..budget {
                if let Some(b) = stream.pending_data.pop_front() {
                    chunk.push(b);
                }
            }
            stream.deficit -= chunk.len() as i64;
            stream.send_window -= chunk.len() as i64;
            self.conn_send_window -= chunk.len() as i64;

            let end_stream = stream.pending_data.is_empty() && stream.end_after_data;
            if end_stream {
                stream.end_after_data = false;
                stream.state = match stream.state {
                    H2StreamState::HalfClosedRemote => H2StreamState::Closed,
                    _ => H2StreamState::HalfClosedLocal,
                };
            } else {
                // Keep in rotation for subsequent rounds.
                self.sched_ring.push_back(sid);
            }

            return Some(H2Frame::data(sid, chunk, end_stream));
        }

        None
    }

    /// Convenience helper: polls the next TX frame and encodes it to wire bytes.
    pub fn poll_tx_bytes(&mut self) -> Option<Vec<u8>> {
        let frame = self.poll_tx_frame()?;
        let mut out = Vec::with_capacity(H2_FRAME_HEADER_LEN + frame.payload.len());
        frame.encode(&mut out).ok()?;
        Some(out)
    }

    /// Decodes and processes one or more concatenated wire frames from `bytes`.
    /// Returns total bytes consumed.
    pub fn receive_bytes(&mut self, bytes: &[u8]) -> Result<usize, H2MuxError> {
        let mut offset = 0usize;
        while offset < bytes.len() {
            let (frame, consumed) = match H2Frame::decode(&bytes[offset..], self.local_max_frame_size)
            {
                Ok(pair) => pair,
                Err(H2MuxError::TruncatedFrame) if offset > 0 => break,
                Err(e) => return Err(e),
            };
            self.receive_frame(&frame)?;
            offset += consumed;
        }
        Ok(offset)
    }

    /// Processes a single decoded HTTP/2 frame and updates connection/stream state.
    pub fn receive_frame(&mut self, frame: &H2Frame) -> Result<(), H2MuxError> {
        let sid = frame.header.stream_id;
        let flags = frame.header.flags;
        let payload = &frame.payload;

        match frame.header.frame_type {
            H2FrameType::Data => {
                if sid == 0 {
                    return Err(H2MuxError::ProtocolError);
                }
                // RFC 9113 §6.1: flow control counts the whole frame payload, padding
                // included; the application sees the data without the pad length byte
                // and padding. Padding as long as the payload or longer is a
                // PROTOCOL_ERROR.
                let data_len = payload.len() as i64;
                let data: &[u8] = if (flags & FLAG_PADDED) != 0 {
                    let Some((&pad_len, rest)) = payload.split_first() else {
                        return Err(H2MuxError::ProtocolError);
                    };
                    if pad_len as usize > rest.len() {
                        return Err(H2MuxError::ProtocolError);
                    }
                    &rest[..rest.len() - pad_len as usize]
                } else {
                    payload.as_slice()
                };
                if data_len > self.conn_recv_window {
                    return Err(H2MuxError::FlowControlError);
                }
                let stream = self
                    .streams
                    .get_mut(&sid)
                    .ok_or(H2MuxError::InvalidStreamId(sid))?;
                if stream.state == H2StreamState::Closed
                    || stream.state == H2StreamState::HalfClosedRemote
                {
                    return Err(H2MuxError::StreamClosed(sid));
                }
                if data_len > stream.recv_window {
                    return Err(H2MuxError::FlowControlError);
                }
                stream.recv_window -= data_len;
                self.conn_recv_window -= data_len;

                let end_stream = (flags & FLAG_END_STREAM) != 0;
                if end_stream {
                    stream.state = match stream.state {
                        H2StreamState::HalfClosedLocal => H2StreamState::Closed,
                        _ => H2StreamState::HalfClosedRemote,
                    };
                }
                self.events.push_back(H2MuxEvent::Data {
                    stream_id: sid,
                    data: data.to_vec(),
                    end_stream,
                });
            }
            H2FrameType::Headers => {
                if sid == 0 {
                    return Err(H2MuxError::ProtocolError);
                }
                let end_stream = (flags & FLAG_END_STREAM) != 0;
                let mut block = payload.as_slice();
                // RFC 9113 §6.2: strip HEADERS padding the same way as DATA padding.
                if (flags & FLAG_PADDED) != 0 {
                    let Some((&pad_len, rest)) = block.split_first() else {
                        return Err(H2MuxError::ProtocolError);
                    };
                    if pad_len as usize > rest.len() {
                        return Err(H2MuxError::ProtocolError);
                    }
                    block = &rest[..rest.len() - pad_len as usize];
                }
                let mut priority = H2StreamPriority::default();
                if (flags & FLAG_PRIORITY) != 0 {
                    if block.len() < 5 {
                        return Err(H2MuxError::ProtocolError);
                    }
                    let dep_word = u32::from_be_bytes([block[0], block[1], block[2], block[3]]);
                    priority = H2StreamPriority::from_wire(dep_word, block[4]);
                    block = &block[5..];
                }
                let headers = hpack_decode_headers(block)?;
                let entry = self.streams.entry(sid).or_insert_with(|| {
                    MuxStream::new(
                        H2StreamState::Open,
                        priority,
                        self.peer_initial_window,
                        self.local_initial_window,
                    )
                });
                if (flags & FLAG_PRIORITY) != 0 {
                    entry.priority = priority;
                }
                if end_stream {
                    entry.state = match entry.state {
                        H2StreamState::HalfClosedLocal => H2StreamState::Closed,
                        _ => H2StreamState::HalfClosedRemote,
                    };
                }
                self.events.push_back(H2MuxEvent::Headers {
                    stream_id: sid,
                    headers,
                    end_stream,
                });
            }
            H2FrameType::Priority => {
                if sid == 0 || payload.len() != 5 {
                    return Err(H2MuxError::ProtocolError);
                }
                let dep_word = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let priority = H2StreamPriority::from_wire(dep_word, payload[4]);
                if priority.dependency == sid {
                    return Err(H2MuxError::ProtocolError);
                }
                if let Some(stream) = self.streams.get_mut(&sid) {
                    stream.priority = priority;
                }
                self.events
                    .push_back(H2MuxEvent::Priority { stream_id: sid, priority });
            }
            H2FrameType::RstStream => {
                if sid == 0 || payload.len() != 4 {
                    return Err(H2MuxError::ProtocolError);
                }
                let code = H2ErrorCode::from_u32(u32::from_be_bytes([
                    payload[0], payload[1], payload[2], payload[3],
                ]));
                if let Some(stream) = self.streams.get_mut(&sid) {
                    stream.state = H2StreamState::Closed;
                    stream.pending_headers = None;
                    stream.pending_data.clear();
                    stream.end_after_data = false;
                }
                self.events
                    .push_back(H2MuxEvent::RstStream { stream_id: sid, code });
            }
            H2FrameType::Settings => {
                if sid != 0 {
                    return Err(H2MuxError::ProtocolError);
                }
                if (flags & FLAG_ACK) != 0 {
                    if !payload.is_empty() {
                        return Err(H2MuxError::ProtocolError);
                    }
                    self.events.push_back(H2MuxEvent::SettingsAck);
                    return Ok(());
                }
                if payload.len() % 6 != 0 {
                    return Err(H2MuxError::ProtocolError);
                }
                let mut params = Vec::with_capacity(payload.len() / 6);
                for chunk in payload.chunks_exact(6) {
                    let id = u16::from_be_bytes([chunk[0], chunk[1]]);
                    let val = u32::from_be_bytes([chunk[2], chunk[3], chunk[4], chunk[5]]);
                    params.push((id, val));
                    match id {
                        SETTINGS_INITIAL_WINDOW_SIZE => {
                            if (val as i64) > MAX_WINDOW_SIZE {
                                return Err(H2MuxError::FlowControlError);
                            }
                            let delta = (val as i64) - self.peer_initial_window;
                            self.peer_initial_window = val as i64;
                            for stream in self.streams.values_mut() {
                                if stream.state == H2StreamState::Open
                                    || stream.state == H2StreamState::HalfClosedRemote
                                {
                                    let updated = stream.send_window + delta;
                                    if updated > MAX_WINDOW_SIZE {
                                        return Err(H2MuxError::FlowControlError);
                                    }
                                    stream.send_window = updated;
                                }
                            }
                        }
                        SETTINGS_MAX_FRAME_SIZE => {
                            if (val as usize) < DEFAULT_MAX_FRAME_SIZE
                                || val > MAX_FRAME_PAYLOAD_LEN
                            {
                                return Err(H2MuxError::ProtocolError);
                            }
                            self.peer_max_frame_size = val as usize;
                        }
                        _ => {}
                    }
                }
                self.control_tx.push_back(H2Frame::settings_ack());
                self.events.push_back(H2MuxEvent::Settings { params });
            }
            H2FrameType::Ping => {
                if sid != 0 || payload.len() != 8 {
                    return Err(H2MuxError::ProtocolError);
                }
                let mut opaque = [0u8; 8];
                opaque.copy_from_slice(payload);
                if (flags & FLAG_ACK) != 0 {
                    self.events.push_back(H2MuxEvent::PingAck { opaque });
                } else {
                    self.control_tx.push_back(H2Frame::ping(opaque, true));
                }
            }
            H2FrameType::GoAway => {
                if sid != 0 || payload.len() < 8 {
                    return Err(H2MuxError::ProtocolError);
                }
                let last_stream_id =
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                        & 0x7fff_ffff;
                let code = H2ErrorCode::from_u32(u32::from_be_bytes([
                    payload[4], payload[5], payload[6], payload[7],
                ]));
                self.peer_goaway = Some(last_stream_id);
                self.events.push_back(H2MuxEvent::GoAway {
                    last_stream_id,
                    code,
                });
            }
            H2FrameType::WindowUpdate => {
                if payload.len() != 4 {
                    return Err(H2MuxError::ProtocolError);
                }
                let increment =
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                        & 0x7fff_ffff;
                if increment == 0 {
                    return Err(H2MuxError::ProtocolError);
                }
                if sid == 0 {
                    let next = self.conn_send_window + (increment as i64);
                    if next > MAX_WINDOW_SIZE {
                        return Err(H2MuxError::FlowControlError);
                    }
                    self.conn_send_window = next;
                } else if let Some(stream) = self.streams.get_mut(&sid) {
                    let next = stream.send_window + (increment as i64);
                    if next > MAX_WINDOW_SIZE {
                        return Err(H2MuxError::FlowControlError);
                    }
                    stream.send_window = next;
                }
                self.events.push_back(H2MuxEvent::WindowUpdate {
                    stream_id: sid,
                    increment,
                });
            }
        }
        Ok(())
    }

    pub fn pop_event(&mut self) -> Option<H2MuxEvent> {
        self.events.pop_front()
    }

    pub fn is_client(&self) -> bool {
        self.is_client
    }
}

// ============================================================================
// Part 3: QUIC / HTTP/3 0-RTT & Connection Migration State (`H3Session`)
// ============================================================================

/// Maximum QUIC Connection ID length per RFC 9000 Section 17.2.
pub const MAX_QUIC_CID_LEN: usize = 20;
/// RFC 9002 Section 6.1.1 packet-threshold loss detection constant (`kPacketThreshold = 3`).
pub const QUIC_PACKET_LOSS_THRESHOLD: u64 = 3;

/// Active physical/logical network interface for QUIC connection migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkInterface {
    Wifi,
    Ethernet,
    Cellular,
    Loopback,
}

/// QUIC Connection Identifier (CID) with sequence number and stateless reset token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionId {
    bytes: [u8; MAX_QUIC_CID_LEN],
    len: u8,
    pub sequence: u64,
    pub stateless_reset_token: [u8; 16],
}

impl ConnectionId {
    pub fn new(raw: &[u8], sequence: u64, stateless_reset_token: [u8; 16]) -> Result<Self, H3SessionError> {
        if raw.is_empty() || raw.len() > MAX_QUIC_CID_LEN {
            return Err(H3SessionError::InvalidConnectionId);
        }
        let mut bytes = [0u8; MAX_QUIC_CID_LEN];
        bytes[..raw.len()].copy_from_slice(raw);
        Ok(Self {
            bytes,
            len: raw.len() as u8,
            sequence,
            stateless_reset_token,
        })
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
}

/// Remembered QUIC transport parameters carried alongside a 0-RTT session ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H3TransportParams {
    pub initial_max_data: u64,
    pub initial_max_stream_data_bidi: u64,
    pub initial_max_streams_bidi: u64,
}

impl Default for H3TransportParams {
    fn default() -> Self {
        Self {
            initial_max_data: 1 << 20,
            initial_max_stream_data_bidi: 256 << 10,
            initial_max_streams_bidi: 100,
        }
    }
}

/// TLS 1.3 / QUIC 0-RTT session resumption ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H3ZeroRttTicket {
    pub ticket_id: Vec<u8>,
    pub server_name: String,
    pub alpn: String,
    pub max_early_data: u64,
    pub issued_at_ms: u64,
    pub lifetime_ms: u64,
    pub transport_params: H3TransportParams,
}

impl H3ZeroRttTicket {
    pub fn is_valid_at(&self, now_ms: u64) -> bool {
        !self.ticket_id.is_empty()
            && self.max_early_data > 0
            && now_ms >= self.issued_at_ms
            && now_ms.saturating_sub(self.issued_at_ms) < self.lifetime_ms
    }
}

/// Current 0-RTT resumption state of an `H3Session`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H3ZeroRttState {
    /// Standard 1-RTT handshake without 0-RTT.
    Disabled,
    /// 0-RTT early data is currently being sent before handshake completion.
    Offered { early_bytes_sent: u64 },
    /// Server accepted 0-RTT early data.
    Accepted,
    /// Server rejected 0-RTT; early data was queued for 1-RTT retransmission.
    Rejected { replayed_chunks: usize },
}

/// RFC 9000 Section 8.2 path validation state during connection migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathValidationState {
    Validated,
    Probing {
        challenge: [u8; 8],
        target_interface: NetworkInterface,
        new_cid_seq: u64,
        sent_at_ms: u64,
    },
}

/// Result returned by `H3Session::migrate_network`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MigrationAction {
    pub previous_interface: NetworkInterface,
    pub target_interface: NetworkInterface,
    pub retired_cid_seq: u64,
    pub active_cid: ConnectionId,
    pub path_challenge: [u8; 8],
}

/// A lost or rejected stream chunk queued for independent retransmission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct H3RetransmitChunk {
    pub stream_id: u64,
    pub offset: u64,
    pub data: Vec<u8>,
    pub fin: bool,
}

/// Telemetry counters for `H3Session`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct H3LossStats {
    pub packets_sent: u64,
    pub packets_acked: u64,
    pub packets_lost: u64,
    pub packets_retransmitted: u64,
    pub zero_rtt_bytes_sent: u64,
    pub zero_rtt_rejected_replays: u64,
    pub migrations_completed: u64,
}

/// Errors returned by `H3Session`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum H3SessionError {
    InvalidConnectionId,
    TicketExpired,
    EarlyDataLimitExceeded,
    HandshakeNotComplete,
    NoZeroRttInProgress,
    NoSpareConnectionId,
    SameNetworkInterface,
    NoPathProbeActive,
    PathChallengeMismatch,
    UnknownStream(u64),
}

#[derive(Clone, Debug)]
struct SentStreamPacket {
    stream_id: u64,
    offset: u64,
    data: Vec<u8>,
    fin: bool,
    sent_at_ms: u64,
    is_zero_rtt: bool,
    acked: bool,
    lost: bool,
}

struct H3StreamState {
    tx_next_offset: u64,
    rx_next_offset: u64,
    rx_ooo: BTreeMap<u64, Vec<u8>>,
    delivered: Vec<u8>,
    fin_offset: Option<u64>,
    fin_delivered: bool,
}

impl H3StreamState {
    fn new() -> Self {
        Self {
            tx_next_offset: 0,
            rx_next_offset: 0,
            rx_ooo: BTreeMap::new(),
            delivered: Vec::new(),
            fin_offset: None,
            fin_delivered: false,
        }
    }

    fn receive(&mut self, offset: u64, data: &[u8], fin: bool) {
        if fin {
            self.fin_offset = Some(offset + data.len() as u64);
        }
        if !data.is_empty() {
            let end = offset + data.len() as u64;
            if end > self.rx_next_offset {
                if offset <= self.rx_next_offset {
                    let skip = (self.rx_next_offset - offset) as usize;
                    self.delivered.extend_from_slice(&data[skip..]);
                    self.rx_next_offset = end;
                } else {
                    // Buffer out-of-order segment only for this stream.
                    self.rx_ooo
                        .entry(offset)
                        .and_modify(|existing| {
                            if data.len() > existing.len() {
                                *existing = data.to_vec();
                            }
                        })
                        .or_insert_with(|| data.to_vec());
                }
            }
        }
        // Drain any newly contiguous out-of-order segments on this stream.
        loop {
            let next_key = self.rx_ooo.keys().next().copied();
            match next_key {
                Some(seg_off) if seg_off <= self.rx_next_offset => {
                    let seg = self.rx_ooo.remove(&seg_off).unwrap_or_default();
                    let seg_end = seg_off + seg.len() as u64;
                    if seg_end > self.rx_next_offset {
                        let skip = (self.rx_next_offset - seg_off) as usize;
                        self.delivered.extend_from_slice(&seg[skip..]);
                        self.rx_next_offset = seg_end;
                    }
                }
                _ => break,
            }
        }
        if let Some(fin_off) = self.fin_offset {
            if self.rx_next_offset >= fin_off {
                self.fin_delivered = true;
            }
        }
    }
}

/// QUIC / HTTP/3 session state tracking:
/// 1. 0-RTT session ticket resumption and rejection replay;
/// 2. CID rotation and path validation across Wi-Fi ↔ Ethernet network migration;
/// 3. Independent per-stream loss recovery without TCP head-of-line blocking.
pub struct H3Session {
    handshake_complete: bool,
    zero_rtt_state: H3ZeroRttState,
    active_ticket: Option<H3ZeroRttTicket>,
    latest_ticket: Option<H3ZeroRttTicket>,
    active_interface: NetworkInterface,
    active_cid: ConnectionId,
    spare_cids: VecDeque<ConnectionId>,
    retired_cids: Vec<u64>,
    path_state: PathValidationState,
    next_bidi_stream_id: u64,
    next_packet_number: u64,
    largest_acked: Option<u64>,
    streams: BTreeMap<u64, H3StreamState>,
    in_flight: BTreeMap<u64, SentStreamPacket>,
    retransmit_queue: VecDeque<H3RetransmitChunk>,
    stats: H3LossStats,
}

impl H3Session {
    /// Starts a fresh 1-RTT QUIC/HTTP3 session on `initial_interface` with `initial_cid`.
    pub fn new(initial_cid: ConnectionId, initial_interface: NetworkInterface) -> Self {
        Self {
            handshake_complete: false,
            zero_rtt_state: H3ZeroRttState::Disabled,
            active_ticket: None,
            latest_ticket: None,
            active_interface: initial_interface,
            active_cid: initial_cid,
            spare_cids: VecDeque::new(),
            retired_cids: Vec::new(),
            path_state: PathValidationState::Validated,
            next_bidi_stream_id: 0,
            next_packet_number: 1,
            largest_acked: None,
            streams: BTreeMap::new(),
            in_flight: BTreeMap::new(),
            retransmit_queue: VecDeque::new(),
            stats: H3LossStats::default(),
        }
    }

    /// Starts a QUIC/HTTP3 session attempting 0-RTT resumption with a previously issued ticket.
    pub fn new_with_zero_rtt(
        ticket: H3ZeroRttTicket,
        now_ms: u64,
        initial_cid: ConnectionId,
        initial_interface: NetworkInterface,
    ) -> Result<Self, H3SessionError> {
        if !ticket.is_valid_at(now_ms) {
            return Err(H3SessionError::TicketExpired);
        }
        let mut session = Self::new(initial_cid, initial_interface);
        session.active_ticket = Some(ticket);
        session.zero_rtt_state = H3ZeroRttState::Offered {
            early_bytes_sent: 0,
        };
        Ok(session)
    }

    /// Marks the 1-RTT handshake complete (for non-0-RTT sessions).
    pub fn complete_handshake(&mut self) {
        self.handshake_complete = true;
    }

    /// Called when the server accepts 0-RTT early data and completes the handshake.
    pub fn on_zero_rtt_accepted(&mut self) -> Result<(), H3SessionError> {
        match self.zero_rtt_state {
            H3ZeroRttState::Offered { .. } => {
                self.zero_rtt_state = H3ZeroRttState::Accepted;
                self.handshake_complete = true;
                Ok(())
            }
            _ => Err(H3SessionError::NoZeroRttInProgress),
        }
    }

    /// Called when the server rejects 0-RTT. All unacknowledged 0-RTT stream chunks
    /// are transparently moved to the 1-RTT retransmit queue so no application data is lost.
    pub fn on_zero_rtt_rejected(&mut self) -> Result<usize, H3SessionError> {
        match self.zero_rtt_state {
            H3ZeroRttState::Offered { .. } => {
                let mut replayed = 0usize;
                let mut rejected_pns = Vec::new();
                for (&pn, pkt) in &self.in_flight {
                    if pkt.is_zero_rtt && !pkt.acked {
                        rejected_pns.push(pn);
                    }
                }
                for pn in rejected_pns {
                    if let Some(pkt) = self.in_flight.remove(&pn) {
                        self.retransmit_queue.push_back(H3RetransmitChunk {
                            stream_id: pkt.stream_id,
                            offset: pkt.offset,
                            data: pkt.data,
                            fin: pkt.fin,
                        });
                        replayed += 1;
                    }
                }
                self.handshake_complete = true;
                self.zero_rtt_state = H3ZeroRttState::Rejected {
                    replayed_chunks: replayed,
                };
                self.stats.zero_rtt_rejected_replays += replayed as u64;
                Ok(replayed)
            }
            _ => Err(H3SessionError::NoZeroRttInProgress),
        }
    }

    /// Stores a newly issued `NEW_SESSION_TICKET` for future 0-RTT connections.
    pub fn issue_ticket(&mut self, ticket: H3ZeroRttTicket) {
        self.latest_ticket = Some(ticket);
    }

    pub fn latest_ticket(&self) -> Option<&H3ZeroRttTicket> {
        self.latest_ticket.as_ref()
    }

    pub fn zero_rtt_state(&self) -> H3ZeroRttState {
        self.zero_rtt_state
    }

    pub fn is_handshake_complete(&self) -> bool {
        self.handshake_complete
    }

    pub fn active_interface(&self) -> NetworkInterface {
        self.active_interface
    }

    pub fn active_cid(&self) -> ConnectionId {
        self.active_cid
    }

    pub fn path_state(&self) -> PathValidationState {
        self.path_state
    }

    pub fn stats(&self) -> H3LossStats {
        self.stats
    }

    /// Adds a peer-issued spare Connection ID (from `NEW_CONNECTION_ID`) to the rotation pool.
    pub fn add_spare_cid(&mut self, cid: ConnectionId) {
        self.spare_cids.push_back(cid);
    }

    pub fn spare_cid_count(&self) -> usize {
        self.spare_cids.len()
    }

    /// Migrates the QUIC connection across network interfaces (e.g. Wi-Fi ↔ Ethernet):
    /// rotates to a fresh spare CID to prevent cross-path linkability, schedules the
    /// previous CID for `RETIRE_CONNECTION_ID`, and initiates `PATH_CHALLENGE` probing.
    pub fn migrate_network(
        &mut self,
        target: NetworkInterface,
        challenge: [u8; 8],
        now_ms: u64,
    ) -> Result<MigrationAction, H3SessionError> {
        if target == self.active_interface {
            return Err(H3SessionError::SameNetworkInterface);
        }
        let new_cid = self
            .spare_cids
            .pop_front()
            .ok_or(H3SessionError::NoSpareConnectionId)?;
        let previous_interface = self.active_interface;
        let retired_cid_seq = self.active_cid.sequence;

        self.retired_cids.push(retired_cid_seq);
        self.active_cid = new_cid;
        self.active_interface = target;
        self.path_state = PathValidationState::Probing {
            challenge,
            target_interface: target,
            new_cid_seq: new_cid.sequence,
            sent_at_ms: now_ms,
        };

        Ok(MigrationAction {
            previous_interface,
            target_interface: target,
            retired_cid_seq,
            active_cid: new_cid,
            path_challenge: challenge,
        })
    }

    /// Validates an incoming 8-byte `PATH_RESPONSE` frame against the active migration probe.
    pub fn on_path_response(&mut self, response: [u8; 8]) -> Result<(), H3SessionError> {
        match self.path_state {
            PathValidationState::Probing { challenge, .. } => {
                if response != challenge {
                    return Err(H3SessionError::PathChallengeMismatch);
                }
                self.path_state = PathValidationState::Validated;
                self.stats.migrations_completed += 1;
                Ok(())
            }
            PathValidationState::Validated => Err(H3SessionError::NoPathProbeActive),
        }
    }

    /// Drains sequence numbers of CIDs that should be sent in `RETIRE_CONNECTION_ID` frames.
    pub fn take_retired_cids(&mut self) -> Vec<u64> {
        core::mem::take(&mut self.retired_cids)
    }

    /// Opens the next client-initiated bidirectional QUIC stream (`0, 4, 8, ...`).
    pub fn open_bidi_stream(&mut self) -> u64 {
        let sid = self.next_bidi_stream_id;
        self.next_bidi_stream_id += 4;
        self.streams.entry(sid).or_insert_with(H3StreamState::new);
        sid
    }

    /// Sends stream data in a new QUIC packet (either 0-RTT early data or 1-RTT).
    /// Returns the assigned QUIC packet number.
    pub fn send_stream_data(
        &mut self,
        stream_id: u64,
        data: &[u8],
        fin: bool,
        now_ms: u64,
    ) -> Result<u64, H3SessionError> {
        let is_zero_rtt = match self.zero_rtt_state {
            H3ZeroRttState::Offered { early_bytes_sent } => {
                let limit = self
                    .active_ticket
                    .as_ref()
                    .map(|t| t.max_early_data)
                    .unwrap_or(0);
                let next_total = early_bytes_sent + data.len() as u64;
                if next_total > limit {
                    return Err(H3SessionError::EarlyDataLimitExceeded);
                }
                self.zero_rtt_state = H3ZeroRttState::Offered {
                    early_bytes_sent: next_total,
                };
                self.stats.zero_rtt_bytes_sent += data.len() as u64;
                true
            }
            _ => {
                if !self.handshake_complete {
                    return Err(H3SessionError::HandshakeNotComplete);
                }
                false
            }
        };

        let stream = self
            .streams
            .entry(stream_id)
            .or_insert_with(H3StreamState::new);
        let offset = stream.tx_next_offset;
        stream.tx_next_offset += data.len() as u64;

        let pn = self.next_packet_number;
        self.next_packet_number += 1;
        self.stats.packets_sent += 1;

        self.in_flight.insert(
            pn,
            SentStreamPacket {
                stream_id,
                offset,
                data: data.to_vec(),
                fin,
                sent_at_ms: now_ms,
                is_zero_rtt,
                acked: false,
                lost: false,
            },
        );
        Ok(pn)
    }

    /// Acknowledges `packet_number` and runs RFC 9002 packet-threshold loss detection:
    /// any unacknowledged packet `>= QUIC_PACKET_LOSS_THRESHOLD` (3) behind `largest_acked`
    /// is declared lost and its stream chunk is queued for independent retransmission.
    pub fn on_packet_ack(&mut self, packet_number: u64) {
        if let Some(pkt) = self.in_flight.get_mut(&packet_number) {
            if !pkt.acked {
                pkt.acked = true;
                self.stats.packets_acked += 1;
            }
        }
        self.in_flight.remove(&packet_number);

        let largest = match self.largest_acked {
            Some(prev) => prev.max(packet_number),
            None => packet_number,
        };
        self.largest_acked = Some(largest);

        let mut lost_pns = Vec::new();
        for (&pn, pkt) in &self.in_flight {
            if !pkt.acked && !pkt.lost && largest >= pn + QUIC_PACKET_LOSS_THRESHOLD {
                lost_pns.push(pn);
            }
        }
        for pn in lost_pns {
            self.mark_packet_lost(pn);
        }
    }

    /// Explicitly marks a packet lost (e.g. from ECN/PTO or test harness) and queues
    /// only that packet's stream slice for retransmission.
    pub fn on_packet_lost(&mut self, packet_number: u64) {
        self.mark_packet_lost(packet_number);
    }

    /// Time-based loss detection: marks any unacked packet older than `pto_ms` as lost.
    /// Returns the number of newly declared lost packets.
    pub fn detect_loss_timeout(&mut self, now_ms: u64, pto_ms: u64) -> usize {
        let mut timed_out = Vec::new();
        for (&pn, pkt) in &self.in_flight {
            if !pkt.acked && !pkt.lost && now_ms.saturating_sub(pkt.sent_at_ms) >= pto_ms {
                timed_out.push(pn);
            }
        }
        let count = timed_out.len();
        for pn in timed_out {
            self.mark_packet_lost(pn);
        }
        count
    }

    fn mark_packet_lost(&mut self, packet_number: u64) {
        if let Some(mut pkt) = self.in_flight.remove(&packet_number) {
            if !pkt.acked && !pkt.lost {
                pkt.lost = true;
                self.stats.packets_lost += 1;
                self.retransmit_queue.push_back(H3RetransmitChunk {
                    stream_id: pkt.stream_id,
                    offset: pkt.offset,
                    data: pkt.data,
                    fin: pkt.fin,
                });
            }
        }
    }

    pub fn pending_retransmits(&self) -> usize {
        self.retransmit_queue.len()
    }

    /// Dequeues the next lost/rejected stream chunk and re-transmits it in a fresh
    /// QUIC packet number (RFC 9000 Section 12.3: packet numbers are never reused).
    pub fn poll_retransmit(&mut self, now_ms: u64) -> Option<(u64, H3RetransmitChunk)> {
        let chunk = self.retransmit_queue.pop_front()?;
        let pn = self.next_packet_number;
        self.next_packet_number += 1;
        self.stats.packets_sent += 1;
        self.stats.packets_retransmitted += 1;

        self.in_flight.insert(
            pn,
            SentStreamPacket {
                stream_id: chunk.stream_id,
                offset: chunk.offset,
                data: chunk.data.clone(),
                fin: chunk.fin,
                sent_at_ms: now_ms,
                is_zero_rtt: false,
                acked: false,
                lost: false,
            },
        );
        Some((pn, chunk))
    }

    /// Receives a QUIC `STREAM` frame on `stream_id` at `offset`.
    /// Because each stream maintains its own independent reassembly buffer, packet loss
    /// on stream A never blocks delivery of frames arriving on stream B (no TCP HoL blocking).
    pub fn recv_stream_frame(
        &mut self,
        stream_id: u64,
        offset: u64,
        data: &[u8],
        fin: bool,
    ) -> Result<(), H3SessionError> {
        let stream = self
            .streams
            .entry(stream_id)
            .or_insert_with(H3StreamState::new);
        stream.receive(offset, data, fin);
        Ok(())
    }

    /// Drains all contiguous, in-order bytes ready for application delivery on `stream_id`.
    pub fn take_stream_delivered(&mut self, stream_id: u64) -> Vec<u8> {
        match self.streams.get_mut(&stream_id) {
            Some(stream) => core::mem::take(&mut stream.delivered),
            None => Vec::new(),
        }
    }

    /// Returns `true` if `stream_id` has received all bytes up to its `FIN` offset.
    pub fn is_stream_fin(&self, stream_id: u64) -> bool {
        self.streams
            .get(&stream_id)
            .map(|s| s.fin_delivered)
            .unwrap_or(false)
    }

    /// Returns the number of out-of-order segments currently buffered on `stream_id`.
    pub fn stream_ooo_count(&self, stream_id: u64) -> usize {
        self.streams
            .get(&stream_id)
            .map(|s| s.rx_ooo.len())
            .unwrap_or(0)
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn h2_frame_header_9byte_roundtrip_all_types_and_r_bit_masking() {
        let cases = [
            (H2FrameType::Data, FLAG_END_STREAM, 1, 1024),
            (H2FrameType::Headers, FLAG_END_HEADERS | FLAG_END_STREAM, 3, 256),
            (H2FrameType::Priority, 0, 5, 5),
            (H2FrameType::RstStream, 0, 7, 4),
            (H2FrameType::Settings, FLAG_ACK, 0, 0),
            (H2FrameType::Ping, FLAG_ACK, 0, 8),
            (H2FrameType::GoAway, 0, 0, 12),
            (H2FrameType::WindowUpdate, 0, 9, 4),
        ];

        for (ty, flags, sid, len) in cases {
            let hdr = H2FrameHeader::new(len, ty, flags, sid);
            let mut wire = hdr.encode().expect("encode header");
            assert_eq!(wire.len(), 9);
            // Set reserved R bit on wire; decoder must ignore it per RFC 9113 Section 4.1.
            wire[5] |= 0x80;
            let decoded = H2FrameHeader::decode(&wire).expect("decode header");
            assert_eq!(decoded, hdr);
        }

        // Unknown frame type and truncated header must fail cleanly.
        assert_eq!(
            H2FrameHeader::decode(&[0, 0, 0, 0xff, 0, 0, 0, 0, 1]),
            Err(H2MuxError::UnknownFrameType(0xff))
        );
        assert_eq!(
            H2FrameHeader::decode(&[0, 0, 0, 0]),
            Err(H2MuxError::TruncatedFrame)
        );
    }

    #[test]
    fn h2_hpack_static_table_o1_lookup_and_header_block_roundtrip() {
        assert_eq!(hpack_static_lookup(":method", "GET"), HpackStaticMatch::Exact(2));
        assert_eq!(hpack_static_lookup(":method", "POST"), HpackStaticMatch::Exact(3));
        assert_eq!(hpack_static_lookup(":scheme", "https"), HpackStaticMatch::Exact(7));
        assert_eq!(hpack_static_lookup(":path", "/"), HpackStaticMatch::Exact(4));
        assert_eq!(hpack_static_lookup(":path", "/api/v1"), HpackStaticMatch::NameOnly(4));
        assert_eq!(hpack_static_lookup(":status", "200"), HpackStaticMatch::Exact(8));
        assert_eq!(hpack_static_lookup(":status", "404"), HpackStaticMatch::Exact(13));
        assert_eq!(
            hpack_static_lookup("content-type", "text/html"),
            HpackStaticMatch::NameOnly(31)
        );
        assert_eq!(
            hpack_static_lookup("cache-control", "max-age=3600"),
            HpackStaticMatch::NameOnly(24)
        );
        assert_eq!(hpack_static_lookup("etag", "\"abc\""), HpackStaticMatch::NameOnly(34));
        assert_eq!(
            hpack_static_lookup("accept-encoding", "gzip, deflate"),
            HpackStaticMatch::Exact(16)
        );
        assert_eq!(hpack_static_lookup("x-custom-header", "1"), HpackStaticMatch::None);

        assert_eq!(hpack_static_get(2), Some((":method", "GET")));
        assert_eq!(hpack_static_get(16), Some(("accept-encoding", "gzip, deflate")));
        assert_eq!(hpack_static_get(31), Some(("content-type", "")));
        assert_eq!(hpack_static_get(0), None);
        assert_eq!(hpack_static_get(62), None);

        let headers = [
            (":method", "GET"),
            (":scheme", "https"),
            (":path", "/index.html"),
            (":status", "200"),
            ("content-type", "application/json"),
            ("cache-control", "no-cache"),
            ("etag", "\"v42\""),
            ("accept-encoding", "gzip, deflate"),
            ("x-kaleidoscope", "w10"),
        ];
        let mut encoded = Vec::new();
        hpack_encode_headers(&headers, &mut encoded);
        let decoded = hpack_decode_headers(&encoded).expect("decode hpack block");
        let expected: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        assert_eq!(decoded, expected);
    }

    #[test]
    fn h2_padded_data_is_stripped_but_counted_for_flow_control() {
        let mut mux = H2Mux::new_client();
        let s1 = mux
            .open_stream(&[(":method", "GET"), (":path", "/")], 16, true)
            .expect("open s1");
        while mux.pop_event().is_some() {}
        // Pad length 3, data "hello", then 3 padding bytes: 9 payload bytes in all.
        let payload = vec![3, b'h', b'e', b'l', b'l', b'o', 0, 0, 0];
        mux.receive_frame(&H2Frame::new(H2FrameType::Data, FLAG_PADDED, s1, payload)).unwrap();
        assert_eq!(mux.conn_recv_window(), DEFAULT_INITIAL_WINDOW as i64 - 9);
        assert_eq!(mux.stream_recv_window(s1), Some(DEFAULT_INITIAL_WINDOW as i64 - 9));
        match mux.pop_event() {
            Some(H2MuxEvent::Data { data, .. }) => assert_eq!(data, b"hello"),
            other => panic!("expected Data, got {:?}", other),
        }
        // Padding longer than the rest of the payload, or a missing pad length, is an error.
        let bad = H2Frame::new(H2FrameType::Data, FLAG_PADDED, s1, vec![5, b'x', 0]);
        assert_eq!(mux.receive_frame(&bad), Err(H2MuxError::ProtocolError));
        let empty = H2Frame::new(H2FrameType::Data, FLAG_PADDED, s1, vec![]);
        assert_eq!(mux.receive_frame(&empty), Err(H2MuxError::ProtocolError));
        // Padding that fills the payload exactly leaves empty data.
        mux.receive_frame(&H2Frame::new(H2FrameType::Data, FLAG_PADDED, s1, vec![2, 0, 0])).unwrap();
        match mux.pop_event() {
            Some(H2MuxEvent::Data { data, .. }) => assert!(data.is_empty()),
            other => panic!("expected empty Data, got {:?}", other),
        }
    }

    #[test]
    fn h2_flow_control_windows_block_and_unblock_on_window_update() {
        let mut mux = H2Mux::new_client();
        assert_eq!(mux.conn_send_window(), DEFAULT_INITIAL_WINDOW as i64);
        assert_eq!(mux.conn_recv_window(), DEFAULT_INITIAL_WINDOW as i64);

        let s1 = mux
            .open_stream(&[(":method", "POST"), (":path", "/upload")], 256, false)
            .expect("open s1");
        assert_eq!(mux.stream_send_window(s1), Some(DEFAULT_INITIAL_WINDOW as i64));

        // Queue 70,000 bytes (> 65,535 default window).
        let payload = vec![0xABu8; 70_000];
        mux.send_data(s1, &payload, true).expect("queue data");

        // First frame is HEADERS.
        let hdr_frame = mux.poll_tx_frame().expect("headers frame");
        assert_eq!(hdr_frame.header.frame_type, H2FrameType::Headers);

        // Drain all DATA frames allowed by the 65,535-byte window.
        let mut sent_total = 0usize;
        while let Some(frame) = mux.poll_tx_frame() {
            assert_eq!(frame.header.frame_type, H2FrameType::Data);
            sent_total += frame.payload.len();
            assert_eq!(frame.header.flags & FLAG_END_STREAM, 0);
        }
        assert_eq!(sent_total, DEFAULT_INITIAL_WINDOW as usize);
        assert_eq!(mux.conn_send_window(), 0);
        assert_eq!(mux.stream_send_window(s1), Some(0));

        // Peer grants connection + stream WINDOW_UPDATE for remaining bytes.
        let remaining = (payload.len() - sent_total) as u32;
        mux.receive_frame(&H2Frame::window_update(0, remaining))
            .expect("conn window update");
        mux.receive_frame(&H2Frame::window_update(s1, remaining))
            .expect("stream window update");

        let last_frame = mux.poll_tx_frame().expect("remaining data frame");
        assert_eq!(last_frame.header.frame_type, H2FrameType::Data);
        assert_eq!(last_frame.payload.len(), remaining as usize);
        assert_ne!(last_frame.header.flags & FLAG_END_STREAM, 0);
        assert_eq!(mux.stream_state(s1), Some(H2StreamState::HalfClosedLocal));

        // Overflowing window > 2^31 - 1 must trigger FlowControlError.
        assert_eq!(
            mux.receive_frame(&H2Frame::window_update(0, 0x7fff_ffff)),
            Ok(())
        );
        assert_eq!(
            mux.receive_frame(&H2Frame::window_update(0, 1)),
            Err(H2MuxError::FlowControlError)
        );
    }

    #[test]
    fn h2_settings_initial_window_adjustment_can_go_negative() {
        let mut mux = H2Mux::new_client();
        let s1 = mux.open_stream(&[(":method", "POST")], 16, false).unwrap();
        let _ = mux.poll_tx_frame(); // HEADERS
        mux.send_data(s1, &[1u8; 2000], false).unwrap();
        // Send first chunk (weight 16 * 64 = 1024 bytes).
        let f1 = mux.poll_tx_frame().unwrap();
        assert_eq!(f1.payload.len(), 1024);
        assert_eq!(mux.stream_send_window(s1), Some(65_535 - 1024));

        // Server reduces SETTINGS_INITIAL_WINDOW_SIZE to 512 -> stream window becomes -512.
        mux.receive_frame(&H2Frame::settings(&[(SETTINGS_INITIAL_WINDOW_SIZE, 512)]))
            .unwrap();
        assert_eq!(mux.stream_send_window(s1), Some(-512));

        // Poll should emit SETTINGS ACK first, then block DATA because stream window < 0.
        let ack = mux.poll_tx_frame().unwrap();
        assert_eq!(ack.header.frame_type, H2FrameType::Settings);
        assert_eq!(ack.header.flags & FLAG_ACK, FLAG_ACK);
        assert!(mux.poll_tx_frame().is_none());
    }

    #[test]
    fn h2_weighted_priority_round_robin_schedules_proportionally() {
        let mut mux = H2Mux::new_client();
        mux.set_wdrr_quantum_unit(16);

        // Increase windows so scheduling is governed purely by priority weights.
        mux.receive_frame(&H2Frame::window_update(0, 1_000_000))
            .unwrap();

        let high = mux.open_stream(&[(":method", "POST"), (":path", "/hi")], 64, false).unwrap();
        let low = mux.open_stream(&[(":method", "POST"), (":path", "/lo")], 16, false).unwrap();
        mux.receive_frame(&H2Frame::window_update(high, 1_000_000))
            .unwrap();
        mux.receive_frame(&H2Frame::window_update(low, 1_000_000))
            .unwrap();

        // Drain the two HEADERS frames.
        assert_eq!(mux.poll_tx_frame().unwrap().header.frame_type, H2FrameType::Headers);
        assert_eq!(mux.poll_tx_frame().unwrap().header.frame_type, H2FrameType::Headers);

        // Queue 16 KiB on both streams.
        mux.send_data(high, &[0x11u8; 16_384], true).unwrap();
        mux.send_data(low, &[0x22u8; 16_384], true).unwrap();

        // Take 10 scheduled DATA frames (5 full rounds) and tally bytes per stream.
        let mut high_bytes = 0usize;
        let mut low_bytes = 0usize;
        for _ in 0..10 {
            let f = mux.poll_tx_frame().expect("scheduled data frame");
            assert_eq!(f.header.frame_type, H2FrameType::Data);
            if f.header.stream_id == high {
                high_bytes += f.payload.len();
            } else if f.header.stream_id == low {
                low_bytes += f.payload.len();
            }
        }
        // Weight ratio is 64:16 = 4:1; both streams make progress (no starvation).
        assert_eq!(high_bytes, 5 * 64 * 16);
        assert_eq!(low_bytes, 5 * 16 * 16);
        assert_eq!(high_bytes, low_bytes * 4);
    }

    #[test]
    fn h2_control_frames_ping_rst_goaway_and_recv_ack() {
        let mut client = H2Mux::new_client();
        let mut server = H2Mux::new_server();

        let s1 = client
            .open_stream(&[(":method", "GET"), (":path", "/")], 32, true)
            .unwrap();
        let wire = client.poll_tx_bytes().unwrap();
        let consumed = server.receive_bytes(&wire).unwrap();
        assert_eq!(consumed, wire.len());
        match server.pop_event().unwrap() {
            H2MuxEvent::Headers {
                stream_id,
                headers,
                end_stream,
            } => {
                assert_eq!(stream_id, s1);
                assert!(end_stream);
                assert_eq!(headers[0], (":method".to_string(), "GET".to_string()));
            }
            other => panic!("unexpected event: {:?}", other),
        }

        // PING -> PING ACK
        client.receive_frame(&H2Frame::ping(*b"12345678", false)).unwrap();
        let pong = client.poll_tx_frame().unwrap();
        assert_eq!(pong.header.frame_type, H2FrameType::Ping);
        assert_eq!(pong.header.flags & FLAG_ACK, FLAG_ACK);
        assert_eq!(pong.payload, b"12345678");

        // Receive DATA on s1 and replenish recv window with ack_recv.
        client
            .receive_frame(&H2Frame::headers(s1, {
                let mut b = Vec::new();
                hpack_encode_headers(&[(":status", "200")], &mut b);
                b
            }, false))
            .unwrap();
        client
            .receive_frame(&H2Frame::data(s1, vec![0x55; 1000], false))
            .unwrap();
        assert_eq!(client.conn_recv_window(), DEFAULT_INITIAL_WINDOW as i64 - 1000);
        assert_eq!(client.stream_recv_window(s1), Some(DEFAULT_INITIAL_WINDOW as i64 - 1000));
        client.ack_recv(s1, 1000).unwrap();
        assert_eq!(client.conn_recv_window(), DEFAULT_INITIAL_WINDOW as i64);
        assert_eq!(client.stream_recv_window(s1), Some(DEFAULT_INITIAL_WINDOW as i64));

        // GOAWAY rejects new streams.
        client
            .receive_frame(&H2Frame::goaway(s1, H2ErrorCode::NoError, b"shutdown"))
            .unwrap();
        assert_eq!(
            client.open_stream(&[(":method", "GET")], 16, true),
            Err(H2MuxError::GoingAway)
        );
    }

    #[test]
    fn h3_zero_rtt_ticket_resumption_accept_and_reject_replay() {
        let cid = ConnectionId::new(&[1, 2, 3, 4, 5, 6, 7, 8], 0, [0xAA; 16]).unwrap();
        let ticket = H3ZeroRttTicket {
            ticket_id: b"ticket-kaleidoscope-01".to_vec(),
            server_name: "example.com".to_string(),
            alpn: "h3".to_string(),
            max_early_data: 1024,
            issued_at_ms: 1_000,
            lifetime_ms: 60_000,
            transport_params: H3TransportParams::default(),
        };

        // Expired ticket must be rejected.
        assert_eq!(
            H3Session::new_with_zero_rtt(ticket.clone(), 62_000, cid, NetworkInterface::Wifi).err(),
            Some(H3SessionError::TicketExpired)
        );

        // Valid ticket allows immediate 0-RTT sends up to max_early_data.
        let mut session =
            H3Session::new_with_zero_rtt(ticket.clone(), 2_000, cid, NetworkInterface::Wifi)
                .expect("start 0-rtt");
        let s0 = session.open_bidi_stream();
        assert_eq!(s0, 0);
        let pn1 = session.send_stream_data(s0, b"GET /home HTTP/3", false, 2_001).unwrap();
        assert_eq!(pn1, 1);
        // Exceeding max_early_data fails cleanly.
        assert_eq!(
            session.send_stream_data(s0, &[0u8; 2000], false, 2_002),
            Err(H3SessionError::EarlyDataLimitExceeded)
        );

        // Server rejects 0-RTT -> chunk is transparently queued for 1-RTT retransmission.
        let replayed = session.on_zero_rtt_rejected().expect("reject 0-rtt");
        assert_eq!(replayed, 1);
        assert!(session.is_handshake_complete());
        assert_eq!(
            session.zero_rtt_state(),
            H3ZeroRttState::Rejected { replayed_chunks: 1 }
        );
        let (re_pn, chunk) = session.poll_retransmit(2_050).expect("retransmit 0-rtt chunk");
        assert!(re_pn > pn1);
        assert_eq!(chunk.stream_id, s0);
        assert_eq!(chunk.offset, 0);
        assert_eq!(chunk.data, b"GET /home HTTP/3");

        // Separate session where 0-RTT is accepted.
        let mut accepted =
            H3Session::new_with_zero_rtt(ticket, 3_000, cid, NetworkInterface::Ethernet).unwrap();
        let s = accepted.open_bidi_stream();
        accepted.send_stream_data(s, b"early-ok", true, 3_001).unwrap();
        accepted.on_zero_rtt_accepted().unwrap();
        assert_eq!(accepted.zero_rtt_state(), H3ZeroRttState::Accepted);
        assert!(accepted.is_handshake_complete());
        assert_eq!(accepted.pending_retransmits(), 0);
    }

    #[test]
    fn h3_connection_migration_rotates_cid_on_wifi_ethernet_switch() {
        let cid0 = ConnectionId::new(&[0x10; 8], 0, [0x01; 16]).unwrap();
        let cid1 = ConnectionId::new(&[0x20; 8], 1, [0x02; 16]).unwrap();
        let cid2 = ConnectionId::new(&[0x30; 8], 2, [0x03; 16]).unwrap();

        let mut session = H3Session::new(cid0, NetworkInterface::Wifi);
        session.complete_handshake();
        session.add_spare_cid(cid1);
        session.add_spare_cid(cid2);

        // Migrate Wi-Fi -> Ethernet.
        let challenge1 = *b"CHAL0001";
        let action = session
            .migrate_network(NetworkInterface::Ethernet, challenge1, 10_000)
            .expect("migrate to ethernet");
        assert_eq!(action.previous_interface, NetworkInterface::Wifi);
        assert_eq!(action.target_interface, NetworkInterface::Ethernet);
        assert_eq!(action.retired_cid_seq, 0);
        assert_eq!(action.active_cid, cid1);
        assert_eq!(session.active_cid(), cid1);
        assert_eq!(session.active_interface(), NetworkInterface::Ethernet);
        assert_eq!(session.take_retired_cids(), vec![0]);

        // Wrong PATH_RESPONSE must be rejected.
        assert_eq!(
            session.on_path_response(*b"BADTOKEN"),
            Err(H3SessionError::PathChallengeMismatch)
        );
        // Matching PATH_RESPONSE completes validation.
        session.on_path_response(challenge1).expect("validate path");
        assert_eq!(session.path_state(), PathValidationState::Validated);
        assert_eq!(session.stats().migrations_completed, 1);

        // Migrate Ethernet -> Wi-Fi using cid2.
        let challenge2 = *b"CHAL0002";
        let action2 = session
            .migrate_network(NetworkInterface::Wifi, challenge2, 20_000)
            .expect("migrate back to wifi");
        assert_eq!(action2.retired_cid_seq, 1);
        assert_eq!(action2.active_cid, cid2);
        session.on_path_response(challenge2).unwrap();
        assert_eq!(session.stats().migrations_completed, 2);

        // Pool exhausted -> migration returns NoSpareConnectionId.
        assert_eq!(
            session.migrate_network(NetworkInterface::Ethernet, *b"CHAL0003", 30_000),
            Err(H3SessionError::NoSpareConnectionId)
        );
    }

    #[test]
    fn h3_independent_stream_loss_recovery_has_no_hol_blocking() {
        let cid = ConnectionId::new(&[0xAB; 8], 0, [0xCD; 16]).unwrap();
        let mut sender = H3Session::new(cid, NetworkInterface::Wifi);
        let mut receiver = H3Session::new(cid, NetworkInterface::Wifi);
        sender.complete_handshake();
        receiver.complete_handshake();

        let stream_a = sender.open_bidi_stream(); // 0
        let stream_b = sender.open_bidi_stream(); // 4
        let stream_c = sender.open_bidi_stream(); // 8

        // Send 5 packets:
        // pn1: stream_a [0..5]   <-- WILL BE LOST
        // pn2: stream_a [5..10]  <-- arrives out-of-order on stream_a
        // pn3: stream_b [0..6]   <-- arrives cleanly on stream_b
        // pn4: stream_c [0..6]   <-- arrives cleanly on stream_c
        // pn5: stream_b [6..10]  <-- completes stream_b
        let pn1 = sender.send_stream_data(stream_a, b"HELLO", false, 100).unwrap();
        assert_eq!(pn1, 1);
        let pn2 = sender.send_stream_data(stream_a, b"WORLD", true, 101).unwrap();
        let pn3 = sender.send_stream_data(stream_b, b"STREAM", false, 102).unwrap();
        let pn4 = sender.send_stream_data(stream_c, b"FAST_C", true, 103).unwrap();
        let pn5 = sender.send_stream_data(stream_b, b"_B!!", true, 104).unwrap();

        // Deliver pn2, pn3, pn4, pn5 (drop pn1).
        receiver.recv_stream_frame(stream_a, 5, b"WORLD", true).unwrap();
        receiver.recv_stream_frame(stream_b, 0, b"STREAM", false).unwrap();
        receiver.recv_stream_frame(stream_c, 0, b"FAST_C", true).unwrap();
        receiver.recv_stream_frame(stream_b, 6, b"_B!!", true).unwrap();

        // Stream B and Stream C are immediately delivered & FIN without waiting for Stream A!
        assert_eq!(receiver.take_stream_delivered(stream_b), b"STREAM_B!!");
        assert!(receiver.is_stream_fin(stream_b));
        assert_eq!(receiver.take_stream_delivered(stream_c), b"FAST_C");
        assert!(receiver.is_stream_fin(stream_c));

        // Stream A is holding its out-of-order tail until [0..5] arrives.
        assert!(receiver.take_stream_delivered(stream_a).is_empty());
        assert!(!receiver.is_stream_fin(stream_a));
        assert_eq!(receiver.stream_ooo_count(stream_a), 1);

        // ACKs for pn2, pn3, pn4 reach sender: pn4 >= pn1 + 3 triggers RFC 9002 loss detection.
        sender.on_packet_ack(pn2);
        sender.on_packet_ack(pn3);
        assert_eq!(sender.pending_retransmits(), 0);
        sender.on_packet_ack(pn4);
        sender.on_packet_ack(pn5);
        assert_eq!(sender.pending_retransmits(), 1);
        assert_eq!(sender.stats().packets_lost, 1);

        // Retransmit only stream_a's missing chunk with a fresh packet number.
        let (re_pn, chunk) = sender.poll_retransmit(150).expect("retransmit stream_a");
        assert!(re_pn > pn5);
        assert_eq!(chunk.stream_id, stream_a);
        assert_eq!(chunk.offset, 0);
        assert_eq!(chunk.data, b"HELLO");

        // Receiver gets retransmitted [0..5] and delivers full contiguous "HELLOWORLD" + FIN.
        receiver
            .recv_stream_frame(chunk.stream_id, chunk.offset, &chunk.data, chunk.fin)
            .unwrap();
        assert_eq!(receiver.take_stream_delivered(stream_a), b"HELLOWORLD");
        assert!(receiver.is_stream_fin(stream_a));
        assert_eq!(receiver.stream_ooo_count(stream_a), 0);
        assert_eq!(sender.stats().packets_retransmitted, 1);
    }

    #[test]
    fn h2_priority_frame_updates_weight_and_rejects_self_dependency() {
        let mut mux = H2Mux::new_client();
        let s1 = mux.open_stream(&[(":method", "GET")], 16, false).unwrap();
        assert_eq!(mux.stream_priority(s1).unwrap().weight, 16);

        // Update priority via API -> queues PRIORITY frame and updates local weight.
        let updated = H2StreamPriority::new(200, 0, true);
        mux.set_stream_priority(s1, updated).unwrap();
        assert_eq!(mux.stream_priority(s1), Some(updated));
        let prio_frame = mux.poll_tx_frame().expect("priority frame");
        assert_eq!(prio_frame.header.frame_type, H2FrameType::Priority);
        assert_eq!(prio_frame.payload.len(), 5);

        // Self-dependency must fail with ProtocolError.
        assert_eq!(
            mux.set_stream_priority(s1, H2StreamPriority::new(32, s1, false)),
            Err(H2MuxError::ProtocolError)
        );

        // Peer receiving the PRIORITY frame updates its view of stream s1.
        let mut server = H2Mux::new_server();
        let hdr = mux.poll_tx_frame().unwrap();
        server.receive_frame(&hdr).unwrap();
        server.receive_frame(&prio_frame).unwrap();
        assert_eq!(server.stream_priority(s1), Some(updated));
    }

    #[test]
    fn h3_timeout_loss_detection_and_session_ticket_issuance() {
        let cid = ConnectionId::new(&[0x42; 8], 0, [0x99; 16]).unwrap();
        let mut session = H3Session::new(cid, NetworkInterface::Ethernet);
        session.complete_handshake();

        let s0 = session.open_bidi_stream();
        let pn1 = session.send_stream_data(s0, b"chunk-1", false, 1_000).unwrap();
        let _pn2 = session.send_stream_data(s0, b"chunk-2", true, 1_200).unwrap();

        // At t=1_250 with PTO=200ms, pn1 (age 250ms) times out, pn2 (age 50ms) does not.
        assert_eq!(session.detect_loss_timeout(1_250, 200), 1);
        assert_eq!(session.stats().packets_lost, 1);
        let (re_pn, chunk) = session.poll_retransmit(1_251).expect("retransmit pn1");
        assert!(re_pn > pn1);
        assert_eq!(chunk.data, b"chunk-1");

        // Issue a fresh 0-RTT ticket for future sessions.
        let ticket = H3ZeroRttTicket {
            ticket_id: b"fresh-ticket".to_vec(),
            server_name: "cdn.sexos.test".to_string(),
            alpn: "h3".to_string(),
            max_early_data: 4096,
            issued_at_ms: 1_300,
            lifetime_ms: 120_000,
            transport_params: H3TransportParams::default(),
        };
        session.issue_ticket(ticket.clone());
        assert_eq!(session.latest_ticket(), Some(&ticket));
    }
}
