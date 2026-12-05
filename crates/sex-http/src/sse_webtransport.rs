// SPDX-License-Identifier: GPL-3.0-only
//! W3C Server-Sent Events (SSE) incremental UTF-8 parser and HTTP/3 WebTransport
//! sans-I/O framing (`#![no_std]` + `alloc`).
//!
//! ## Server-Sent Events (WHATWG HTML §9.2)
//! - [`SseParser`] incrementally decodes arbitrary byte chunks (including split
//!   multi-byte UTF-8 sequences, split `\r\n` pairs, and split leading UTF-8 BOMs).
//! - Handles `event:`, `data:` (multi-line `\n`-joined), `id:` (`Last-Event-ID`
//!   persistence with U+0000 rejection), `retry:` (ASCII decimal ms), comments
//!   starting with `:`, and `\r\n` / `\r` / `\n` line endings.
//!
//! ## HTTP/3 WebTransport Framing (draft-ietf-webtrans-http3 / RFC 9297)
//! - [`WtDatagram`]: HTTP/3 datagram framing prefixed by `quarter_stream_id`
//!   (`session_id / 4`).
//! - [`WtBiStream`] / [`WtUniStream`]: Bidirectional (`0x41`) and unidirectional
//!   (`0x54`) WebTransport stream headers with per-stream & session flow-control
//!   credits.
//! - [`WtCloseCapsule`] & [`WtCapsule`]: RFC 9297 capsule framing including
//!   `CLOSE_WEBTRANSPORT_SESSION` (`0x2843`) and `DRAIN_WEBTRANSPORT_SESSION` (`0x78ae`).
//! - [`WebTransportSession`]: Sans-I/O session state machine coordinating stream
//!   allocation, credit accounting, datagrams, and graceful shutdown.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::h3::varint::{self, MAX_VARINT};

// ============================================================================
// Part 1: W3C Server-Sent Events (SSE) Incremental Parser
// ============================================================================

/// Default SSE event type when no `event:` field is specified (WHATWG HTML §9.2.6).
pub const SSE_DEFAULT_EVENT_TYPE: &str = "message";

/// UTF-8 Byte Order Mark (`U+FEFF`).
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// A single dispatched W3C Server-Sent Event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    /// Event type (`"message"` if omitted or empty).
    pub event: String,
    /// Multi-line `data:` payload joined with `'\n'` (final trailing `'\n'` stripped).
    pub data: String,
    /// Effective `Last-Event-ID` at the time this event was dispatched.
    pub id: String,
    /// Reconnection delay in milliseconds if a valid `retry:` field was present in this event block.
    pub retry: Option<u64>,
}

/// Incremental UTF-8 W3C Server-Sent Events (`text/event-stream`) parser.
#[derive(Clone, Debug)]
pub struct SseParser {
    /// Buffered leading bytes while checking for a single leading UTF-8 BOM.
    bom_checked: bool,
    bom_buf: [u8; 3],
    bom_len: usize,
    /// Incomplete trailing UTF-8 sequence (at most 3 bytes) carried across `feed()` calls.
    utf8_tail: [u8; 4],
    utf8_tail_len: usize,
    /// True if the previous chunk ended with `'\r'` so a leading `'\n'` must be swallowed.
    pending_lf: bool,
    /// Current line being accumulated (UTF-8).
    line_buf: String,
    /// Current event's `event:` buffer (empty means default `"message"`).
    event_type: String,
    /// Current event's `data:` buffer (each `data:` line appends `value + "\n"`).
    data_buf: String,
    /// Persistent `Last-Event-ID` across events (never cleared on dispatch).
    last_event_id: String,
    /// Persistent reconnection time (`retry:` in ms).
    retry_ms: Option<u64>,
    /// Per-event `retry:` value captured for the event currently being assembled.
    event_retry: Option<u64>,
    /// Total comment lines (`: ...`) ignored.
    comments_ignored: u64,
}

impl Default for SseParser {
    fn default() -> Self {
        Self::new()
    }
}

impl SseParser {
    /// Creates a new incremental SSE parser.
    pub fn new() -> Self {
        Self {
            bom_checked: false,
            bom_buf: [0u8; 3],
            bom_len: 0,
            utf8_tail: [0u8; 4],
            utf8_tail_len: 0,
            pending_lf: false,
            line_buf: String::new(),
            event_type: String::new(),
            data_buf: String::new(),
            last_event_id: String::new(),
            retry_ms: None,
            event_retry: None,
            comments_ignored: 0,
        }
    }

    /// Creates a new SSE parser pre-seeded with a reconnection `Last-Event-ID`.
    pub fn with_last_event_id(last_event_id: &str) -> Self {
        let mut p = Self::new();
        if !last_event_id.contains('\0') {
            p.last_event_id.push_str(last_event_id);
        }
        p
    }

    /// Returns the persistent `Last-Event-ID` buffer.
    #[inline]
    pub fn last_event_id(&self) -> &str {
        &self.last_event_id
    }

    /// Returns the most recent valid `retry:` reconnection delay in milliseconds.
    #[inline]
    pub fn retry_ms(&self) -> Option<u64> {
        self.retry_ms
    }

    /// Returns the total number of SSE comment lines (`:...`) ignored so far.
    #[inline]
    pub fn comments_ignored(&self) -> u64 {
        self.comments_ignored
    }

    /// Feeds an arbitrary UTF-8 string chunk into the parser and returns any dispatched events.
    pub fn feed_str(&mut self, chunk: &str) -> Vec<SseEvent> {
        self.feed(chunk.as_bytes())
    }

    /// Feeds an arbitrary byte chunk into the parser and returns any dispatched events.
    ///
    /// Handles split UTF-8 BOMs, split multi-byte UTF-8 characters, and split `\r\n` pairs
    /// across chunk boundaries without panicking.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let mut events = Vec::new();
        if chunk.is_empty() {
            return events;
        }

        let mut slice = chunk;

        // Strip at most one leading UTF-8 BOM (`0xEF 0xBB 0xBF`), even if split across chunks.
        if !self.bom_checked {
            while !slice.is_empty() && self.bom_len < 3 {
                let next = slice[0];
                if next == UTF8_BOM[self.bom_len] {
                    self.bom_buf[self.bom_len] = next;
                    self.bom_len += 1;
                    slice = &slice[1..];
                    if self.bom_len == 3 {
                        // Full BOM matched and stripped.
                        self.bom_checked = true;
                        self.bom_len = 0;
                        break;
                    }
                } else {
                    // Prefix did not match BOM; replay any buffered BOM-prefix bytes.
                    self.bom_checked = true;
                    let saved_len = self.bom_len;
                    let saved = self.bom_buf;
                    self.bom_len = 0;
                    if saved_len > 0 {
                        self.feed_utf8_bytes(&saved[..saved_len], &mut events);
                    }
                    break;
                }
            }
            if !self.bom_checked {
                // Still matching a partial BOM prefix at end of chunk; wait for more bytes.
                return events;
            }
        }

        if !slice.is_empty() {
            self.feed_utf8_bytes(slice, &mut events);
        }
        events
    }

    /// Signals end-of-stream, flushing any buffered partial BOM or incomplete trailing UTF-8 bytes.
    ///
    /// Per WHATWG HTML §9.2.6, an unterminated event block without a trailing blank line is
    /// discarded at EOF rather than dispatched.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        if !self.bom_checked && self.bom_len > 0 {
            self.bom_checked = true;
            let saved_len = self.bom_len;
            let saved = self.bom_buf;
            self.bom_len = 0;
            self.feed_utf8_bytes(&saved[..saved_len], &mut events);
        } else {
            self.bom_checked = true;
        }

        if self.utf8_tail_len > 0 {
            self.utf8_tail_len = 0;
            self.line_buf.push('\u{FFFD}');
        }

        // Discard any unterminated line/event buffer per W3C spec.
        self.line_buf.clear();
        self.data_buf.clear();
        self.event_type.clear();
        self.event_retry = None;
        self.pending_lf = false;
        events
    }

    /// Incrementally decodes UTF-8 bytes (handling incomplete trailing sequences and replacing
    /// invalid byte sequences with `U+FFFD`) and feeds decoded text into the line scanner.
    fn feed_utf8_bytes(&mut self, mut bytes: &[u8], events: &mut Vec<SseEvent>) {
        // First try to complete any pending multi-byte UTF-8 sequence from the previous chunk.
        if self.utf8_tail_len > 0 {
            while !bytes.is_empty() && self.utf8_tail_len < 4 {
                self.utf8_tail[self.utf8_tail_len] = bytes[0];
                self.utf8_tail_len += 1;
                bytes = &bytes[1..];

                let buf = &self.utf8_tail[..self.utf8_tail_len];
                match core::str::from_utf8(buf) {
                    Ok(valid) => {
                        let s = String::from(valid);
                        self.utf8_tail_len = 0;
                        self.process_str(&s, events);
                        break;
                    }
                    Err(e) => {
                        let valid_up_to = e.valid_up_to();
                        if valid_up_to > 0 {
                            if let Ok(valid) = core::str::from_utf8(&buf[..valid_up_to]) {
                                let s = String::from(valid);
                                self.process_str(&s, events);
                            }
                            let rem = self.utf8_tail_len - valid_up_to;
                            self.utf8_tail.copy_within(valid_up_to..self.utf8_tail_len, 0);
                            self.utf8_tail_len = rem;
                        }
                        if let Some(err_len) = e.error_len() {
                            // Definitely invalid sequence -> emit U+FFFD and drop `err_len` bytes.
                            self.process_str("\u{FFFD}", events);
                            let rem = self.utf8_tail_len - err_len;
                            self.utf8_tail.copy_within(err_len..self.utf8_tail_len, 0);
                            self.utf8_tail_len = rem;
                            if self.utf8_tail_len == 0 {
                                break;
                            }
                        }
                        // Else: error_len() is None => valid incomplete prefix, keep pulling bytes.
                    }
                }
            }
            if self.utf8_tail_len > 0 && bytes.is_empty() {
                // Still an incomplete sequence at end of chunk.
                return;
            }
        }

        // Now decode the main slice in streaming UTF-8 chunks.
        while !bytes.is_empty() {
            match core::str::from_utf8(bytes) {
                Ok(valid) => {
                    self.process_str(valid, events);
                    break;
                }
                Err(e) => {
                    let valid_up_to = e.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(valid) = core::str::from_utf8(&bytes[..valid_up_to]) {
                            self.process_str(valid, events);
                        }
                    }
                    bytes = &bytes[valid_up_to..];
                    match e.error_len() {
                        Some(err_len) => {
                            self.process_str("\u{FFFD}", events);
                            bytes = &bytes[err_len..];
                        }
                        None => {
                            // Incomplete trailing UTF-8 sequence (1..=3 bytes).
                            let len = bytes.len().min(4);
                            self.utf8_tail[..len].copy_from_slice(&bytes[..len]);
                            self.utf8_tail_len = len;
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Scans decoded UTF-8 text for `\r\n`, `\n`, and `\r` line boundaries.
    fn process_str(&mut self, text: &str, events: &mut Vec<SseEvent>) {
        let mut s = text;
        if self.pending_lf {
            self.pending_lf = false;
            if let Some(rest) = s.strip_prefix('\n') {
                s = rest;
            }
        }

        let bytes = s.as_bytes();
        let mut start = 0usize;
        let mut i = 0usize;

        while i < bytes.len() {
            match bytes[i] {
                b'\n' => {
                    self.line_buf.push_str(&s[start..i]);
                    self.process_line(events);
                    i += 1;
                    start = i;
                }
                b'\r' => {
                    self.line_buf.push_str(&s[start..i]);
                    self.process_line(events);
                    if i + 1 < bytes.len() {
                        if bytes[i + 1] == b'\n' {
                            i += 2;
                        } else {
                            i += 1;
                        }
                    } else {
                        self.pending_lf = true;
                        i += 1;
                    }
                    start = i;
                }
                _ => {
                    i += 1;
                }
            }
        }

        if start < bytes.len() {
            self.line_buf.push_str(&s[start..]);
        }
    }

    /// Interprets one complete SSE line per WHATWG HTML §9.2.6.
    fn process_line(&mut self, events: &mut Vec<SseEvent>) {
        if self.line_buf.is_empty() {
            self.dispatch_event(events);
            return;
        }

        // Line starting with ':' is a comment -> ignore.
        if self.line_buf.starts_with(':') {
            self.comments_ignored = self.comments_ignored.saturating_add(1);
            self.line_buf.clear();
            return;
        }

        let line = core::mem::take(&mut self.line_buf);
        let (field, raw_value) = match line.find(':') {
            Some(idx) => (&line[..idx], &line[idx + 1..]),
            None => (line.as_str(), ""),
        };

        // Strip at most one leading U+0020 SPACE from value.
        let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);

        match field {
            "event" => {
                self.event_type.clear();
                self.event_type.push_str(value);
            }
            "data" => {
                self.data_buf.push_str(value);
                self.data_buf.push('\n');
            }
            "id" => {
                // WHATWG HTML §9.2.6: ignore `id` field if value contains U+0000 NULL.
                if !value.contains('\0') {
                    self.last_event_id.clear();
                    self.last_event_id.push_str(value);
                }
            }
            "retry" => {
                // Must consist solely of ASCII digits `0..=9`.
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(ms) = value.parse::<u64>() {
                        self.retry_ms = Some(ms);
                        self.event_retry = Some(ms);
                    }
                }
            }
            _ => {
                // Unknown fields are ignored per spec.
            }
        }
    }

    /// Dispatches the accumulated event on a blank line (WHATWG HTML §9.2.6).
    fn dispatch_event(&mut self, events: &mut Vec<SseEvent>) {
        if self.data_buf.is_empty() {
            // Empty data buffer: reset event type and per-event retry, do not dispatch.
            self.event_type.clear();
            self.event_retry = None;
            return;
        }

        // Remove the single trailing LF appended after the last `data:` line.
        if self.data_buf.ends_with('\n') {
            self.data_buf.pop();
        }

        let event = if self.event_type.is_empty() {
            String::from(SSE_DEFAULT_EVENT_TYPE)
        } else {
            core::mem::take(&mut self.event_type)
        };
        let data = core::mem::take(&mut self.data_buf);
        let retry = self.event_retry.take();

        events.push(SseEvent {
            event,
            data,
            id: self.last_event_id.clone(),
            retry,
        });
    }
}

// ============================================================================
// Part 2: HTTP/3 WebTransport Framing & Session State Machine
// ============================================================================

/// WebTransport unidirectional stream type varint (`0x54`, draft-ietf-webtrans-http3 §4.1).
pub const WEBTRANSPORT_UNI_STREAM_TYPE: u64 = 0x54;

/// WebTransport bidirectional stream signal varint (`0x41`, draft-ietf-webtrans-http3 §4.2).
pub const WEBTRANSPORT_BI_STREAM_TYPE: u64 = 0x41;

/// `CLOSE_WEBTRANSPORT_SESSION` capsule type (`0x2843`, draft-ietf-webtrans-http3 §5).
pub const CAPSULE_CLOSE_WEBTRANSPORT_SESSION: u64 = 0x2843;

/// `DRAIN_WEBTRANSPORT_SESSION` capsule type (`0x78ae`, draft-ietf-webtrans-http3 §5).
pub const CAPSULE_DRAIN_WEBTRANSPORT_SESSION: u64 = 0x78ae;

/// Maximum UTF-8 byte length of the `CLOSE_WEBTRANSPORT_SESSION` application error message.
pub const MAX_CLOSE_REASON_BYTES: usize = 1024;

/// Default initial per-stream flow-control credit (64 KiB).
pub const DEFAULT_STREAM_CREDIT: u64 = 65_536;

/// Default initial session-level send credit (256 KiB).
pub const DEFAULT_SESSION_CREDIT: u64 = 262_144;

/// Default maximum HTTP/3 datagram payload size (1200 bytes conservative QUIC MTU).
pub const DEFAULT_MAX_DATAGRAM_SIZE: usize = 1200;

/// Errors returned by WebTransport framing and session operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WtError {
    /// Input buffer ended before a complete varint, header, or capsule was decoded.
    Truncated,
    /// Value exceeded QUIC 62-bit varint maximum (`2^62 - 1`).
    VarintOverflow,
    /// Session ID was not a valid client-initiated bidirectional stream ID (`id % 4 != 0`).
    InvalidSessionId(u64),
    /// Decoded stream type or session ID did not match the expected WebTransport header.
    InvalidStreamHeader,
    /// Datagram or stream belonged to a different WebTransport session.
    SessionMismatch { expected: u64, got: u64 },
    /// Session is already draining or closed and cannot open new streams or send datagrams.
    SessionClosed,
    /// Stream concurrency limit (`max_bi_streams` / `max_uni_streams`) exhausted.
    StreamLimitReached,
    /// Stream or session flow-control credit exhausted.
    FlowControlBlocked,
    /// Datagram payload exceeded configured `max_datagram_size`.
    DatagramTooLarge { len: usize, max: usize },
    /// `CLOSE_WEBTRANSPORT_SESSION` capsule was malformed (truncated, bad UTF-8, or reason > 1024B).
    InvalidCloseCapsule,
    /// Stream ID does not exist or is already closed for writing.
    StreamNotFound(u64),
    /// Stream write attempted after `FIN` was already sent.
    StreamFinSent,
}

/// Endpoint role for a WebTransport session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WtRole {
    Client,
    Server,
}

/// Lifecycle state of a [`WebTransportSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WtSessionState {
    /// Session is open and accepts streams and datagrams.
    Open,
    /// Session received or sent `DRAIN_WEBTRANSPORT_SESSION`; no new streams may be opened.
    Draining,
    /// Session closed via `CLOSE_WEBTRANSPORT_SESSION`.
    Closed { error_code: u32, reason: String },
}

/// HTTP/3 WebTransport datagram (`quarter_stream_id` varint + raw payload).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WtDatagram {
    /// WebTransport session ID (always a multiple of 4: `quarter_stream_id * 4`).
    pub session_id: u64,
    /// Raw datagram payload bytes.
    pub payload: Vec<u8>,
}

impl WtDatagram {
    /// Creates a new WebTransport datagram for `session_id` (must satisfy `session_id % 4 == 0`).
    pub fn new(session_id: u64, payload: Vec<u8>) -> Result<Self, WtError> {
        if session_id % 4 != 0 || session_id > MAX_VARINT {
            return Err(WtError::InvalidSessionId(session_id));
        }
        Ok(Self {
            session_id,
            payload,
        })
    }

    /// Returns the RFC 9297 quarter-stream-ID (`session_id / 4`).
    #[inline]
    pub const fn quarter_stream_id(&self) -> u64 {
        self.session_id / 4
    }

    /// Encodes this datagram onto `out` as `varint(quarter_stream_id) || payload`.
    pub fn encode_into(&self, out: &mut Vec<u8>) -> Result<usize, WtError> {
        let qsid = self.quarter_stream_id();
        let start = out.len();
        varint::encode(qsid, out).map_err(|_| WtError::VarintOverflow)?;
        out.extend_from_slice(&self.payload);
        Ok(out.len() - start)
    }

    /// Encodes this datagram into a newly allocated wire buffer.
    pub fn encode(&self) -> Result<Vec<u8>, WtError> {
        let mut out = Vec::with_capacity(8 + self.payload.len());
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// Decodes a wire HTTP/3 datagram frame into a [`WtDatagram`].
    pub fn decode(wire: &[u8]) -> Result<Self, WtError> {
        let (qsid, consumed) = varint::decode(wire).map_err(|_| WtError::Truncated)?;
        let session_id = qsid
            .checked_mul(4)
            .filter(|&id| id <= MAX_VARINT)
            .ok_or(WtError::VarintOverflow)?;
        Ok(Self {
            session_id,
            payload: wire[consumed..].to_vec(),
        })
    }
}

/// `CLOSE_WEBTRANSPORT_SESSION` RFC 9297 capsule payload (`0x2843`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WtCloseCapsule {
    /// 32-bit application-defined error code.
    pub error_code: u32,
    /// Optional UTF-8 diagnostic reason (at most 1024 bytes).
    pub reason: String,
}

impl WtCloseCapsule {
    /// Creates a validated `CLOSE_WEBTRANSPORT_SESSION` capsule.
    pub fn new(error_code: u32, reason: &str) -> Result<Self, WtError> {
        if reason.len() > MAX_CLOSE_REASON_BYTES {
            return Err(WtError::InvalidCloseCapsule);
        }
        Ok(Self {
            error_code,
            reason: String::from(reason),
        })
    }

    /// Encodes the full RFC 9297 capsule (`type=0x2843`, `length`, `error_code`, `reason`).
    pub fn encode(&self) -> Result<Vec<u8>, WtError> {
        if self.reason.len() > MAX_CLOSE_REASON_BYTES {
            return Err(WtError::InvalidCloseCapsule);
        }
        let payload_len = 4u64 + (self.reason.len() as u64);
        let mut out = Vec::with_capacity(8 + payload_len as usize);
        varint::encode(CAPSULE_CLOSE_WEBTRANSPORT_SESSION, &mut out)
            .map_err(|_| WtError::VarintOverflow)?;
        varint::encode(payload_len, &mut out).map_err(|_| WtError::VarintOverflow)?;
        out.extend_from_slice(&self.error_code.to_be_bytes());
        out.extend_from_slice(self.reason.as_bytes());
        Ok(out)
    }

    /// Decodes a `CLOSE_WEBTRANSPORT_SESSION` capsule from `wire`, returning `(capsule, bytes_consumed)`.
    pub fn decode(wire: &[u8]) -> Result<(Self, usize), WtError> {
        let (capsule, consumed) = WtCapsule::decode(wire)?;
        match capsule {
            WtCapsule::CloseSession(close) => Ok((close, consumed)),
            _ => Err(WtError::InvalidCloseCapsule),
        }
    }
}

/// Decoded RFC 9297 capsule carried on the WebTransport CONNECT stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WtCapsule {
    /// `CLOSE_WEBTRANSPORT_SESSION` (`0x2843`).
    CloseSession(WtCloseCapsule),
    /// `DRAIN_WEBTRANSPORT_SESSION` (`0x78ae`).
    DrainSession,
    /// Unknown capsule type (must be ignored by endpoints per RFC 9297 §3.2).
    Unknown { capsule_type: u64, payload: Vec<u8> },
}

impl WtCapsule {
    /// Encodes a `DRAIN_WEBTRANSPORT_SESSION` capsule (`type=0x78ae`, `length=0`).
    pub fn encode_drain() -> Vec<u8> {
        let mut out = Vec::with_capacity(8);
        let _ = varint::encode(CAPSULE_DRAIN_WEBTRANSPORT_SESSION, &mut out);
        let _ = varint::encode(0, &mut out);
        out
    }

    /// Decodes one RFC 9297 capsule from `wire`, returning `(capsule, bytes_consumed)`.
    pub fn decode(wire: &[u8]) -> Result<(Self, usize), WtError> {
        let (ctype, n1) = varint::decode(wire).map_err(|_| WtError::Truncated)?;
        let (clen, n2) = varint::decode(&wire[n1..]).map_err(|_| WtError::Truncated)?;
        let header_len = n1 + n2;
        let clen_usize = usize::try_from(clen).map_err(|_| WtError::VarintOverflow)?;
        let end = header_len
            .checked_add(clen_usize)
            .ok_or(WtError::Truncated)?;
        let payload = wire.get(header_len..end).ok_or(WtError::Truncated)?;

        match ctype {
            CAPSULE_CLOSE_WEBTRANSPORT_SESSION => {
                if payload.len() < 4 || payload.len() - 4 > MAX_CLOSE_REASON_BYTES {
                    return Err(WtError::InvalidCloseCapsule);
                }
                let error_code =
                    u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
                let reason = core::str::from_utf8(&payload[4..])
                    .map_err(|_| WtError::InvalidCloseCapsule)?;
                Ok((
                    WtCapsule::CloseSession(WtCloseCapsule {
                        error_code,
                        reason: String::from(reason),
                    }),
                    end,
                ))
            }
            CAPSULE_DRAIN_WEBTRANSPORT_SESSION => {
                if !payload.is_empty() {
                    return Err(WtError::InvalidCloseCapsule);
                }
                Ok((WtCapsule::DrainSession, end))
            }
            _ => Ok((
                WtCapsule::Unknown {
                    capsule_type: ctype,
                    payload: payload.to_vec(),
                },
                end,
            )),
        }
    }
}

/// WebTransport bidirectional stream with send/receive flow-control credits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WtBiStream {
    pub stream_id: u64,
    pub session_id: u64,
    pub send_credit: u64,
    pub recv_credit: u64,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub send_fin: bool,
    pub recv_fin: bool,
    send_buf: Vec<u8>,
    recv_buf: Vec<u8>,
}

impl WtBiStream {
    /// Creates a new bidirectional stream state with the given initial send/recv credits.
    pub fn new(stream_id: u64, session_id: u64, send_credit: u64, recv_credit: u64) -> Self {
        Self {
            stream_id,
            session_id,
            send_credit,
            recv_credit,
            bytes_sent: 0,
            bytes_received: 0,
            send_fin: false,
            recv_fin: false,
            send_buf: Vec::new(),
            recv_buf: Vec::new(),
        }
    }

    /// Encodes the WebTransport bidirectional stream header (`0x41` + `session_id`).
    pub fn encode_header(session_id: u64) -> Result<Vec<u8>, WtError> {
        let mut out = Vec::with_capacity(16);
        varint::encode(WEBTRANSPORT_BI_STREAM_TYPE, &mut out)
            .map_err(|_| WtError::VarintOverflow)?;
        varint::encode(session_id, &mut out).map_err(|_| WtError::VarintOverflow)?;
        Ok(out)
    }

    /// Decodes a WebTransport bidirectional stream header, returning `(session_id, bytes_consumed)`.
    pub fn decode_header(wire: &[u8]) -> Result<(u64, usize), WtError> {
        let (signal, n1) = varint::decode(wire).map_err(|_| WtError::Truncated)?;
        if signal != WEBTRANSPORT_BI_STREAM_TYPE {
            return Err(WtError::InvalidStreamHeader);
        }
        let (session_id, n2) = varint::decode(&wire[n1..]).map_err(|_| WtError::Truncated)?;
        if session_id % 4 != 0 {
            return Err(WtError::InvalidSessionId(session_id));
        }
        Ok((session_id, n1 + n2))
    }

    /// Writes up to available `send_credit` bytes into the stream's outbound buffer.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, WtError> {
        if self.send_fin {
            return Err(WtError::StreamFinSent);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.send_credit == 0 {
            return Err(WtError::FlowControlBlocked);
        }
        let allowed = (data.len() as u64).min(self.send_credit) as usize;
        self.send_buf.extend_from_slice(&data[..allowed]);
        self.send_credit -= allowed as u64;
        self.bytes_sent = self.bytes_sent.saturating_add(allowed as u64);
        Ok(allowed)
    }

    /// Grants additional send flow-control credit (e.g. upon `MAX_STREAM_DATA`).
    pub fn grant_send_credit(&mut self, bytes: u64) {
        self.send_credit = self.send_credit.saturating_add(bytes);
    }

    /// Marks the send half as finished (`FIN`).
    pub fn finish_send(&mut self) {
        self.send_fin = true;
    }

    /// Takes queued outbound bytes for transmission by the QUIC layer.
    pub fn take_outbound(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.send_buf)
    }

    /// Feeds inbound bytes from the peer, enforcing `recv_credit`.
    pub fn on_recv(&mut self, data: &[u8], fin: bool) -> Result<(), WtError> {
        let len = data.len() as u64;
        if len > self.recv_credit {
            return Err(WtError::FlowControlBlocked);
        }
        self.recv_credit -= len;
        self.bytes_received = self.bytes_received.saturating_add(len);
        self.recv_buf.extend_from_slice(data);
        if fin {
            self.recv_fin = true;
        }
        Ok(())
    }

    /// Reads and drains buffered inbound bytes, replenishing `recv_credit` by the drained amount.
    pub fn take_inbound(&mut self) -> Vec<u8> {
        let data = core::mem::take(&mut self.recv_buf);
        self.recv_credit = self.recv_credit.saturating_add(data.len() as u64);
        data
    }
}

/// WebTransport unidirectional stream (either outbound send-only or inbound recv-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WtUniStream {
    pub stream_id: u64,
    pub session_id: u64,
    pub is_outbound: bool,
    pub credit: u64,
    pub bytes_transferred: u64,
    pub fin: bool,
    buf: Vec<u8>,
}

impl WtUniStream {
    /// Creates a new outbound unidirectional stream.
    pub fn new_outbound(stream_id: u64, session_id: u64, send_credit: u64) -> Self {
        Self {
            stream_id,
            session_id,
            is_outbound: true,
            credit: send_credit,
            bytes_transferred: 0,
            fin: false,
            buf: Vec::new(),
        }
    }

    /// Creates a new inbound unidirectional stream.
    pub fn new_inbound(stream_id: u64, session_id: u64, recv_credit: u64) -> Self {
        Self {
            stream_id,
            session_id,
            is_outbound: false,
            credit: recv_credit,
            bytes_transferred: 0,
            fin: false,
            buf: Vec::new(),
        }
    }

    /// Encodes the WebTransport unidirectional stream header (`0x54` + `session_id`).
    pub fn encode_header(session_id: u64) -> Result<Vec<u8>, WtError> {
        let mut out = Vec::with_capacity(16);
        varint::encode(WEBTRANSPORT_UNI_STREAM_TYPE, &mut out)
            .map_err(|_| WtError::VarintOverflow)?;
        varint::encode(session_id, &mut out).map_err(|_| WtError::VarintOverflow)?;
        Ok(out)
    }

    /// Decodes a WebTransport unidirectional stream header, returning `(session_id, bytes_consumed)`.
    pub fn decode_header(wire: &[u8]) -> Result<(u64, usize), WtError> {
        let (stream_type, n1) = varint::decode(wire).map_err(|_| WtError::Truncated)?;
        if stream_type != WEBTRANSPORT_UNI_STREAM_TYPE {
            return Err(WtError::InvalidStreamHeader);
        }
        let (session_id, n2) = varint::decode(&wire[n1..]).map_err(|_| WtError::Truncated)?;
        if session_id % 4 != 0 {
            return Err(WtError::InvalidSessionId(session_id));
        }
        Ok((session_id, n1 + n2))
    }

    /// Writes up to available send `credit` bytes on an outbound unidirectional stream.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, WtError> {
        if !self.is_outbound || self.fin {
            return Err(WtError::StreamFinSent);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.credit == 0 {
            return Err(WtError::FlowControlBlocked);
        }
        let allowed = (data.len() as u64).min(self.credit) as usize;
        self.buf.extend_from_slice(&data[..allowed]);
        self.credit -= allowed as u64;
        self.bytes_transferred = self.bytes_transferred.saturating_add(allowed as u64);
        Ok(allowed)
    }

    /// Grants additional send flow-control credit on an outbound unidirectional stream.
    pub fn grant_credit(&mut self, bytes: u64) {
        self.credit = self.credit.saturating_add(bytes);
    }

    /// Marks the outbound stream as finished (`FIN`).
    pub fn finish(&mut self) {
        self.fin = true;
    }

    /// Feeds inbound bytes on an inbound unidirectional stream, enforcing `credit`.
    pub fn on_recv(&mut self, data: &[u8], fin: bool) -> Result<(), WtError> {
        if self.is_outbound {
            return Err(WtError::InvalidStreamHeader);
        }
        let len = data.len() as u64;
        if len > self.credit {
            return Err(WtError::FlowControlBlocked);
        }
        self.credit -= len;
        self.bytes_transferred = self.bytes_transferred.saturating_add(len);
        self.buf.extend_from_slice(data);
        if fin {
            self.fin = true;
        }
        Ok(())
    }

    /// Drains queued bytes (outbound for TX, or inbound for application consumption).
    pub fn take_bytes(&mut self) -> Vec<u8> {
        let data = core::mem::take(&mut self.buf);
        if !self.is_outbound {
            self.credit = self.credit.saturating_add(data.len() as u64);
        }
        data
    }
}

/// Sans-I/O HTTP/3 WebTransport Session state machine.
#[derive(Clone, Debug)]
pub struct WebTransportSession {
    role: WtRole,
    session_id: u64,
    state: WtSessionState,
    next_bi_stream_id: u64,
    next_uni_stream_id: u64,
    /// Remaining credit for locally initiated bidirectional streams.
    bi_stream_credit: u64,
    /// Remaining credit for locally initiated unidirectional streams.
    uni_stream_credit: u64,
    /// Session-wide outbound data flow-control credit.
    session_send_credit: u64,
    /// Initial send/recv credit assigned to newly opened or accepted streams.
    initial_stream_send_credit: u64,
    initial_stream_recv_credit: u64,
    /// Maximum HTTP/3 datagram payload size.
    max_datagram_size: usize,
    bi_streams: BTreeMap<u64, WtBiStream>,
    uni_streams: BTreeMap<u64, WtUniStream>,
}

impl WebTransportSession {
    /// Creates a new client-side WebTransport session bound to `session_id` (must be `4 * k`).
    pub fn new_client(session_id: u64) -> Result<Self, WtError> {
        Self::new(WtRole::Client, session_id)
    }

    /// Creates a new server-side WebTransport session bound to `session_id` (must be `4 * k`).
    pub fn new_server(session_id: u64) -> Result<Self, WtError> {
        Self::new(WtRole::Server, session_id)
    }

    fn new(role: WtRole, session_id: u64) -> Result<Self, WtError> {
        if session_id % 4 != 0 || session_id > MAX_VARINT {
            return Err(WtError::InvalidSessionId(session_id));
        }
        // RFC 9000 §2.1 stream ID numbering:
        // Client bidi = 4*n + 0 (start after session_id if client), Server bidi = 4*n + 1
        // Client uni  = 4*n + 2, Server uni = 4*n + 3
        let (next_bi_stream_id, next_uni_stream_id) = match role {
            WtRole::Client => (session_id.saturating_add(4), 2),
            WtRole::Server => (1, 3),
        };
        Ok(Self {
            role,
            session_id,
            state: WtSessionState::Open,
            next_bi_stream_id,
            next_uni_stream_id,
            bi_stream_credit: 16,
            uni_stream_credit: 16,
            session_send_credit: DEFAULT_SESSION_CREDIT,
            initial_stream_send_credit: DEFAULT_STREAM_CREDIT,
            initial_stream_recv_credit: DEFAULT_STREAM_CREDIT,
            max_datagram_size: DEFAULT_MAX_DATAGRAM_SIZE,
            bi_streams: BTreeMap::new(),
            uni_streams: BTreeMap::new(),
        })
    }

    /// Configures stream concurrency limits, flow-control credits, and max datagram size.
    pub fn configure_limits(
        &mut self,
        bi_stream_credit: u64,
        uni_stream_credit: u64,
        session_send_credit: u64,
        initial_stream_send_credit: u64,
        initial_stream_recv_credit: u64,
        max_datagram_size: usize,
    ) {
        self.bi_stream_credit = bi_stream_credit;
        self.uni_stream_credit = uni_stream_credit;
        self.session_send_credit = session_send_credit;
        self.initial_stream_send_credit = initial_stream_send_credit;
        self.initial_stream_recv_credit = initial_stream_recv_credit;
        self.max_datagram_size = max_datagram_size;
    }

    /// Returns the endpoint role.
    #[inline]
    pub fn role(&self) -> WtRole {
        self.role
    }

    /// Returns the CONNECT stream ID serving as this WebTransport session ID.
    #[inline]
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Returns the quarter-stream-ID (`session_id / 4`) used in HTTP/3 datagram framing.
    #[inline]
    pub fn quarter_stream_id(&self) -> u64 {
        self.session_id / 4
    }

    /// Returns the current lifecycle state of this session.
    #[inline]
    pub fn state(&self) -> &WtSessionState {
        &self.state
    }

    /// Returns remaining session-level outbound flow-control credit in bytes.
    #[inline]
    pub fn session_send_credit(&self) -> u64 {
        self.session_send_credit
    }

    /// Grants additional session-level outbound data credit.
    pub fn grant_session_send_credit(&mut self, bytes: u64) {
        self.session_send_credit = self.session_send_credit.saturating_add(bytes);
    }

    /// Grants additional locally-initiated bidirectional stream credit.
    pub fn grant_bi_stream_credit(&mut self, count: u64) {
        self.bi_stream_credit = self.bi_stream_credit.saturating_add(count);
    }

    /// Grants additional locally-initiated unidirectional stream credit.
    pub fn grant_uni_stream_credit(&mut self, count: u64) {
        self.uni_stream_credit = self.uni_stream_credit.saturating_add(count);
    }

    /// Opens a new bidirectional WebTransport stream, returning `(stream_id, wire_header)`.
    pub fn open_bi_stream(&mut self) -> Result<(u64, Vec<u8>), WtError> {
        if self.state != WtSessionState::Open {
            return Err(WtError::SessionClosed);
        }
        if self.bi_stream_credit == 0 {
            return Err(WtError::StreamLimitReached);
        }
        let stream_id = self.next_bi_stream_id;
        if stream_id > MAX_VARINT {
            return Err(WtError::VarintOverflow);
        }
        let header = WtBiStream::encode_header(self.session_id)?;
        self.next_bi_stream_id = stream_id.saturating_add(4);
        self.bi_stream_credit -= 1;

        let stream = WtBiStream::new(
            stream_id,
            self.session_id,
            self.initial_stream_send_credit,
            self.initial_stream_recv_credit,
        );
        self.bi_streams.insert(stream_id, stream);
        Ok((stream_id, header))
    }

    /// Opens a new outbound unidirectional WebTransport stream, returning `(stream_id, wire_header)`.
    pub fn open_uni_stream(&mut self) -> Result<(u64, Vec<u8>), WtError> {
        if self.state != WtSessionState::Open {
            return Err(WtError::SessionClosed);
        }
        if self.uni_stream_credit == 0 {
            return Err(WtError::StreamLimitReached);
        }
        let stream_id = self.next_uni_stream_id;
        if stream_id > MAX_VARINT {
            return Err(WtError::VarintOverflow);
        }
        let header = WtUniStream::encode_header(self.session_id)?;
        self.next_uni_stream_id = stream_id.saturating_add(4);
        self.uni_stream_credit -= 1;

        let stream =
            WtUniStream::new_outbound(stream_id, self.session_id, self.initial_stream_send_credit);
        self.uni_streams.insert(stream_id, stream);
        Ok((stream_id, header))
    }

    /// Accepts a peer-initiated bidirectional stream by decoding its `0x41 + session_id` header.
    ///
    /// Returns the number of header bytes consumed.
    pub fn accept_bi_stream(&mut self, stream_id: u64, wire: &[u8]) -> Result<usize, WtError> {
        if self.state != WtSessionState::Open {
            return Err(WtError::SessionClosed);
        }
        let (sid, consumed) = WtBiStream::decode_header(wire)?;
        if sid != self.session_id {
            return Err(WtError::SessionMismatch {
                expected: self.session_id,
                got: sid,
            });
        }
        let stream = WtBiStream::new(
            stream_id,
            self.session_id,
            self.initial_stream_send_credit,
            self.initial_stream_recv_credit,
        );
        self.bi_streams.insert(stream_id, stream);
        Ok(consumed)
    }

    /// Accepts a peer-initiated unidirectional stream by decoding its `0x54 + session_id` header.
    ///
    /// Returns the number of header bytes consumed.
    pub fn accept_uni_stream(&mut self, stream_id: u64, wire: &[u8]) -> Result<usize, WtError> {
        if self.state != WtSessionState::Open {
            return Err(WtError::SessionClosed);
        }
        let (sid, consumed) = WtUniStream::decode_header(wire)?;
        if sid != self.session_id {
            return Err(WtError::SessionMismatch {
                expected: self.session_id,
                got: sid,
            });
        }
        let stream =
            WtUniStream::new_inbound(stream_id, self.session_id, self.initial_stream_recv_credit);
        self.uni_streams.insert(stream_id, stream);
        Ok(consumed)
    }

    /// Writes payload bytes to a bidirectional stream, enforcing both stream and session credits.
    pub fn write_bi(&mut self, stream_id: u64, data: &[u8]) -> Result<usize, WtError> {
        if matches!(self.state, WtSessionState::Closed { .. }) {
            return Err(WtError::SessionClosed);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.session_send_credit == 0 {
            return Err(WtError::FlowControlBlocked);
        }
        let cap = (data.len() as u64).min(self.session_send_credit) as usize;
        let stream = self
            .bi_streams
            .get_mut(&stream_id)
            .ok_or(WtError::StreamNotFound(stream_id))?;
        let written = stream.write(&data[..cap])?;
        self.session_send_credit -= written as u64;
        Ok(written)
    }

    /// Writes payload bytes to an outbound unidirectional stream, enforcing both stream and session credits.
    pub fn write_uni(&mut self, stream_id: u64, data: &[u8]) -> Result<usize, WtError> {
        if matches!(self.state, WtSessionState::Closed { .. }) {
            return Err(WtError::SessionClosed);
        }
        if data.is_empty() {
            return Ok(0);
        }
        if self.session_send_credit == 0 {
            return Err(WtError::FlowControlBlocked);
        }
        let cap = (data.len() as u64).min(self.session_send_credit) as usize;
        let stream = self
            .uni_streams
            .get_mut(&stream_id)
            .ok_or(WtError::StreamNotFound(stream_id))?;
        let written = stream.write(&data[..cap])?;
        self.session_send_credit -= written as u64;
        Ok(written)
    }

    /// Accesses a bidirectional stream by ID.
    pub fn bi_stream(&self, stream_id: u64) -> Option<&WtBiStream> {
        self.bi_streams.get(&stream_id)
    }

    /// Mutably accesses a bidirectional stream by ID.
    pub fn bi_stream_mut(&mut self, stream_id: u64) -> Option<&mut WtBiStream> {
        self.bi_streams.get_mut(&stream_id)
    }

    /// Accesses a unidirectional stream by ID.
    pub fn uni_stream(&self, stream_id: u64) -> Option<&WtUniStream> {
        self.uni_streams.get(&stream_id)
    }

    /// Mutably accesses a unidirectional stream by ID.
    pub fn uni_stream_mut(&mut self, stream_id: u64) -> Option<&mut WtUniStream> {
        self.uni_streams.get_mut(&stream_id)
    }

    /// Frames an outbound HTTP/3 WebTransport datagram for this session.
    pub fn send_datagram(&self, payload: &[u8]) -> Result<Vec<u8>, WtError> {
        if matches!(self.state, WtSessionState::Closed { .. }) {
            return Err(WtError::SessionClosed);
        }
        if payload.len() > self.max_datagram_size {
            return Err(WtError::DatagramTooLarge {
                len: payload.len(),
                max: self.max_datagram_size,
            });
        }
        let dgram = WtDatagram::new(self.session_id, payload.to_vec())?;
        dgram.encode()
    }

    /// Decodes an inbound HTTP/3 datagram and verifies it targets this session.
    pub fn recv_datagram(&self, wire: &[u8]) -> Result<WtDatagram, WtError> {
        if matches!(self.state, WtSessionState::Closed { .. }) {
            return Err(WtError::SessionClosed);
        }
        let dgram = WtDatagram::decode(wire)?;
        if dgram.session_id != self.session_id {
            return Err(WtError::SessionMismatch {
                expected: self.session_id,
                got: dgram.session_id,
            });
        }
        Ok(dgram)
    }

    /// Initiates graceful session drain (`DRAIN_WEBTRANSPORT_SESSION`) and returns the capsule wire bytes.
    pub fn drain(&mut self) -> Result<Vec<u8>, WtError> {
        if matches!(self.state, WtSessionState::Closed { .. }) {
            return Err(WtError::SessionClosed);
        }
        self.state = WtSessionState::Draining;
        Ok(WtCapsule::encode_drain())
    }

    /// Closes this WebTransport session and returns the encoded `CLOSE_WEBTRANSPORT_SESSION` capsule.
    pub fn close(&mut self, error_code: u32, reason: &str) -> Result<Vec<u8>, WtError> {
        let capsule = WtCloseCapsule::new(error_code, reason)?;
        let wire = capsule.encode()?;
        self.state = WtSessionState::Closed {
            error_code,
            reason: capsule.reason,
        };
        Ok(wire)
    }

    /// Processes a received RFC 9297 capsule on the CONNECT stream, updating session state.
    pub fn recv_capsule(&mut self, wire: &[u8]) -> Result<(WtCapsule, usize), WtError> {
        let (capsule, consumed) = WtCapsule::decode(wire)?;
        match &capsule {
            WtCapsule::CloseSession(c) => {
                self.state = WtSessionState::Closed {
                    error_code: c.error_code,
                    reason: c.reason.clone(),
                };
            }
            WtCapsule::DrainSession => {
                if self.state == WtSessionState::Open {
                    self.state = WtSessionState::Draining;
                }
            }
            WtCapsule::Unknown { .. } => {}
        }
        Ok((capsule, consumed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    // ------------------------------------------------------------------------
    // SSE Parser Tests
    // ------------------------------------------------------------------------

    #[test]
    fn sse_strips_single_leading_bom_even_when_split_across_chunks() {
        let mut parser = SseParser::new();
        // Split the 3-byte UTF-8 BOM across two chunks, followed by an event.
        assert!(parser.feed(&[0xEF, 0xBB]).is_empty());
        let events = parser.feed(b"\xBFdata: hello\n\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "message");
        assert_eq!(events[0].data, "hello");

        // A second BOM later in the stream is NOT stripped (becomes part of the field name).
        let mut p2 = SseParser::new();
        let evs = p2.feed(b"\xEF\xBB\xBF\xEF\xBB\xBFdata: nope\ndata: ok\n\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].data, "ok");
    }

    #[test]
    fn sse_multiline_data_custom_event_comments_and_line_endings() {
        let mut parser = SseParser::new();
        // Mix \r\n, \r, and \n line endings, comments, and multi-line data.
        let stream = concat!(
            ": keep-alive comment\r\n",
            "event: stock-tick\r",
            "id: evt-42\n",
            "retry: 2500\r\n",
            "data: line 1\r\n",
            "data:  leading-space-preserved\r",
            "data:line 3 no space\n",
            "unknown: ignored\n",
            "\r\n"
        );
        let events = parser.feed_str(stream);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, "stock-tick");
        assert_eq!(
            events[0].data,
            "line 1\n leading-space-preserved\nline 3 no space"
        );
        assert_eq!(events[0].id, "evt-42");
        assert_eq!(events[0].retry, Some(2500));
        assert_eq!(parser.retry_ms(), Some(2500));
        assert_eq!(parser.last_event_id(), "evt-42");
        assert_eq!(parser.comments_ignored(), 1);
    }

    #[test]
    fn sse_chunked_byte_by_byte_with_split_crlf_and_multibyte_utf8() {
        let raw = "event: chat\r\nid: 7\r\ndata: café 🚀\r\ndata: 日本語\r\n\r\n";
        let mut parser = SseParser::new();
        let mut collected = Vec::new();
        for b in raw.as_bytes() {
            collected.extend(parser.feed(core::slice::from_ref(b)));
        }
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0].event, "chat");
        assert_eq!(collected[0].id, "7");
        assert_eq!(collected[0].data, "café 🚀\n日本語");
    }

    #[test]
    fn sse_last_event_id_persists_and_rejects_null_byte_and_invalid_retry() {
        let mut parser = SseParser::new();
        let e1 = parser.feed_str("id: 100\ndata: first\n\n");
        assert_eq!(e1.len(), 1);
        assert_eq!(e1[0].id, "100");

        // Second event omits `id:` -> retains `100`. Invalid `retry: abc` is ignored.
        let e2 = parser.feed_str("retry: abc\nretry: -5\ndata: second\n\n");
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].id, "100");
        assert_eq!(e2[0].retry, None);
        assert_eq!(parser.retry_ms(), None);

        // `id:` containing NUL (`\0`) MUST be ignored per W3C spec.
        let e3 = parser.feed_str("id: bad\0id\ndata: third\n\n");
        assert_eq!(e3.len(), 1);
        assert_eq!(e3[0].id, "100");

        // Empty `id:` (or bare `id`) resets Last-Event-ID to empty string.
        let e4 = parser.feed_str("id\ndata: fourth\n\n");
        assert_eq!(e4.len(), 1);
        assert_eq!(e4[0].id, "");
        assert_eq!(parser.last_event_id(), "");
    }

    #[test]
    fn sse_empty_data_field_dispatches_empty_string_while_data_only_comment_does_not() {
        let mut parser = SseParser::new();
        // Comment + blank line does not dispatch.
        assert!(parser.feed_str(": ping\n\n").is_empty());
        // Event type without any `data:` does not dispatch and resets event_type.
        assert!(parser.feed_str("event: ghost\n\n").is_empty());
        // Bare `data` line (no colon) dispatches with empty data and default `"message"` type.
        let evs = parser.feed_str("data\n\n");
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].event, "message");
        assert_eq!(evs[0].data, "");

        // Unterminated event at EOF is discarded on finish().
        assert!(parser.feed_str("data: trailing-no-blank-line\n").is_empty());
        assert!(parser.finish().is_empty());
    }

    // ------------------------------------------------------------------------
    // WebTransport Framing & Session Tests
    // ------------------------------------------------------------------------

    #[test]
    fn webtransport_datagram_quarter_stream_id_roundtrip() {
        let mut client = WebTransportSession::new_client(12).unwrap();
        let server = WebTransportSession::new_server(12).unwrap();
        assert_eq!(client.quarter_stream_id(), 3);

        let wire = client.send_datagram(b"hello-wt-dgram").unwrap();
        // Quarter-stream-ID = 12 / 4 = 3 -> single-byte varint 0x03.
        assert_eq!(wire[0], 3);
        assert_eq!(&wire[1..], b"hello-wt-dgram");

        let decoded = server.recv_datagram(&wire).unwrap();
        assert_eq!(decoded.session_id, 12);
        assert_eq!(decoded.quarter_stream_id(), 3);
        assert_eq!(decoded.payload, b"hello-wt-dgram");

        // Session mismatch is rejected.
        let other = WebTransportSession::new_server(16).unwrap();
        assert_eq!(
            other.recv_datagram(&wire),
            Err(WtError::SessionMismatch {
                expected: 16,
                got: 12
            })
        );

        // Oversized datagram is rejected.
        client.configure_limits(4, 4, 1024, 1024, 1024, 8);
        assert_eq!(
            client.send_datagram(b"0123456789"),
            Err(WtError::DatagramTooLarge { len: 10, max: 8 })
        );

        // Invalid session ID (not a multiple of 4) is rejected.
        assert_eq!(
            WebTransportSession::new_client(5).unwrap_err(),
            WtError::InvalidSessionId(5)
        );
    }

    #[test]
    fn webtransport_bi_and_uni_streams_and_flow_control_credits() {
        let mut client = WebTransportSession::new_client(4).unwrap();
        let mut server = WebTransportSession::new_server(4).unwrap();

        // Restrict limits to verify concurrency & flow-control credit enforcement.
        client.configure_limits(1, 1, 10, 6, 6, 1200);

        // Open 1 bidirectional stream (header = 0x41 + varint(4)).
        let (bi_id, bi_hdr) = client.open_bi_stream().unwrap();
        assert_eq!(bi_id, 8);
        assert_eq!(bi_hdr, vec![0x40, 0x41, 0x04]);

        // Second bidi stream hits concurrency limit until credit is granted.
        assert_eq!(client.open_bi_stream(), Err(WtError::StreamLimitReached));
        client.grant_bi_stream_credit(1);

        // Server accepts the bidirectional stream header.
        let consumed = server.accept_bi_stream(bi_id, &bi_hdr).unwrap();
        assert_eq!(consumed, bi_hdr.len());

        // Write 10 bytes on a stream with 6-byte stream credit -> partial write of 6 bytes.
        let n1 = client.write_bi(bi_id, b"abcdefghij").unwrap();
        assert_eq!(n1, 6);
        assert_eq!(client.session_send_credit(), 4);
        assert_eq!(
            client.write_bi(bi_id, b"ghij"),
            Err(WtError::FlowControlBlocked)
        );

        // Grant stream credit -> limited by remaining 4-byte session credit.
        client.bi_stream_mut(bi_id).unwrap().grant_send_credit(10);
        let n2 = client.write_bi(bi_id, b"ghijkl").unwrap();
        assert_eq!(n2, 4);
        assert_eq!(client.session_send_credit(), 0);
        assert_eq!(
            client.write_bi(bi_id, b"kl"),
            Err(WtError::FlowControlBlocked)
        );

        // Deliver outbound bytes to server and verify receive flow control.
        let tx = client.bi_stream_mut(bi_id).unwrap().take_outbound();
        assert_eq!(tx, b"abcdefghij");
        server.bi_stream_mut(bi_id).unwrap().on_recv(&tx, true).unwrap();
        let rx = server.bi_stream_mut(bi_id).unwrap().take_inbound();
        assert_eq!(rx, b"abcdefghij");
        assert!(server.bi_stream(bi_id).unwrap().recv_fin);

        // Open unidirectional stream (header = 0x54 + varint(4)).
        client.grant_session_send_credit(16);
        let (uni_id, uni_hdr) = client.open_uni_stream().unwrap();
        assert_eq!(uni_id, 2);
        assert_eq!(uni_hdr, vec![0x40, 0x54, 0x04]);
        let uni_consumed = server.accept_uni_stream(uni_id, &uni_hdr).unwrap();
        assert_eq!(uni_consumed, uni_hdr.len());

        let u_written = client.write_uni(uni_id, b"uni-msg").unwrap();
        assert_eq!(u_written, 6); // capped by initial_stream_send_credit = 6
        let u_tx = client.uni_stream_mut(uni_id).unwrap().take_bytes();
        server.uni_stream_mut(uni_id).unwrap().on_recv(&u_tx, true).unwrap();
        assert_eq!(server.uni_stream_mut(uni_id).unwrap().take_bytes(), b"uni-ms");
    }

    #[test]
    fn webtransport_close_and_drain_capsules_transition_session_state() {
        let mut client = WebTransportSession::new_client(0).unwrap();
        let mut server = WebTransportSession::new_server(0).unwrap();

        // Server initiates graceful drain.
        let drain_wire = server.drain().unwrap();
        assert_eq!(*server.state(), WtSessionState::Draining);
        assert_eq!(server.open_bi_stream(), Err(WtError::SessionClosed));

        let (cap, consumed) = client.recv_capsule(&drain_wire).unwrap();
        assert_eq!(cap, WtCapsule::DrainSession);
        assert_eq!(consumed, drain_wire.len());
        assert_eq!(*client.state(), WtSessionState::Draining);

        // Unknown capsule is decoded and ignored cleanly per RFC 9297 §3.2.
        let mut unknown_wire = Vec::new();
        varint::encode(0x9999, &mut unknown_wire).unwrap();
        varint::encode(3, &mut unknown_wire).unwrap();
        unknown_wire.extend_from_slice(&[1, 2, 3]);
        let (unk, unk_len) = client.recv_capsule(&unknown_wire).unwrap();
        assert_eq!(
            unk,
            WtCapsule::Unknown {
                capsule_type: 0x9999,
                payload: vec![1, 2, 3]
            }
        );
        assert_eq!(unk_len, unknown_wire.len());
        assert_eq!(*client.state(), WtSessionState::Draining);

        // Client sends CLOSE_WEBTRANSPORT_SESSION capsule (0x2843).
        let close_wire = client.close(0x0000_002A, "normal shutdown").unwrap();
        assert_eq!(
            *client.state(),
            WtSessionState::Closed {
                error_code: 42,
                reason: String::from("normal shutdown")
            }
        );
        assert_eq!(client.send_datagram(b"late"), Err(WtError::SessionClosed));

        let (decoded_close, close_len) = server.recv_capsule(&close_wire).unwrap();
        assert_eq!(close_len, close_wire.len());
        assert_eq!(
            decoded_close,
            WtCapsule::CloseSession(WtCloseCapsule {
                error_code: 42,
                reason: String::from("normal shutdown"),
            })
        );
        assert_eq!(
            *server.state(),
            WtSessionState::Closed {
                error_code: 42,
                reason: String::from("normal shutdown"),
            }
        );
    }
}
