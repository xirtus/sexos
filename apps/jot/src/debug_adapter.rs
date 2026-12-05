// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` Debug Adapter Protocol (DAP) JSON-RPC client for Jot (`apps/jot`).
//!
//! Provides:
//! - Pure-Rust `Content-Length` framing encoder/decoder ([`DapFramer`]) supporting
//!   incremental partial reads and pipelined frames.
//! - Lightweight `#![no_std]` JSON value parser and string escaper.
//! - [`DapSession`] managing monotonic sequence numbers, pending request correlation,
//!   [`DapRunState`] transitions (`Idle`, `Running`, `Stopped`, `Terminated`),
//!   conditional & hit-count [`DapBreakpoint`]s, [`DapStackFrame`] call stacks,
//!   [`DapVariable`] inspection, and watch expression evaluations.
//! - Request builders for `initialize`, `setBreakpoints`, `continue`, `next`,
//!   `stepIn`, `stepOut`, `stackTrace`, and `evaluate`.

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Maximum permitted DAP frame body size (16 MiB) to guard against malformed headers.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Content-Length Framing
// ---------------------------------------------------------------------------

/// Errors returned while decoding `Content-Length` framed DAP messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DapFrameError {
    /// Header block was not valid UTF-8 or malformed.
    InvalidHeader,
    /// Header block did not contain a valid `Content-Length` header.
    MissingContentLength,
    /// Declared `Content-Length` exceeded [`MAX_FRAME_BYTES`].
    FrameTooLarge(usize),
    /// Frame body was not valid UTF-8.
    InvalidUtf8,
}

/// Encode a UTF-8 DAP JSON payload with a `Content-Length` header.
pub fn encode_frame(payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
    let mut out = Vec::with_capacity(header.len() + bytes.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(bytes);
    out
}

/// Incremental `Content-Length` DAP stream framer.
#[derive(Clone, Debug, Default)]
pub struct DapFramer {
    buf: Vec<u8>,
    expected_len: Option<usize>,
}

impl DapFramer {
    /// Create a new empty framer.
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            expected_len: None,
        }
    }

    /// Append incoming bytes from the debug adapter stream.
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

    /// Attempt to decode the next complete DAP JSON message payload.
    ///
    /// Returns `Ok(None)` when more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<String>, DapFrameError> {
        if self.expected_len.is_none() {
            let Some(header_end) = find_header_end(&self.buf) else {
                return Ok(None);
            };
            let header_bytes = &self.buf[..header_end];
            let header_str =
                core::str::from_utf8(header_bytes).map_err(|_| DapFrameError::InvalidHeader)?;
            let content_len = parse_content_length(header_str)?;
            if content_len > MAX_FRAME_BYTES {
                self.buf.drain(..header_end + 4);
                return Err(DapFrameError::FrameTooLarge(content_len));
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
            .map_err(|_| DapFrameError::InvalidUtf8)
    }

    /// Drain all currently complete frames from the buffer.
    pub fn drain_frames(&mut self) -> Result<Vec<String>, DapFrameError> {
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

fn parse_content_length(headers: &str) -> Result<usize, DapFrameError> {
    let mut found: Option<usize> = None;
    for raw_line in headers.split("\r\n") {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(DapFrameError::InvalidHeader);
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let len = value
                .trim()
                .parse::<usize>()
                .map_err(|_| DapFrameError::InvalidHeader)?;
            found = Some(len);
        }
    }
    found.ok_or(DapFrameError::MissingContentLength)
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

/// Lightweight JSON DOM value for DAP message decoding.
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
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Int(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Int(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        }
    }

    pub fn as_u32(&self) -> Option<u32> {
        self.as_u64().and_then(|v| u32::try_from(v).ok())
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(arr) => Some(arr.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => {
                entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

/// Error returned by [`parse_json`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: &'static str,
}

/// Parse a UTF-8 JSON document into a [`JsonValue`].
pub fn parse_json(input: &str) -> Result<JsonValue, JsonError> {
    let mut parser = JsonParser::new(input);
    let val = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(parser.err("trailing characters after JSON value"));
    }
    Ok(val)
}

const MAX_JSON_DEPTH: usize = 64;

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn err(&self, message: &'static str) -> JsonError {
        JsonError {
            offset: self.pos,
            message,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.err("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(self.err("unexpected end of JSON input"));
        };
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::Str),
            b't' => self.parse_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.parse_literal(b"false", JsonValue::Bool(false)),
            b'n' => self.parse_literal(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.err("unexpected token in JSON")),
        }
    }

    fn parse_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, JsonError> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(self.err("invalid JSON literal"))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected string key in object"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            self.pos += 1;
            let val = self.parse_value(depth)?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value(depth)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let Some(&esc) = self.bytes.get(self.pos) else {
                    return Err(self.err("unterminated escape sequence"));
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0C'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(self.err("missing low surrogate"));
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(self.err("invalid low surrogate"));
                            }
                            let combined = 0x10000
                                + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                            let ch = char::from_u32(combined)
                                .ok_or_else(|| self.err("invalid unicode scalar"))?;
                            out.push(ch);
                        } else {
                            let ch = char::from_u32(code as u32)
                                .ok_or_else(|| self.err("invalid unicode scalar"))?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(self.err("unknown escape sequence")),
                }
            } else if b < 0x20 {
                return Err(self.err("unescaped control character in string"));
            } else {
                let ch = self.src[self.pos..]
                    .chars()
                    .next()
                    .ok_or_else(|| self.err("invalid utf-8 in string"))?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        if self.pos + 4 > self.bytes.len() {
            return Err(self.err("truncated \\uXXXX escape"));
        }
        let hex_str = &self.src[self.pos..self.pos + 4];
        self.pos += 4;
        u16::from_str_radix(hex_str, 16).map_err(|_| self.err("invalid hex in \\uXXXX"))
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(self.err("expected digits in number"));
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            let frac_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err(self.err("expected digits after decimal point"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while let Some(b'0'..=b'9') = self.peek() {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err(self.err("expected digits in exponent"));
            }
        }
        let slice = &self.src[start..self.pos];
        if is_float {
            slice
                .parse::<f64>()
                .map(JsonValue::Float)
                .map_err(|_| self.err("invalid float literal"))
        } else {
            slice
                .parse::<i64>()
                .map(JsonValue::Int)
                .map_err(|_| self.err("invalid integer literal"))
        }
    }
}

// ---------------------------------------------------------------------------
// DAP Domain Types
// ---------------------------------------------------------------------------

/// High-level execution state of the debugged target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DapRunState {
    /// Session created / initialized, no target running yet.
    Idle,
    /// Target is actively executing.
    Running,
    /// Target is paused (breakpoint, step, exception, or pause).
    Stopped,
    /// Target or debug adapter has terminated.
    Terminated,
}

/// Source breakpoint specification and live adapter verification state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DapBreakpoint {
    /// Adapter-assigned breakpoint identifier once verified.
    pub id: Option<u64>,
    /// Source file path.
    pub source_path: String,
    /// 1-based line number in the source file.
    pub line: u32,
    /// Optional 1-based column number.
    pub column: Option<u32>,
    /// Optional conditional expression (e.g. `"i == 42"`).
    pub condition: Option<String>,
    /// Optional hit-count condition (e.g. `">= 5"` or `"3"`).
    pub hit_condition: Option<String>,
    /// Optional logpoint message (if set, logs instead of breaking).
    pub log_message: Option<String>,
    /// Whether the debug adapter confirmed the breakpoint could be bound.
    pub verified: bool,
    /// Optional diagnostic message from the adapter (e.g. why unverified).
    pub message: Option<String>,
}

impl DapBreakpoint {
    /// Create an unverified line breakpoint at `source_path:line` (1-based).
    pub fn new(source_path: impl Into<String>, line: u32) -> Self {
        Self {
            id: None,
            source_path: source_path.into(),
            line,
            column: None,
            condition: None,
            hit_condition: None,
            log_message: None,
            verified: false,
            message: None,
        }
    }

    /// Attach a conditional expression to this breakpoint.
    pub fn with_condition(mut self, expr: impl Into<String>) -> Self {
        self.condition = Some(expr.into());
        self
    }

    /// Attach a hit-count condition to this breakpoint.
    pub fn with_hit_condition(mut self, hit_cond: impl Into<String>) -> Self {
        self.hit_condition = Some(hit_cond.into());
        self
    }

    /// Attach a 1-based column offset to this breakpoint.
    pub fn with_column(mut self, column: u32) -> Self {
        self.column = Some(column);
        self
    }

    /// Attach a logpoint message to this breakpoint.
    pub fn with_log_message(mut self, msg: impl Into<String>) -> Self {
        self.log_message = Some(msg.into());
        self
    }
}

/// A single call-stack frame returned by `stackTrace`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DapStackFrame {
    /// Adapter-assigned frame ID used for `scopes` / `evaluate`.
    pub id: u64,
    /// Function or frame display name.
    pub name: String,
    /// Optional source file path.
    pub source_path: Option<String>,
    /// Optional short source display name.
    pub source_name: Option<String>,
    /// 1-based line number within the source file.
    pub line: u32,
    /// 1-based column number within the source file.
    pub column: u32,
}

/// A variable entry (local, argument, register, or expanded child).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DapVariable {
    pub name: String,
    pub value: String,
    pub var_type: Option<String>,
    /// Non-zero if this variable has expandable child fields.
    pub variables_reference: u64,
    pub evaluate_name: Option<String>,
}

/// Latest evaluation result for a watch expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEvaluation {
    pub expression: String,
    pub result: String,
    pub var_type: Option<String>,
    pub variables_reference: u64,
    pub frame_id: Option<u64>,
    pub error: Option<String>,
}

/// Details of the most recent `stopped` event from the debug adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoppedInfo {
    pub reason: String,
    pub thread_id: Option<u64>,
    pub description: Option<String>,
    pub text: Option<String>,
    pub all_threads_stopped: bool,
    pub hit_breakpoint_ids: Vec<u64>,
}

/// Pending outbound DAP request tracked by sequence number (`seq`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DapPendingCommand {
    Initialize,
    SetBreakpoints { source_path: String },
    Continue { thread_id: u64 },
    Next { thread_id: u64 },
    StepIn { thread_id: u64 },
    StepOut { thread_id: u64 },
    StackTrace { thread_id: u64 },
    Evaluate { expression: String, frame_id: Option<u64> },
}

/// High-level events produced when feeding adapter bytes into [`DapSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DapEvent {
    CapabilitiesReceived,
    Initialized,
    BreakpointsUpdated {
        source_path: String,
        count: usize,
    },
    Stopped {
        reason: String,
        thread_id: Option<u64>,
    },
    Continued {
        thread_id: u64,
        all_threads_continued: bool,
    },
    StackTraceUpdated {
        thread_id: u64,
        frame_count: usize,
    },
    EvaluateResult {
        expression: String,
        result: String,
        var_type: Option<String>,
    },
    Output {
        category: String,
        output: String,
    },
    Terminated,
    Exited {
        exit_code: i64,
    },
    ErrorResponse {
        request_seq: u64,
        command: String,
        message: String,
    },
}

/// Errors returned by [`DapSession::feed_bytes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DapError {
    Frame(DapFrameError),
    Json(JsonError),
    InvalidMessage(&'static str),
}

impl From<DapFrameError> for DapError {
    fn from(e: DapFrameError) -> Self {
        Self::Frame(e)
    }
}

impl From<JsonError> for DapError {
    fn from(e: JsonError) -> Self {
        Self::Json(e)
    }
}

// ---------------------------------------------------------------------------
// DAP Session State Machine
// ---------------------------------------------------------------------------

/// Stateful Debug Adapter Protocol client session for Jot.
#[derive(Clone, Debug)]
pub struct DapSession {
    next_seq: u64,
    framer: DapFramer,
    run_state: DapRunState,
    initialized: bool,
    pending: BTreeMap<u64, DapPendingCommand>,
    breakpoints: BTreeMap<String, Vec<DapBreakpoint>>,
    stopped_info: Option<StoppedInfo>,
    active_thread_id: Option<u64>,
    active_frame_id: Option<u64>,
    stack_frames: Vec<DapStackFrame>,
    variables: Vec<DapVariable>,
    watches: BTreeMap<String, WatchEvaluation>,
    exit_code: Option<i64>,
}

impl Default for DapSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DapSession {
    /// Create a fresh idle DAP session.
    pub fn new() -> Self {
        Self {
            next_seq: 1,
            framer: DapFramer::new(),
            run_state: DapRunState::Idle,
            initialized: false,
            pending: BTreeMap::new(),
            breakpoints: BTreeMap::new(),
            stopped_info: None,
            active_thread_id: None,
            active_frame_id: None,
            stack_frames: Vec::new(),
            variables: Vec::new(),
            watches: BTreeMap::new(),
            exit_code: None,
        }
    }

    /// Current execution state (`Idle`, `Running`, `Stopped`, or `Terminated`).
    pub fn run_state(&self) -> DapRunState {
        self.run_state
    }

    /// Whether the adapter has completed initialization.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Number of in-flight requests awaiting responses.
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Inspect a pending outbound request by sequence number.
    pub fn pending_command(&self, seq: u64) -> Option<&DapPendingCommand> {
        self.pending.get(&seq)
    }

    /// Currently stopped/active thread ID, if any.
    pub fn active_thread_id(&self) -> Option<u64> {
        self.active_thread_id
    }

    /// Currently selected stack frame ID, if any.
    pub fn active_frame_id(&self) -> Option<u64> {
        self.active_frame_id
    }

    /// Select a stack frame by ID from the current call stack.
    pub fn select_frame(&mut self, frame_id: u64) -> bool {
        if self.stack_frames.iter().any(|f| f.id == frame_id) {
            self.active_frame_id = Some(frame_id);
            true
        } else {
            false
        }
    }

    /// Details of the current stopped state, if stopped.
    pub fn stopped_info(&self) -> Option<&StoppedInfo> {
        self.stopped_info.as_ref()
    }

    /// Current call-stack frames for the stopped thread.
    pub fn stack_frames(&self) -> &[DapStackFrame] {
        &self.stack_frames
    }

    /// Current inspected variables for the active frame.
    pub fn variables(&self) -> &[DapVariable] {
        &self.variables
    }

    /// Replace the cached variable list for the active frame.
    pub fn set_variables(&mut self, vars: Vec<DapVariable>) {
        self.variables = vars;
    }

    /// Breakpoints currently registered for `source_path`.
    pub fn breakpoints_for(&self, source_path: &str) -> &[DapBreakpoint] {
        self.breakpoints
            .get(source_path)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Latest evaluation result for a watch expression.
    pub fn watch(&self, expression: &str) -> Option<&WatchEvaluation> {
        self.watches.get(expression)
    }

    /// All tracked watch expression evaluations.
    pub fn watches(&self) -> &BTreeMap<String, WatchEvaluation> {
        &self.watches
    }

    /// Remove a watch expression from the session.
    pub fn remove_watch(&mut self, expression: &str) -> bool {
        self.watches.remove(expression).is_some()
    }

    /// Exit code reported by the `exited` event, if any.
    pub fn exit_code(&self) -> Option<i64> {
        self.exit_code
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn build_request(&mut self, command: &str, arguments_json: &str, pending: DapPendingCommand) -> (u64, Vec<u8>) {
        let seq = self.alloc_seq();
        self.pending.insert(seq, pending);
        let payload = format!(
            "{{\"seq\":{},\"type\":\"request\",\"command\":{},\"arguments\":{}}}",
            seq,
            json_escape(command),
            arguments_json
        );
        (seq, encode_frame(&payload))
    }

    // -- Request Builders ----------------------------------------------------

    /// Build a DAP `initialize` request.
    pub fn initialize(&mut self, adapter_id: &str) -> (u64, Vec<u8>) {
        let args = format!(
            "{{\"clientID\":\"jot\",\"clientName\":\"Jot\",\"adapterID\":{},\"linesStartAt1\":true,\"columnsStartAt1\":true,\"pathFormat\":\"path\",\"supportsVariableType\":true}}",
            json_escape(adapter_id)
        );
        self.build_request("initialize", &args, DapPendingCommand::Initialize)
    }

    /// Build a DAP `setBreakpoints` request for `source_path` with conditional and
    /// hit-count breakpoints, updating the session's local breakpoint table.
    pub fn set_breakpoints(
        &mut self,
        source_path: &str,
        breakpoints: &[DapBreakpoint],
    ) -> (u64, Vec<u8>) {
        let normalized: Vec<DapBreakpoint> = breakpoints
            .iter()
            .cloned()
            .map(|mut bp| {
                bp.source_path = source_path.to_string();
                bp
            })
            .collect();
        self.breakpoints
            .insert(source_path.to_string(), normalized.clone());

        let mut bp_items = String::new();
        bp_items.push('[');
        for (idx, bp) in normalized.iter().enumerate() {
            if idx > 0 {
                bp_items.push(',');
            }
            bp_items.push_str(&format!("{{\"line\":{}", bp.line));
            if let Some(col) = bp.column {
                bp_items.push_str(&format!(",\"column\":{}", col));
            }
            if let Some(ref cond) = bp.condition {
                bp_items.push_str(&format!(",\"condition\":{}", json_escape(cond)));
            }
            if let Some(ref hit) = bp.hit_condition {
                bp_items.push_str(&format!(",\"hitCondition\":{}", json_escape(hit)));
            }
            if let Some(ref log) = bp.log_message {
                bp_items.push_str(&format!(",\"logMessage\":{}", json_escape(log)));
            }
            bp_items.push('}');
        }
        bp_items.push(']');

        let args = format!(
            "{{\"source\":{{\"path\":{}}},\"breakpoints\":{}}}",
            json_escape(source_path),
            bp_items
        );
        self.build_request(
            "setBreakpoints",
            &args,
            DapPendingCommand::SetBreakpoints {
                source_path: source_path.to_string(),
            },
        )
    }

    /// Build a DAP `continue` request for `thread_id`.
    pub fn continue_execution(&mut self, thread_id: u64) -> (u64, Vec<u8>) {
        let args = format!("{{\"threadId\":{}}}", thread_id);
        self.build_request(
            "continue",
            &args,
            DapPendingCommand::Continue { thread_id },
        )
    }

    /// Build a DAP `next` (step over) request for `thread_id`.
    pub fn next(&mut self, thread_id: u64) -> (u64, Vec<u8>) {
        let args = format!("{{\"threadId\":{}}}", thread_id);
        self.build_request("next", &args, DapPendingCommand::Next { thread_id })
    }

    /// Build a DAP `stepIn` request for `thread_id`.
    pub fn step_in(&mut self, thread_id: u64) -> (u64, Vec<u8>) {
        let args = format!("{{\"threadId\":{}}}", thread_id);
        self.build_request("stepIn", &args, DapPendingCommand::StepIn { thread_id })
    }

    /// Build a DAP `stepOut` request for `thread_id`.
    pub fn step_out(&mut self, thread_id: u64) -> (u64, Vec<u8>) {
        let args = format!("{{\"threadId\":{}}}", thread_id);
        self.build_request("stepOut", &args, DapPendingCommand::StepOut { thread_id })
    }

    /// Build a DAP `stackTrace` request for `thread_id`.
    pub fn stack_trace(
        &mut self,
        thread_id: u64,
        start_frame: Option<u32>,
        levels: Option<u32>,
    ) -> (u64, Vec<u8>) {
        let mut args = format!("{{\"threadId\":{}", thread_id);
        if let Some(start) = start_frame {
            args.push_str(&format!(",\"startFrame\":{}", start));
        }
        if let Some(lvl) = levels {
            args.push_str(&format!(",\"levels\":{}", lvl));
        }
        args.push('}');
        self.build_request(
            "stackTrace",
            &args,
            DapPendingCommand::StackTrace { thread_id },
        )
    }

    /// Build a DAP `evaluate` request (for watch expressions, hover, or REPL).
    ///
    /// If `context` is `None`, defaults to `"watch"`.
    pub fn evaluate(
        &mut self,
        expression: &str,
        frame_id: Option<u64>,
        context: Option<&str>,
    ) -> (u64, Vec<u8>) {
        let ctx = context.unwrap_or("watch");
        let mut args = format!(
            "{{\"expression\":{},\"context\":{}",
            json_escape(expression),
            json_escape(ctx)
        );
        if let Some(fid) = frame_id {
            args.push_str(&format!(",\"frameId\":{}", fid));
        }
        args.push('}');
        self.build_request(
            "evaluate",
            &args,
            DapPendingCommand::Evaluate {
                expression: expression.to_string(),
                frame_id,
            },
        )
    }

    // -- Inbound Message Processing ------------------------------------------

    /// Feed raw bytes received from the debug adapter and process all complete frames.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Result<Vec<DapEvent>, DapError> {
        self.framer.push(bytes);
        let frames = self.framer.drain_frames()?;
        let mut events = Vec::new();
        for frame in frames {
            if let Some(ev) = self.handle_message(&frame)? {
                events.push(ev);
            }
        }
        Ok(events)
    }

    fn handle_message(&mut self, payload: &str) -> Result<Option<DapEvent>, DapError> {
        let msg = parse_json(payload)?;
        let msg_type = msg
            .get("type")
            .and_then(JsonValue::as_str)
            .ok_or(DapError::InvalidMessage("missing DAP message 'type'"))?;

        match msg_type {
            "response" => self.handle_response(&msg),
            "event" => self.handle_event(&msg),
            _ => Ok(None),
        }
    }

    fn handle_response(&mut self, msg: &JsonValue) -> Result<Option<DapEvent>, DapError> {
        let request_seq = msg
            .get("request_seq")
            .and_then(JsonValue::as_u64)
            .ok_or(DapError::InvalidMessage("response missing 'request_seq'"))?;
        let command = msg
            .get("command")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let success = msg
            .get("success")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let pending = self.pending.remove(&request_seq);

        if !success {
            let err_msg = msg
                .get("message")
                .and_then(JsonValue::as_str)
                .unwrap_or("request failed")
                .to_string();
            if let Some(DapPendingCommand::Evaluate { expression, frame_id }) = pending {
                self.watches.insert(
                    expression.clone(),
                    WatchEvaluation {
                        expression,
                        result: String::new(),
                        var_type: None,
                        variables_reference: 0,
                        frame_id,
                        error: Some(err_msg.clone()),
                    },
                );
            }
            return Ok(Some(DapEvent::ErrorResponse {
                request_seq,
                command,
                message: err_msg,
            }));
        }

        let body = msg.get("body");
        match pending {
            Some(DapPendingCommand::Initialize) => {
                Ok(Some(DapEvent::CapabilitiesReceived))
            }
            Some(DapPendingCommand::SetBreakpoints { source_path }) => {
                let updated = self.apply_breakpoints_response(&source_path, body);
                Ok(Some(DapEvent::BreakpointsUpdated {
                    source_path,
                    count: updated,
                }))
            }
            Some(DapPendingCommand::Continue { thread_id }) => {
                let all_continued = body
                    .and_then(|b| b.get("allThreadsContinued"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                self.enter_running_state();
                Ok(Some(DapEvent::Continued {
                    thread_id,
                    all_threads_continued: all_continued,
                }))
            }
            Some(DapPendingCommand::Next { thread_id })
            | Some(DapPendingCommand::StepIn { thread_id })
            | Some(DapPendingCommand::StepOut { thread_id }) => {
                self.enter_running_state();
                Ok(Some(DapEvent::Continued {
                    thread_id,
                    all_threads_continued: false,
                }))
            }
            Some(DapPendingCommand::StackTrace { thread_id }) => {
                let frames = parse_stack_frames(body);
                let count = frames.len();
                self.active_thread_id = Some(thread_id);
                self.active_frame_id = frames.first().map(|f| f.id);
                self.stack_frames = frames;
                Ok(Some(DapEvent::StackTraceUpdated {
                    thread_id,
                    frame_count: count,
                }))
            }
            Some(DapPendingCommand::Evaluate { expression, frame_id }) => {
                let result = body
                    .and_then(|b| b.get("result"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string();
                let var_type = body
                    .and_then(|b| b.get("type"))
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let variables_reference = body
                    .and_then(|b| b.get("variablesReference"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);

                self.watches.insert(
                    expression.clone(),
                    WatchEvaluation {
                        expression: expression.clone(),
                        result: result.clone(),
                        var_type: var_type.clone(),
                        variables_reference,
                        frame_id,
                        error: None,
                    },
                );
                Ok(Some(DapEvent::EvaluateResult {
                    expression,
                    result,
                    var_type,
                }))
            }
            None => Ok(None),
        }
    }

    fn handle_event(&mut self, msg: &JsonValue) -> Result<Option<DapEvent>, DapError> {
        let event_name = msg
            .get("event")
            .and_then(JsonValue::as_str)
            .ok_or(DapError::InvalidMessage("event missing 'event' name"))?;
        let body = msg.get("body");

        match event_name {
            "initialized" => {
                self.initialized = true;
                Ok(Some(DapEvent::Initialized))
            }
            "stopped" => {
                let reason = body
                    .and_then(|b| b.get("reason"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let thread_id = body.and_then(|b| b.get("threadId")).and_then(JsonValue::as_u64);
                let description = body
                    .and_then(|b| b.get("description"))
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let text = body
                    .and_then(|b| b.get("text"))
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let all_threads_stopped = body
                    .and_then(|b| b.get("allThreadsStopped"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let hit_breakpoint_ids = body
                    .and_then(|b| b.get("hitBreakpointIds"))
                    .and_then(JsonValue::as_array)
                    .map(|arr| arr.iter().filter_map(JsonValue::as_u64).collect())
                    .unwrap_or_default();

                self.run_state = DapRunState::Stopped;
                self.active_thread_id = thread_id;
                self.stopped_info = Some(StoppedInfo {
                    reason: reason.clone(),
                    thread_id,
                    description,
                    text,
                    all_threads_stopped,
                    hit_breakpoint_ids,
                });

                Ok(Some(DapEvent::Stopped { reason, thread_id }))
            }
            "continued" => {
                let thread_id = body
                    .and_then(|b| b.get("threadId"))
                    .and_then(JsonValue::as_u64)
                    .unwrap_or(0);
                let all_threads_continued = body
                    .and_then(|b| b.get("allThreadsContinued"))
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(true);
                self.enter_running_state();
                Ok(Some(DapEvent::Continued {
                    thread_id,
                    all_threads_continued,
                }))
            }
            "output" => {
                let category = body
                    .and_then(|b| b.get("category"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("console")
                    .to_string();
                let output = body
                    .and_then(|b| b.get("output"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(Some(DapEvent::Output { category, output }))
            }
            "terminated" => {
                self.run_state = DapRunState::Terminated;
                self.stopped_info = None;
                self.active_thread_id = None;
                self.active_frame_id = None;
                self.stack_frames.clear();
                self.variables.clear();
                Ok(Some(DapEvent::Terminated))
            }
            "exited" => {
                let exit_code = body
                    .and_then(|b| b.get("exitCode"))
                    .and_then(JsonValue::as_i64)
                    .unwrap_or(0);
                self.exit_code = Some(exit_code);
                self.run_state = DapRunState::Terminated;
                Ok(Some(DapEvent::Exited { exit_code }))
            }
            _ => Ok(None),
        }
    }

    fn enter_running_state(&mut self) {
        self.run_state = DapRunState::Running;
        self.stopped_info = None;
        self.active_frame_id = None;
        self.stack_frames.clear();
        self.variables.clear();
    }

    fn apply_breakpoints_response(&mut self, source_path: &str, body: Option<&JsonValue>) -> usize {
        let Some(resp_bps) = body
            .and_then(|b| b.get("breakpoints"))
            .and_then(JsonValue::as_array)
        else {
            return self.breakpoints_for(source_path).len();
        };

        let existing = self.breakpoints.entry(source_path.to_string()).or_default();
        for (idx, val) in resp_bps.iter().enumerate() {
            let id = val.get("id").and_then(JsonValue::as_u64);
            let verified = val
                .get("verified")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let line = val.get("line").and_then(JsonValue::as_u32);
            let column = val.get("column").and_then(JsonValue::as_u32);
            let message = val
                .get("message")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);

            if let Some(bp) = existing.get_mut(idx) {
                bp.id = id;
                bp.verified = verified;
                if let Some(l) = line {
                    bp.line = l;
                }
                if column.is_some() {
                    bp.column = column;
                }
                bp.message = message;
            } else {
                let mut bp = DapBreakpoint::new(source_path, line.unwrap_or(0));
                bp.id = id;
                bp.verified = verified;
                bp.column = column;
                bp.message = message;
                existing.push(bp);
            }
        }
        existing.len()
    }
}

fn parse_stack_frames(body: Option<&JsonValue>) -> Vec<DapStackFrame> {
    let Some(arr) = body
        .and_then(|b| b.get("stackFrames"))
        .and_then(JsonValue::as_array)
    else {
        return Vec::new();
    };
    let mut frames = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(id) = item.get("id").and_then(JsonValue::as_u64) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(JsonValue::as_str)
            .unwrap_or("<unknown>")
            .to_string();
        let source = item.get("source");
        let source_path = source
            .and_then(|s| s.get("path"))
            .and_then(JsonValue::as_str)
            .map(ToString::to_string);
        let source_name = source
            .and_then(|s| s.get("name"))
            .and_then(JsonValue::as_str)
            .map(ToString::to_string);
        let line = item.get("line").and_then(JsonValue::as_u32).unwrap_or(0);
        let column = item.get("column").and_then(JsonValue::as_u32).unwrap_or(0);
        frames.push(DapStackFrame {
            id,
            name,
            source_path,
            source_name,
            line,
            column,
        });
    }
    frames
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framer_handles_partial_and_pipelined_frames() {
        let f1 = encode_frame(r#"{"seq":1,"type":"event","event":"initialized"}"#);
        let f2 = encode_frame(r#"{"seq":2,"type":"event","event":"terminated"}"#);
        let mut combined = Vec::new();
        combined.extend_from_slice(&f1);
        combined.extend_from_slice(&f2);

        let mut framer = DapFramer::new();
        // Feed 1 byte at a time to verify incremental reassembly.
        let mut decoded = Vec::new();
        for chunk in combined.chunks(3) {
            framer.push(chunk);
            decoded.extend(framer.drain_frames().unwrap());
        }
        assert_eq!(decoded.len(), 2);
        assert_eq!(framer.buffered_len(), 0);
        assert_eq!(
            parse_json(&decoded[0]).unwrap().get("event").and_then(JsonValue::as_str),
            Some("initialized")
        );
        assert_eq!(
            parse_json(&decoded[1]).unwrap().get("event").and_then(JsonValue::as_str),
            Some("terminated")
        );
    }

    #[test]
    fn framer_rejects_missing_or_oversized_content_length() {
        let mut framer = DapFramer::new();
        framer.push(b"Content-Type: application/json\r\n\r\n{}");
        assert_eq!(framer.next_frame(), Err(DapFrameError::MissingContentLength));

        framer.clear();
        let huge = format!("Content-Length: {}\r\n\r\n", MAX_FRAME_BYTES + 1);
        framer.push(huge.as_bytes());
        assert_eq!(
            framer.next_frame(),
            Err(DapFrameError::FrameTooLarge(MAX_FRAME_BYTES + 1))
        );
    }

    #[test]
    fn initialize_and_set_breakpoints_request_framing() {
        let mut session = DapSession::new();
        assert_eq!(session.run_state(), DapRunState::Idle);
        assert!(!session.is_initialized());

        let (init_seq, init_bytes) = session.initialize("lldb");
        assert_eq!(init_seq, 1);

        let bps = alloc::vec![
            DapBreakpoint::new("/src/main.rs", 42)
                .with_condition("x > 10")
                .with_hit_condition(">= 3"),
            DapBreakpoint::new("/src/main.rs", 88)
                .with_column(5)
                .with_log_message("hit {x}"),
        ];
        let (bp_seq, bp_bytes) = session.set_breakpoints("/src/main.rs", &bps);
        assert_eq!(bp_seq, 2);
        assert_eq!(session.pending_count(), 2);

        let mut framer = DapFramer::new();
        framer.push(&init_bytes);
        framer.push(&bp_bytes);
        let frames = framer.drain_frames().unwrap();
        assert_eq!(frames.len(), 2);

        let init_json = parse_json(&frames[0]).unwrap();
        assert_eq!(init_json.get("command").and_then(JsonValue::as_str), Some("initialize"));
        assert_eq!(
            init_json
                .get("arguments")
                .and_then(|a| a.get("adapterID"))
                .and_then(JsonValue::as_str),
            Some("lldb")
        );

        let bp_json = parse_json(&frames[1]).unwrap();
        assert_eq!(
            bp_json.get("command").and_then(JsonValue::as_str),
            Some("setBreakpoints")
        );
        let req_bps = bp_json
            .get("arguments")
            .and_then(|a| a.get("breakpoints"))
            .and_then(JsonValue::as_array)
            .unwrap();
        assert_eq!(req_bps.len(), 2);
        assert_eq!(req_bps[0].get("line").and_then(JsonValue::as_u32), Some(42));
        assert_eq!(
            req_bps[0].get("condition").and_then(JsonValue::as_str),
            Some("x > 10")
        );
        assert_eq!(
            req_bps[0].get("hitCondition").and_then(JsonValue::as_str),
            Some(">= 3")
        );
        assert_eq!(
            req_bps[1].get("logMessage").and_then(JsonValue::as_str),
            Some("hit {x}")
        );

        // Simulate adapter responses + initialized event.
        let init_resp = encode_frame(
            r#"{"seq":10,"type":"response","request_seq":1,"success":true,"command":"initialize","body":{"supportsConditionalBreakpoints":true}}"#,
        );
        let init_ev = encode_frame(r#"{"seq":11,"type":"event","event":"initialized"}"#);
        let bp_resp = encode_frame(
            r#"{"seq":12,"type":"response","request_seq":2,"success":true,"command":"setBreakpoints","body":{"breakpoints":[{"id":101,"verified":true,"line":42},{"id":102,"verified":false,"line":88,"message":"unresolved line"}]}}"#,
        );

        let mut inbound = Vec::new();
        inbound.extend_from_slice(&init_resp);
        inbound.extend_from_slice(&init_ev);
        inbound.extend_from_slice(&bp_resp);

        let events = session.feed_bytes(&inbound).unwrap();
        assert_eq!(
            events,
            alloc::vec![
                DapEvent::CapabilitiesReceived,
                DapEvent::Initialized,
                DapEvent::BreakpointsUpdated {
                    source_path: "/src/main.rs".to_string(),
                    count: 2
                }
            ]
        );
        assert!(session.is_initialized());
        assert_eq!(session.pending_count(), 0);

        let stored = session.breakpoints_for("/src/main.rs");
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].id, Some(101));
        assert!(stored[0].verified);
        assert_eq!(stored[0].condition.as_deref(), Some("x > 10"));
        assert_eq!(stored[0].hit_condition.as_deref(), Some(">= 3"));
        assert_eq!(stored[1].id, Some(102));
        assert!(!stored[1].verified);
        assert_eq!(stored[1].message.as_deref(), Some("unresolved line"));
    }

    #[test]
    fn stopped_stack_trace_watch_evaluate_and_stepping_lifecycle() {
        let mut session = DapSession::new();

        // Target hits breakpoint on thread 7.
        let stopped_ev = encode_frame(
            r#"{"seq":1,"type":"event","event":"stopped","body":{"reason":"breakpoint","threadId":7,"allThreadsStopped":true,"hitBreakpointIds":[101]}}"#,
        );
        let evs = session.feed_bytes(&stopped_ev).unwrap();
        assert_eq!(
            evs,
            alloc::vec![DapEvent::Stopped {
                reason: "breakpoint".to_string(),
                thread_id: Some(7)
            }]
        );
        assert_eq!(session.run_state(), DapRunState::Stopped);
        assert_eq!(session.active_thread_id(), Some(7));
        assert_eq!(
            session.stopped_info().unwrap().hit_breakpoint_ids,
            alloc::vec![101]
        );

        // Request stackTrace for thread 7.
        let (st_seq, st_frame) = session.stack_trace(7, Some(0), Some(20));
        let mut framer = DapFramer::new();
        framer.push(&st_frame);
        let st_req = parse_json(&framer.next_frame().unwrap().unwrap()).unwrap();
        assert_eq!(st_req.get("command").and_then(JsonValue::as_str), Some("stackTrace"));

        let st_resp = encode_frame(&format!(
            r#"{{"seq":2,"type":"response","request_seq":{},"success":true,"command":"stackTrace","body":{{"stackFrames":[{{"id":500,"name":"main","source":{{"name":"main.rs","path":"/src/main.rs"}},"line":42,"column":5}},{{"id":501,"name":"_start","line":1,"column":1}}]}}}}"#,
            st_seq
        ));
        let evs = session.feed_bytes(&st_resp).unwrap();
        assert_eq!(
            evs,
            alloc::vec![DapEvent::StackTraceUpdated {
                thread_id: 7,
                frame_count: 2
            }]
        );
        assert_eq!(session.active_frame_id(), Some(500));
        assert_eq!(session.stack_frames().len(), 2);
        assert_eq!(session.stack_frames()[0].name, "main");
        assert!(session.select_frame(501));
        assert_eq!(session.active_frame_id(), Some(501));
        assert!(!session.select_frame(999));

        // Evaluate a watch expression in frame 500.
        let (eval_seq, eval_frame) = session.evaluate("items.len()", Some(500), None);
        framer.push(&eval_frame);
        let eval_req = parse_json(&framer.next_frame().unwrap().unwrap()).unwrap();
        assert_eq!(eval_req.get("command").and_then(JsonValue::as_str), Some("evaluate"));
        assert_eq!(
            eval_req
                .get("arguments")
                .and_then(|a| a.get("context"))
                .and_then(JsonValue::as_str),
            Some("watch")
        );

        let eval_resp = encode_frame(&format!(
            r#"{{"seq":3,"type":"response","request_seq":{},"success":true,"command":"evaluate","body":{{"result":"12","type":"usize","variablesReference":0}}}}"#,
            eval_seq
        ));
        let evs = session.feed_bytes(&eval_resp).unwrap();
        assert_eq!(
            evs,
            alloc::vec![DapEvent::EvaluateResult {
                expression: "items.len()".to_string(),
                result: "12".to_string(),
                var_type: Some("usize".to_string()),
            }]
        );
        let watch = session.watch("items.len()").unwrap();
        assert_eq!(watch.result, "12");
        assert_eq!(watch.frame_id, Some(500));
        assert!(watch.error.is_none());

        // Step over (`next`), step in (`stepIn`), step out (`stepOut`), and `continue`.
        let (next_seq, next_frame) = session.next(7);
        let (in_seq, in_frame) = session.step_in(7);
        let (out_seq, out_frame) = session.step_out(7);
        let (cont_seq, cont_frame) = session.continue_execution(7);
        framer.push(&next_frame);
        framer.push(&in_frame);
        framer.push(&out_frame);
        framer.push(&cont_frame);
        let step_reqs = framer.drain_frames().unwrap();
        let cmds: Vec<String> = step_reqs
            .iter()
            .map(|s| {
                parse_json(s)
                    .unwrap()
                    .get("command")
                    .and_then(JsonValue::as_str)
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(cmds, alloc::vec!["next", "stepIn", "stepOut", "continue"]);

        // Acknowledge `next` -> transitions to Running and clears stale frames.
        let next_resp = encode_frame(&format!(
            r#"{{"seq":4,"type":"response","request_seq":{},"success":true,"command":"next"}}"#,
            next_seq
        ));
        session.feed_bytes(&next_resp).unwrap();
        assert_eq!(session.run_state(), DapRunState::Running);
        assert!(session.stack_frames().is_empty());
        assert!(session.active_frame_id().is_none());

        // Acknowledge remaining step/continue requests.
        let rest_resp = format!(
            "{}{}{}",
            String::from_utf8(encode_frame(&format!(
                r#"{{"seq":5,"type":"response","request_seq":{},"success":true,"command":"stepIn"}}"#,
                in_seq
            )))
            .unwrap(),
            String::from_utf8(encode_frame(&format!(
                r#"{{"seq":6,"type":"response","request_seq":{},"success":true,"command":"stepOut"}}"#,
                out_seq
            )))
            .unwrap(),
            String::from_utf8(encode_frame(&format!(
                r#"{{"seq":7,"type":"response","request_seq":{},"success":true,"command":"continue","body":{{"allThreadsContinued":true}}}}"#,
                cont_seq
            )))
            .unwrap(),
        );
        session.feed_bytes(rest_resp.as_bytes()).unwrap();
        assert_eq!(session.pending_count(), 0);
        assert_eq!(session.run_state(), DapRunState::Running);

        // Exited & Terminated events.
        let end = [
            encode_frame(r#"{"seq":8,"type":"event","event":"exited","body":{"exitCode":0}}"#),
            encode_frame(r#"{"seq":9,"type":"event","event":"terminated"}"#),
        ]
        .concat();
        let evs = session.feed_bytes(&end).unwrap();
        assert_eq!(
            evs,
            alloc::vec![DapEvent::Exited { exit_code: 0 }, DapEvent::Terminated]
        );
        assert_eq!(session.run_state(), DapRunState::Terminated);
        assert_eq!(session.exit_code(), Some(0));
    }

    #[test]
    fn failed_evaluate_records_watch_error() {
        let mut session = DapSession::new();
        let (seq, _) = session.evaluate("missing_var", Some(1), Some("watch"));
        let err_resp = encode_frame(&format!(
            r#"{{"seq":2,"type":"response","request_seq":{},"success":false,"command":"evaluate","message":"no symbol 'missing_var'"}}"#,
            seq
        ));
        let evs = session.feed_bytes(&err_resp).unwrap();
        assert_eq!(
            evs,
            alloc::vec![DapEvent::ErrorResponse {
                request_seq: seq,
                command: "evaluate".to_string(),
                message: "no symbol 'missing_var'".to_string(),
            }]
        );
        let w = session.watch("missing_var").unwrap();
        assert_eq!(w.error.as_deref(), Some("no symbol 'missing_var'"));
    }
}
