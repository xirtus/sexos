// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` LSP-lite client bridge for Jot (`apps/jot`).
//!
//! Provides:
//! - Pure-Rust JSON-RPC 2.0 `Content-Length` framing encoder/decoder ([`LspFramer`])
//!   supporting incremental partial reads and batched/pipelined frames.
//! - Lightweight `#![no_std]` JSON value parser and string escaper.
//! - [`LspClientState`] generating `initialize`, `initialized`, `textDocument/didOpen`,
//!   `textDocument/didChange`, `textDocument/completion`, and `textDocument/hover`,
//!   tracking pending request IDs, and parsing `textDocument/publishDiagnostics`.
//! - Line-indexed [`DiagnosticStore`] (`Error`, `Warning`, `Info`, `Hint`) with
//!   UTF-16 LSP range and optional UTF-8 byte-span resolution.

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Maximum permitted JSON-RPC frame body size (16 MiB) to guard against malformed headers.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// JSON-RPC 2.0 Content-Length Framing
// ---------------------------------------------------------------------------

/// Errors returned while decoding `Content-Length` framed JSON-RPC messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// Header block was not valid UTF-8 or malformed.
    InvalidHeader,
    /// Header block did not contain a valid `Content-Length` header.
    MissingContentLength,
    /// Declared `Content-Length` exceeded [`MAX_FRAME_BYTES`].
    FrameTooLarge(usize),
    /// Frame body was not valid UTF-8.
    InvalidUtf8,
}

/// Encode a UTF-8 JSON-RPC payload with a `Content-Length` header.
pub fn encode_frame(payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
    let mut out = Vec::with_capacity(header.len() + bytes.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(bytes);
    out
}

/// Incremental `Content-Length` JSON-RPC 2.0 stream framer.
///
/// Feed arbitrary chunks via [`LspFramer::push`] and extract complete UTF-8 JSON
/// payloads via [`LspFramer::next_frame`] or [`LspFramer::drain_frames`].
#[derive(Clone, Debug, Default)]
pub struct LspFramer {
    buf: Vec<u8>,
    expected_len: Option<usize>,
}

impl LspFramer {
    /// Create a new empty framer.
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            expected_len: None,
        }
    }

    /// Append incoming bytes from the transport stream.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Number of buffered unconsumed bytes currently held.
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// Clear buffered bytes and parser state.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.expected_len = None;
    }

    /// Attempt to decode the next complete JSON-RPC message payload.
    ///
    /// Returns `Ok(None)` when more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<String>, FrameError> {
        if self.expected_len.is_none() {
            let Some(header_end) = find_header_end(&self.buf) else {
                return Ok(None);
            };
            let header_bytes = &self.buf[..header_end];
            let header_str =
                core::str::from_utf8(header_bytes).map_err(|_| FrameError::InvalidHeader)?;
            let content_len = parse_content_length(header_str)?;
            if content_len > MAX_FRAME_BYTES {
                // Drop corrupt header so caller can recover if desired.
                self.buf.drain(..header_end + 4);
                return Err(FrameError::FrameTooLarge(content_len));
            }
            self.buf.drain(..header_end + 4);
            self.expected_len = Some(content_len);
        }

        let need = self.expected_len.unwrap();
        if self.buf.len() < need {
            return Ok(None);
        }

        let body: Vec<u8> = self.buf.drain(..need).collect();
        self.expected_len = None;
        String::from_utf8(body)
            .map(Some)
            .map_err(|_| FrameError::InvalidUtf8)
    }

    /// Drain all currently complete frames from the buffer.
    pub fn drain_frames(&mut self) -> Result<Vec<String>, FrameError> {
        let mut frames = Vec::new();
        while let Some(frame) = self.next_frame()? {
            frames.push(frame);
        }
        Ok(frames)
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 {
        return None;
    }
    for i in 0..=buf.len() - 4 {
        if &buf[i..i + 4] == b"\r\n\r\n" {
            return Some(i);
        }
    }
    None
}

fn parse_content_length(headers: &str) -> Result<usize, FrameError> {
    let mut found: Option<usize> = None;
    for raw_line in headers.split("\r\n") {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(FrameError::InvalidHeader);
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let len = value
                .trim()
                .parse::<usize>()
                .map_err(|_| FrameError::InvalidHeader)?;
            found = Some(len);
        }
    }
    found.ok_or(FrameError::MissingContentLength)
}

// ---------------------------------------------------------------------------
// Minimal `#![no_std]` JSON Escaper & Recursive-Descent Parser
// ---------------------------------------------------------------------------

/// Escape a Rust string slice into a JSON string literal (including surrounding quotes).
pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Lightweight JSON DOM value for LSP message decoding.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            JsonValue::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Int(n) => Some(*n),
            JsonValue::Float(f) => Some(*f as i64),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        let v = self.as_i64()?;
        u32::try_from(v).ok()
    }

    pub fn as_u64(&self) -> Option<u64> {
        let v = self.as_i64()?;
        u64::try_from(v).ok()
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(items) => Some(items),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, LspError> {
        if depth > 64 {
            return Err(LspError::JsonParse("nesting depth exceeded"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'n') => self.parse_null(),
            Some(b't') | Some(b'f') => self.parse_bool(),
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b'[') => self.parse_array(depth + 1),
            Some(b'{') => self.parse_object(depth + 1),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(LspError::JsonParse("unexpected token")),
        }
    }

    fn parse_null(&mut self) -> Result<JsonValue, LspError> {
        if self.bytes[self.pos..].starts_with(b"null") {
            self.pos += 4;
            Ok(JsonValue::Null)
        } else {
            Err(LspError::JsonParse("expected null"))
        }
    }

    fn parse_bool(&mut self) -> Result<JsonValue, LspError> {
        if self.bytes[self.pos..].starts_with(b"true") {
            self.pos += 4;
            Ok(JsonValue::Bool(true))
        } else if self.bytes[self.pos..].starts_with(b"false") {
            self.pos += 5;
            Ok(JsonValue::Bool(false))
        } else {
            Err(LspError::JsonParse("expected boolean"))
        }
    }

    fn parse_string(&mut self) -> Result<String, LspError> {
        if self.peek() != Some(b'"') {
            return Err(LspError::JsonParse("expected '\"'"));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return Err(LspError::JsonParse("unterminated escape"));
                }
                match self.bytes[self.pos] {
                    b'"' => {
                        out.push('"');
                        self.pos += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        self.pos += 1;
                    }
                    b'/' => {
                        out.push('/');
                        self.pos += 1;
                    }
                    b'b' => {
                        out.push('\x08');
                        self.pos += 1;
                    }
                    b'f' => {
                        out.push('\x0C');
                        self.pos += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        self.pos += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        self.pos += 1;
                    }
                    b't' => {
                        out.push('\t');
                        self.pos += 1;
                    }
                    b'u' => {
                        self.pos += 1;
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // UTF-16 surrogate pair
                            if self.bytes[self.pos..].starts_with(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    if let Some(ch) = char::from_u32(combined) {
                                        out.push(ch);
                                    }
                                }
                            }
                        } else if let Some(ch) = char::from_u32(code as u32) {
                            out.push(ch);
                        }
                    }
                    _ => return Err(LspError::JsonParse("invalid escape sequence")),
                }
            } else {
                // Advance one UTF-8 character safely.
                let rest = core::str::from_utf8(&self.bytes[self.pos..])
                    .map_err(|_| LspError::JsonParse("invalid utf-8 in string"))?;
                let ch = rest.chars().next().unwrap();
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(LspError::JsonParse("unterminated string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, LspError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(LspError::JsonParse("short \\u escape"));
        }
        let hex = core::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
            .map_err(|_| LspError::JsonParse("invalid \\u escape"))?;
        let val = u16::from_str_radix(hex, 16)
            .map_err(|_| LspError::JsonParse("invalid hex in \\u escape"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, LspError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        let digits_start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(LspError::JsonParse("expected digit"));
        }
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = core::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| LspError::JsonParse("invalid number utf-8"))?;
        if is_float {
            let f = slice
                .parse::<f64>()
                .map_err(|_| LspError::JsonParse("invalid float"))?;
            Ok(JsonValue::Float(f))
        } else {
            let i = slice
                .parse::<i64>()
                .map_err(|_| LspError::JsonParse("invalid int"))?;
            Ok(JsonValue::Int(i))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, LspError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(LspError::JsonParse("expected ',' or ']'")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, LspError> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(LspError::JsonParse("expected ':'"));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(LspError::JsonParse("expected ',' or '}'")),
            }
        }
    }
}

/// Parse a JSON document into a [`JsonValue`].
pub fn parse_json(input: &str) -> Result<JsonValue, LspError> {
    let mut parser = JsonParser::new(input);
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(LspError::JsonParse("trailing characters"));
    }
    Ok(val)
}

// ---------------------------------------------------------------------------
// Diagnostics & UTF-16 / UTF-8 Span Resolution
// ---------------------------------------------------------------------------

/// LSP `DiagnosticSeverity` (1 = Error, 2 = Warning, 3 = Information, 4 = Hint).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error = 1,
    Warning = 2,
    Info = 3,
    Hint = 4,
}

impl DiagnosticSeverity {
    pub fn from_lsp(code: u32) -> Self {
        match code {
            1 => Self::Error,
            2 => Self::Warning,
            3 => Self::Info,
            4 => Self::Hint,
            _ => Self::Info,
        }
    }
}

/// 0-based line and UTF-16 code unit column per the LSP specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LspPosition {
    pub line: u32,
    pub character: u32,
}

/// LSP start/end position range (UTF-16 code units).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LspRange {
    pub start: LspPosition,
    pub end: LspPosition,
}

/// A parsed diagnostic from `textDocument/publishDiagnostics`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub range: LspRange,
    /// Optional resolved UTF-8 byte range `[start_byte, end_byte)` in the document.
    pub byte_span: Option<(usize, usize)>,
    pub severity: DiagnosticSeverity,
    pub code: Option<String>,
    pub source: Option<String>,
    pub message: String,
}

/// Summary counts of diagnostics by severity for a document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiagnosticCounts {
    pub errors: usize,
    pub warnings: usize,
    pub info: usize,
    pub hints: usize,
}

impl DiagnosticCounts {
    pub fn total(&self) -> usize {
        self.errors + self.warnings + self.info + self.hints
    }
}

/// Convert a 0-based LSP `(line, utf16_col)` position to a UTF-8 byte offset in `src`.
///
/// Clamps to end-of-line or end-of-document when out of bounds.
pub fn utf16_pos_to_byte_offset(src: &str, line: u32, utf16_col: u32) -> usize {
    let mut cur_line = 0u32;
    let mut line_start = 0usize;

    if line > 0 {
        let mut found = false;
        for (idx, b) in src.bytes().enumerate() {
            if b == b'\n' {
                cur_line += 1;
                if cur_line == line {
                    line_start = idx + 1;
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return src.len();
        }
    }

    let rest = &src[line_start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let line_str = rest[..line_end].strip_suffix('\r').unwrap_or(&rest[..line_end]);

    let mut utf16_seen = 0u32;
    for (byte_idx, ch) in line_str.char_indices() {
        if utf16_seen >= utf16_col {
            return line_start + byte_idx;
        }
        utf16_seen += ch.len_utf16() as u32;
    }
    line_start + line_str.len()
}

/// Convert an [`LspRange`] to a UTF-8 `(start_byte, end_byte)` tuple in `src`.
pub fn lsp_range_to_byte_span(src: &str, range: LspRange) -> (usize, usize) {
    let start = utf16_pos_to_byte_offset(src, range.start.line, range.start.character);
    let end = utf16_pos_to_byte_offset(src, range.end.line, range.end.character);
    if end < start {
        (start, start)
    } else {
        (start, end)
    }
}

#[derive(Clone, Debug, Default)]
struct DocDiagnostics {
    all: Vec<Diagnostic>,
    /// Map from 0-based line number to indices into `all`.
    by_line: BTreeMap<u32, Vec<usize>>,
}

impl DocDiagnostics {
    fn from_vec(diags: Vec<Diagnostic>) -> Self {
        let mut by_line: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (idx, d) in diags.iter().enumerate() {
            let start_line = d.range.start.line;
            let end_line = d.range.end.line.max(start_line);
            for line in start_line..=end_line {
                by_line.entry(line).or_default().push(idx);
            }
        }
        Self { all: diags, by_line }
    }
}

/// Line-indexed diagnostic store keyed by document URI.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticStore {
    docs: BTreeMap<String, DocDiagnostics>,
}

impl DiagnosticStore {
    pub fn new() -> Self {
        Self {
            docs: BTreeMap::new(),
        }
    }

    /// Replace all diagnostics for `uri` (per LSP `publishDiagnostics` semantics).
    pub fn set(&mut self, uri: impl Into<String>, diagnostics: Vec<Diagnostic>) {
        let uri = uri.into();
        if diagnostics.is_empty() {
            self.docs.remove(&uri);
        } else {
            self.docs.insert(uri, DocDiagnostics::from_vec(diagnostics));
        }
    }

    /// Remove all diagnostics for `uri`.
    pub fn clear(&mut self, uri: &str) {
        self.docs.remove(uri);
    }

    /// Return all diagnostics for `uri`.
    pub fn for_uri(&self, uri: &str) -> &[Diagnostic] {
        self.docs.get(uri).map(|d| d.all.as_slice()).unwrap_or(&[])
    }

    /// Return all diagnostics intersecting 0-based `line` in `uri`.
    pub fn for_line(&self, uri: &str, line: u32) -> Vec<&Diagnostic> {
        let Some(doc) = self.docs.get(uri) else {
            return Vec::new();
        };
        let Some(indices) = doc.by_line.get(&line) else {
            return Vec::new();
        };
        indices.iter().filter_map(|&i| doc.all.get(i)).collect()
    }

    /// Return the highest (most severe) [`DiagnosticSeverity`] on `line`, if any.
    pub fn worst_severity_on_line(&self, uri: &str, line: u32) -> Option<DiagnosticSeverity> {
        self.for_line(uri, line)
            .into_iter()
            .map(|d| d.severity)
            .min()
    }

    /// Count diagnostics by severity for `uri`.
    pub fn counts(&self, uri: &str) -> DiagnosticCounts {
        let mut c = DiagnosticCounts::default();
        for d in self.for_uri(uri) {
            match d.severity {
                DiagnosticSeverity::Error => c.errors += 1,
                DiagnosticSeverity::Warning => c.warnings += 1,
                DiagnosticSeverity::Info => c.info += 1,
                DiagnosticSeverity::Hint => c.hints += 1,
            }
        }
        c
    }

    /// Populate `byte_span` on every stored diagnostic for `uri` using the live document text.
    pub fn resolve_byte_spans(&mut self, uri: &str, src: &str) {
        if let Some(doc) = self.docs.get_mut(uri) {
            for d in &mut doc.all {
                d.byte_span = Some(lsp_range_to_byte_span(src, d.range));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// LSP-Lite Client State
// ---------------------------------------------------------------------------

/// Errors produced by [`LspClientState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspError {
    Frame(FrameError),
    JsonParse(&'static str),
    InvalidMessage(&'static str),
}

impl From<FrameError> for LspError {
    fn from(e: FrameError) -> Self {
        Self::Frame(e)
    }
}

/// Metadata tracked for an in-flight JSON-RPC request awaiting a server response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingRequest {
    Initialize,
    Completion {
        uri: String,
        position: LspPosition,
    },
    Hover {
        uri: String,
        position: LspPosition,
    },
}

/// High-level event decoded from an incoming server JSON-RPC message.
#[derive(Clone, Debug, PartialEq)]
pub enum LspEvent {
    /// Server responded to a tracked (or untracked) request ID.
    Response {
        id: u64,
        request: Option<PendingRequest>,
        result: Option<JsonValue>,
        error: Option<JsonValue>,
    },
    /// Server published diagnostics for a document URI (already stored in [`DiagnosticStore`]).
    Diagnostics {
        uri: String,
        count: usize,
    },
    /// Any other notification from the server.
    Notification {
        method: String,
        params: Option<JsonValue>,
    },
}

/// Pure-Rust LSP-lite client state machine.
#[derive(Clone, Debug)]
pub struct LspClientState {
    next_id: u64,
    initialized: bool,
    framer: LspFramer,
    pending: BTreeMap<u64, PendingRequest>,
    diagnostics: DiagnosticStore,
}

impl Default for LspClientState {
    fn default() -> Self {
        Self::new()
    }
}

impl LspClientState {
    /// Create a fresh LSP-lite client state starting request IDs at 1.
    pub fn new() -> Self {
        Self {
            next_id: 1,
            initialized: false,
            framer: LspFramer::new(),
            pending: BTreeMap::new(),
            diagnostics: DiagnosticStore::new(),
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_request(&self, id: u64) -> Option<&PendingRequest> {
        self.pending.get(&id)
    }

    pub fn diagnostics(&self) -> &DiagnosticStore {
        &self.diagnostics
    }

    pub fn diagnostics_mut(&mut self) -> &mut DiagnosticStore {
        &mut self.diagnostics
    }

    fn alloc_id(&mut self, kind: PendingRequest) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        id
    }

    /// Build a framed `initialize` request and record its pending request ID.
    pub fn initialize(
        &mut self,
        root_uri: Option<&str>,
        client_name: &str,
        client_version: &str,
    ) -> (u64, Vec<u8>) {
        let id = self.alloc_id(PendingRequest::Initialize);
        let root_json = match root_uri {
            Some(uri) => json_escape(uri),
            None => String::from("null"),
        };
        let payload = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"initialize\",\"params\":{{",
                "\"processId\":null,",
                "\"clientInfo\":{{\"name\":{},\"version\":{}}},",
                "\"rootUri\":{},",
                "\"capabilities\":{{",
                "\"textDocument\":{{",
                "\"synchronization\":{{\"didSave\":true}},",
                "\"completion\":{{\"completionItem\":{{\"snippetSupport\":false}}}},",
                "\"hover\":{{\"contentFormat\":[\"plaintext\",\"markdown\"]}},",
                "\"publishDiagnostics\":{{\"relatedInformation\":false}}",
                "}}",
                "}}",
                "}}}}"
            ),
            id,
            json_escape(client_name),
            json_escape(client_version),
            root_json
        );
        (id, encode_frame(&payload))
    }

    /// Build a framed `initialized` notification (sent after `initialize` response).
    pub fn initialized_notification(&self) -> Vec<u8> {
        encode_frame("{\"jsonrpc\":\"2.0\",\"method\":\"initialized\",\"params\":{}}")
    }

    /// Build a framed `textDocument/didOpen` notification.
    pub fn did_open(&self, uri: &str, language_id: &str, version: i32, text: &str) -> Vec<u8> {
        let payload = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didOpen\",\"params\":{{",
                "\"textDocument\":{{",
                "\"uri\":{},\"languageId\":{},\"version\":{},\"text\":{}",
                "}}",
                "}}}}"
            ),
            json_escape(uri),
            json_escape(language_id),
            version,
            json_escape(text)
        );
        encode_frame(&payload)
    }

    /// Build a framed `textDocument/didChange` notification (full-document sync).
    pub fn did_change(&self, uri: &str, version: i32, text: &str) -> Vec<u8> {
        let payload = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/didChange\",\"params\":{{",
                "\"textDocument\":{{\"uri\":{},\"version\":{}}},",
                "\"contentChanges\":[{{\"text\":{}}}]",
                "}}}}"
            ),
            json_escape(uri),
            version,
            json_escape(text)
        );
        encode_frame(&payload)
    }

    /// Build a framed `textDocument/completion` request and track its pending ID.
    pub fn completion(&mut self, uri: &str, line: u32, character: u32) -> (u64, Vec<u8>) {
        let pos = LspPosition { line, character };
        let id = self.alloc_id(PendingRequest::Completion {
            uri: uri.to_string(),
            position: pos,
        });
        let payload = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"textDocument/completion\",\"params\":{{",
                "\"textDocument\":{{\"uri\":{}}},",
                "\"position\":{{\"line\":{},\"character\":{}}}",
                "}}}}"
            ),
            id,
            json_escape(uri),
            line,
            character
        );
        (id, encode_frame(&payload))
    }

    /// Build a framed `textDocument/hover` request and track its pending ID.
    pub fn hover(&mut self, uri: &str, line: u32, character: u32) -> (u64, Vec<u8>) {
        let pos = LspPosition { line, character };
        let id = self.alloc_id(PendingRequest::Hover {
            uri: uri.to_string(),
            position: pos,
        });
        let payload = format!(
            concat!(
                "{{\"jsonrpc\":\"2.0\",\"id\":{},\"method\":\"textDocument/hover\",\"params\":{{",
                "\"textDocument\":{{\"uri\":{}}},",
                "\"position\":{{\"line\":{},\"character\":{}}}",
                "}}}}"
            ),
            id,
            json_escape(uri),
            line,
            character
        );
        (id, encode_frame(&payload))
    }

    /// Feed raw framed bytes from the language server and process all complete messages.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Result<Vec<LspEvent>, LspError> {
        self.framer.push(bytes);
        let frames = self.framer.drain_frames()?;
        let mut events = Vec::with_capacity(frames.len());
        for frame in frames {
            events.push(self.handle_message(&frame)?);
        }
        Ok(events)
    }

    /// Process a single decoded JSON-RPC 2.0 message string.
    pub fn handle_message(&mut self, json_payload: &str) -> Result<LspEvent, LspError> {
        let root = parse_json(json_payload)?;
        if root.as_object().is_none() {
            return Err(LspError::InvalidMessage("root must be a JSON object"));
        }

        // Response if "id" is present and "method" is absent.
        if let Some(id_val) = root.get("id") {
            if root.get("method").is_none() {
                let id = id_val
                    .as_u64()
                    .ok_or(LspError::InvalidMessage("non-integer response id"))?;
                let request = self.pending.remove(&id);
                let result = root.get("result").cloned();
                let error = root.get("error").cloned();
                if matches!(request, Some(PendingRequest::Initialize)) && error.is_none() {
                    self.initialized = true;
                }
                return Ok(LspEvent::Response {
                    id,
                    request,
                    result,
                    error,
                });
            }
        }

        let method = root
            .get("method")
            .and_then(|v| v.as_str())
            .ok_or(LspError::InvalidMessage("missing method or response id"))?;

        if method == "textDocument/publishDiagnostics" {
            let params = root
                .get("params")
                .ok_or(LspError::InvalidMessage("publishDiagnostics missing params"))?;
            let (uri, diags) = parse_publish_diagnostics(params)?;
            let count = diags.len();
            self.diagnostics.set(uri.clone(), diags);
            return Ok(LspEvent::Diagnostics { uri, count });
        }

        Ok(LspEvent::Notification {
            method: method.to_string(),
            params: root.get("params").cloned(),
        })
    }
}

fn parse_publish_diagnostics(params: &JsonValue) -> Result<(String, Vec<Diagnostic>), LspError> {
    let uri = params
        .get("uri")
        .and_then(|v| v.as_str())
        .ok_or(LspError::InvalidMessage("publishDiagnostics missing uri"))?
        .to_string();
    let arr = params
        .get("diagnostics")
        .and_then(|v| v.as_array())
        .ok_or(LspError::InvalidMessage(
            "publishDiagnostics missing diagnostics array",
        ))?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let range_val = item
            .get("range")
            .ok_or(LspError::InvalidMessage("diagnostic missing range"))?;
        let start = parse_position(
            range_val
                .get("start")
                .ok_or(LspError::InvalidMessage("range missing start"))?,
        )?;
        let end = parse_position(
            range_val
                .get("end")
                .ok_or(LspError::InvalidMessage("range missing end"))?,
        )?;
        let severity = item
            .get("severity")
            .and_then(|v| v.as_u32())
            .map(DiagnosticSeverity::from_lsp)
            .unwrap_or(DiagnosticSeverity::Error);
        let code = item.get("code").and_then(|v| match v {
            JsonValue::Str(s) => Some(s.clone()),
            JsonValue::Int(n) => Some(format!("{}", n)),
            _ => None,
        });
        let source = item.get("source").and_then(|v| v.as_str()).map(String::from);
        let message = item
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        out.push(Diagnostic {
            range: LspRange { start, end },
            byte_span: None,
            severity,
            code,
            source,
            message,
        });
    }
    Ok((uri, out))
}

fn parse_position(val: &JsonValue) -> Result<LspPosition, LspError> {
    let line = val
        .get("line")
        .and_then(|v| v.as_u32())
        .ok_or(LspError::InvalidMessage("position missing line"))?;
    let character = val
        .get("character")
        .and_then(|v| v.as_u32())
        .ok_or(LspError::InvalidMessage("position missing character"))?;
    Ok(LspPosition { line, character })
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framer_decodes_partial_byte_by_byte_and_batched_frames() {
        let m1 = r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#;
        let m2 = r#"{"jsonrpc":"2.0","method":"window/logMessage","params":{"message":"ok"}}"#;
        let mut wire = encode_frame(m1);
        wire.extend_from_slice(&encode_frame(m2));

        // 1. Byte-by-byte partial feeding.
        let mut framer = LspFramer::new();
        let mut collected = Vec::new();
        for b in &wire {
            framer.push(&[*b]);
            if let Some(frame) = framer.next_frame().expect("valid frame") {
                collected.push(frame);
            }
        }
        assert_eq!(collected, alloc::vec![m1.to_string(), m2.to_string()]);
        assert_eq!(framer.buffered_len(), 0);

        // 2. Batched single push with extra Content-Type header and case-insensitive Content-Length.
        let mut batched = Vec::new();
        batched.extend_from_slice(
            format!(
                "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n{}",
                m1.len(),
                m1
            )
            .as_bytes(),
        );
        batched.extend_from_slice(&encode_frame(m2));

        framer.push(&batched);
        let drained = framer.drain_frames().expect("batched frames");
        assert_eq!(drained, alloc::vec![m1.to_string(), m2.to_string()]);
        assert_eq!(framer.buffered_len(), 0);
    }

    #[test]
    fn framer_rejects_missing_or_oversized_content_length() {
        let mut framer = LspFramer::new();
        framer.push(b"X-Custom: foo\r\n\r\n{}");
        assert_eq!(framer.next_frame(), Err(FrameError::MissingContentLength));

        let mut framer2 = LspFramer::new();
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_FRAME_BYTES + 1);
        framer2.push(huge.as_bytes());
        assert_eq!(
            framer2.next_frame(),
            Err(FrameError::FrameTooLarge(MAX_FRAME_BYTES + 1))
        );
    }

    #[test]
    fn client_generates_requests_and_tracks_pending_ids() {
        let mut client = LspClientState::new();
        assert!(!client.is_initialized());

        let (init_id, init_frame) = client.initialize(Some("file:///src"), "Jot", "0.1.0");
        assert_eq!(init_id, 1);
        assert_eq!(client.pending_count(), 1);
        assert_eq!(
            client.pending_request(init_id),
            Some(&PendingRequest::Initialize)
        );

        // Verify generated frame decodes as valid JSON-RPC.
        let mut f = LspFramer::new();
        f.push(&init_frame);
        let init_json = f.next_frame().unwrap().unwrap();
        let parsed = parse_json(&init_json).unwrap();
        assert_eq!(parsed.get("method").and_then(|v| v.as_str()), Some("initialize"));
        assert_eq!(parsed.get("id").and_then(|v| v.as_u64()), Some(1));

        // didOpen and didChange notifications with escaping.
        let open_frame = client.did_open("file:///src/main.rs", "rust", 1, "fn main() {\n\tprintln!(\"hi\");\n}");
        f.push(&open_frame);
        let open_val = parse_json(&f.next_frame().unwrap().unwrap()).unwrap();
        assert_eq!(
            open_val.get("method").and_then(|v| v.as_str()),
            Some("textDocument/didOpen")
        );
        assert_eq!(
            open_val
                .get("params")
                .and_then(|p| p.get("textDocument"))
                .and_then(|t| t.get("text"))
                .and_then(|s| s.as_str()),
            Some("fn main() {\n\tprintln!(\"hi\");\n}")
        );

        let change_frame = client.did_change("file:///src/main.rs", 2, "fn main() {}");
        f.push(&change_frame);
        let change_val = parse_json(&f.next_frame().unwrap().unwrap()).unwrap();
        assert_eq!(
            change_val.get("method").and_then(|v| v.as_str()),
            Some("textDocument/didChange")
        );

        // completion & hover requests allocate sequential IDs.
        let (comp_id, comp_frame) = client.completion("file:///src/main.rs", 3, 7);
        let (hover_id, hover_frame) = client.hover("file:///src/main.rs", 3, 7);
        assert_eq!(comp_id, 2);
        assert_eq!(hover_id, 3);
        assert_eq!(client.pending_count(), 3);

        f.push(&comp_frame);
        f.push(&hover_frame);
        let comp_val = parse_json(&f.next_frame().unwrap().unwrap()).unwrap();
        let hover_val = parse_json(&f.next_frame().unwrap().unwrap()).unwrap();
        assert_eq!(
            comp_val.get("method").and_then(|v| v.as_str()),
            Some("textDocument/completion")
        );
        assert_eq!(
            hover_val.get("method").and_then(|v| v.as_str()),
            Some("textDocument/hover")
        );

        // Resolve initialize response -> marks client initialized & removes pending ID.
        let resp = encode_frame(r#"{"jsonrpc":"2.0","id":1,"result":{"capabilities":{}}}"#);
        let events = client.feed_bytes(&resp).unwrap();
        assert_eq!(events.len(), 1);
        assert!(client.is_initialized());
        assert_eq!(client.pending_count(), 2);
        assert!(client.pending_request(1).is_none());
    }

    #[test]
    fn publish_diagnostics_parses_all_severities_and_resolves_utf16_byte_spans() {
        let mut client = LspClientState::new();
        let uri = "file:///src/lib.rs";
        // Line 0 has a 4-byte emoji (2 UTF-16 code units) before `foo`.
        let src = "let s = \"😀foo\";\nlet unused = 1;\n// hint\n";

        let notif = r#"{
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": "file:///src/lib.rs",
                "diagnostics": [
                    {
                        "range": { "start": { "line": 0, "character": 11 }, "end": { "line": 0, "character": 14 } },
                        "severity": 1,
                        "code": "E0425",
                        "source": "rustc",
                        "message": "cannot find value `foo`"
                    },
                    {
                        "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 10 } },
                        "severity": 2,
                        "source": "rustc",
                        "message": "unused variable"
                    },
                    {
                        "range": { "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 3 } },
                        "severity": 3,
                        "message": "info note"
                    },
                    {
                        "range": { "start": { "line": 2, "character": 0 }, "end": { "line": 2, "character": 7 } },
                        "severity": 4,
                        "message": "style hint"
                    }
                ]
            }
        }"#;

        let events = client.feed_bytes(&encode_frame(notif)).unwrap();
        assert_eq!(
            events,
            alloc::vec![LspEvent::Diagnostics {
                uri: uri.to_string(),
                count: 4
            }]
        );

        client.diagnostics_mut().resolve_byte_spans(uri, src);

        let counts = client.diagnostics().counts(uri);
        assert_eq!(
            counts,
            DiagnosticCounts {
                errors: 1,
                warnings: 1,
                info: 1,
                hints: 1
            }
        );

        // Line 0: `let s = "` (9 bytes/utf16) + `😀` (4 bytes, 2 utf16) = utf16 col 11 -> byte 13.
        let line0 = client.diagnostics().for_line(uri, 0);
        assert_eq!(line0.len(), 1);
        assert_eq!(line0[0].severity, DiagnosticSeverity::Error);
        assert_eq!(line0[0].code.as_deref(), Some("E0425"));
        let (b_start, b_end) = line0[0].byte_span.unwrap();
        assert_eq!(&src[b_start..b_end], "foo");

        // Line 1 has both Warning and Info; worst severity is Warning.
        let line1 = client.diagnostics().for_line(uri, 1);
        assert_eq!(line1.len(), 2);
        assert_eq!(
            client.diagnostics().worst_severity_on_line(uri, 1),
            Some(DiagnosticSeverity::Warning)
        );

        // Line 2 has Hint.
        let line2 = client.diagnostics().for_line(uri, 2);
        assert_eq!(line2.len(), 1);
        assert_eq!(line2[0].severity, DiagnosticSeverity::Hint);

        // Empty publishDiagnostics clears the URI.
        let clear = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///src/lib.rs","diagnostics":[]}}"#;
        client.feed_bytes(&encode_frame(clear)).unwrap();
        assert!(client.diagnostics().for_uri(uri).is_empty());
        assert!(client.diagnostics().for_line(uri, 0).is_empty());
    }
}
