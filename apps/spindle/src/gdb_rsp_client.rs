// SPDX-License-Identifier: GPL-3.0-only
//! GDB Remote Serial Protocol (RSP) client codec and interactive debugger
//! session state for Spindle.
//!
//! Designed for `#![no_std]` + `alloc` targets with pure integer arithmetic
//! (soft-float safe):
//! - `$payload#xx` packet framing, modulo-256 checksum verification, and RSP
//!   binary escaping (`0x7d` XOR `0x20` for `$`, `#`, `}`, `*`).
//! - Run-length encoding (`*`) response expansion with strict output bounds.
//! - Protocol encoders/decoders for `qSupported`, `g`/`G` register access,
//!   `m`/`M` memory read/write, `Z0..Z4`/`z0..z4` software/hardware breakpoints
//!   and watchpoints, `vCont;c`/`vCont;s` execution control, and `S`/`T`/`W`/`X`
//!   stop-reply parsing (including `T05thread:...;` and watchpoint stops).
//! - Stateful `GdbRspClient` managing packet streaming, negotiated stub
//!   capabilities, active breakpoint/watchpoint table, and latest stop state.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Default maximum RSP packet size before `qSupported` negotiation.
pub const DEFAULT_MAX_PACKET_SIZE: usize = 4096;

/// Hard upper bound on RLE-expanded response payload length to prevent
/// unbounded allocation on malformed or hostile stub output.
pub const MAX_RLE_OUTPUT_BYTES: usize = 1024 * 1024;

/// Maximum number of active breakpoints/watchpoints tracked by a session.
pub const MAX_BREAKPOINTS: usize = 256;

/// RSP wire framing constants.
pub const RSP_START: u8 = b'$';
pub const RSP_END: u8 = b'#';
pub const RSP_ESCAPE: u8 = 0x7d; // '}'
pub const RSP_ESCAPE_XOR: u8 = 0x20;
pub const RSP_RLE: u8 = b'*';
pub const RSP_ACK: u8 = b'+';
pub const RSP_NACK: u8 = b'-';
pub const RSP_INTERRUPT: u8 = 0x03;

/// Errors produced by RSP packet encoding, decoding, or session operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RspError {
    /// Input ended before a complete `$payload#xx` frame was available.
    TruncatedPacket,
    /// Frame syntax was invalid (missing `$`, `#`, or non-hex checksum).
    MalformedPacket,
    /// Computed checksum did not match the two hex digits after `#`.
    InvalidChecksum { expected: u8, actual: u8 },
    /// Escaped sequence (`0x7d`) was truncated at end of payload.
    TruncatedEscape,
    /// Run-length encoding sequence (`*`) was malformed or out of range.
    InvalidRle,
    /// Run-length expansion exceeded `MAX_RLE_OUTPUT_BYTES`.
    RleLimitExceeded,
    /// Hex string had odd length or contained non-hex characters.
    InvalidHex,
    /// Remote stub returned an `E<nn>` error reply.
    RemoteError(u8),
    /// Remote stub returned an empty reply indicating unsupported command.
    Unsupported,
    /// Stop reply could not be parsed.
    MalformedStopReply,
    /// Breakpoint already exists at `(kind, addr)`.
    DuplicateBreakpoint,
    /// Breakpoint was not found in the active table.
    BreakpointNotFound,
    /// Breakpoint table is at `MAX_BREAKPOINTS` capacity.
    BreakpointTableFull,
    /// Unexpected reply payload for the current operation.
    UnexpectedReply,
}

/// Breakpoint or watchpoint kind corresponding to RSP `Z0`..`Z4` / `z0`..`z4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum BreakpointKind {
    /// `Z0` / `z0`: software breakpoint (typically `int3` / trap instruction).
    Software = 0,
    /// `Z1` / `z1`: hardware execution breakpoint.
    Hardware = 1,
    /// `Z2` / `z2`: write watchpoint.
    WriteWatch = 2,
    /// `Z3` / `z3`: read watchpoint.
    ReadWatch = 3,
    /// `Z4` / `z4`: read/write access watchpoint.
    AccessWatch = 4,
}

impl BreakpointKind {
    /// Returns the RSP wire type digit (`0`..=`4`).
    pub const fn wire_type(self) -> u8 {
        self as u8
    }

    /// Parses a wire type digit (`0`..=`4`) into a `BreakpointKind`.
    pub const fn from_wire_type(t: u8) -> Option<Self> {
        match t {
            0 => Some(Self::Software),
            1 => Some(Self::Hardware),
            2 => Some(Self::WriteWatch),
            3 => Some(Self::ReadWatch),
            4 => Some(Self::AccessWatch),
            _ => None,
        }
    }
}

/// A tracked breakpoint or watchpoint entry in `GdbRspClient`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Breakpoint {
    pub id: u32,
    pub kind: BreakpointKind,
    pub addr: u64,
    /// Architecture-specific kind / watchpoint byte length (e.g. `1` for x86 `int3`).
    pub size: u32,
    pub enabled: bool,
}

/// Watchpoint access reason reported in a `T` stop reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchKind {
    Write,
    Read,
    Access,
}

/// Parsed thread identifier (supports both simple `<tid>` and multiprocess `p<pid>.<tid>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadId {
    pub process: Option<i64>,
    pub thread: i64,
}

impl ThreadId {
    /// Formats a thread identifier for RSP packets such as `vCont;c:<tid>`.
    pub fn format_rsp(&self) -> String {
        match self.process {
            Some(pid) => format!("p{}.{}", format_signed_hex(pid), format_signed_hex(self.thread)),
            None => format_signed_hex(self.thread),
        }
    }

    /// Parses an RSP thread-id string (`<hex>`, `-1`, or `p<pid>.<tid>`).
    pub fn parse_rsp(s: &str) -> Option<Self> {
        if let Some(rest) = s.strip_prefix('p') {
            if let Some((pid_str, tid_str)) = rest.split_once('.') {
                let pid = parse_signed_hex(pid_str)?;
                let tid = parse_signed_hex(tid_str)?;
                return Some(Self {
                    process: Some(pid),
                    thread: tid,
                });
            }
            let pid = parse_signed_hex(rest)?;
            return Some(Self {
                process: Some(pid),
                thread: -1,
            });
        }
        let tid = parse_signed_hex(s)?;
        Some(Self {
            process: None,
            thread: tid,
        })
    }
}

/// Parsed GDB RSP stop reply (`S`, `T`, `W`, `X`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReply {
    /// Target stopped on a signal (`S<AA>` or `T<AA>...`).
    Signal {
        signal: u8,
        thread: Option<ThreadId>,
        /// Register number -> raw hex-decoded bytes (in target byte order).
        registers: BTreeMap<u32, Vec<u8>>,
        /// Optional stop reason tag (e.g. `"swbreak"`, `"hwbreak"`, `"library"`).
        reason: Option<String>,
    },
    /// Target stopped on a watchpoint (`T<AA>watch:<addr>;`, `rwatch:`, `awatch:`).
    Watchpoint {
        signal: u8,
        kind: WatchKind,
        addr: u64,
        thread: Option<ThreadId>,
        registers: BTreeMap<u32, Vec<u8>>,
    },
    /// Target exited normally (`W<AA>` or `W<AA>;process:<pid>`).
    Exited {
        code: u8,
        process: Option<u64>,
    },
    /// Target terminated by an unhandled signal (`X<AA>` or `X<AA>;process:<pid>`).
    Terminated {
        signal: u8,
        process: Option<u64>,
    },
}

/// Stub feature capability parsed from a `qSupported` reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeatureValue {
    Supported,
    NotSupported,
    Maybe,
    Value(String),
}

/// A framed GDB RSP packet with unescaped payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RspPacket {
    pub payload: Vec<u8>,
}

impl RspPacket {
    /// Creates a new packet from raw (unescaped) payload bytes.
    pub fn new(payload: Vec<u8>) -> Self {
        Self { payload }
    }

    /// Creates a new packet from a UTF-8 command string.
    pub fn from_str_payload(s: &str) -> Self {
        Self {
            payload: s.as_bytes().to_vec(),
        }
    }

    /// Returns the payload interpreted as UTF-8 if valid.
    pub fn as_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.payload).ok()
    }

    /// Encodes the packet onto the wire as `$<escaped-payload>#<xx>`.
    pub fn encode(&self) -> Vec<u8> {
        let escaped = escape_payload(&self.payload);
        let csum = rsp_checksum(&escaped);
        let mut out = Vec::with_capacity(escaped.len() + 4);
        out.push(RSP_START);
        out.extend_from_slice(&escaped);
        out.push(RSP_END);
        let (hi, lo) = byte_to_hex_ascii(csum);
        out.push(hi);
        out.push(lo);
        out
    }

    /// Decodes a single complete `$payload#xx` frame, verifying checksum,
    /// expanding RSP RLE (`*`), and unescaping `0x7d` sequences.
    pub fn decode(frame: &[u8]) -> Result<Self, RspError> {
        let (packet, _consumed) = Self::decode_from_stream(frame)?;
        Ok(packet)
    }

    /// Extracts the first complete `$payload#xx` packet from a byte stream.
    ///
    /// Skips any leading `+`/`-` ack bytes or garbage prior to `$`.
    /// Returns `(RspPacket, bytes_consumed)` on success.
    pub fn decode_from_stream(buf: &[u8]) -> Result<(Self, usize), RspError> {
        let start = match buf.iter().position(|&b| b == RSP_START) {
            Some(idx) => idx,
            None => return Err(RspError::TruncatedPacket),
        };

        let after_start = &buf[start + 1..];
        let hash_rel = match after_start.iter().position(|&b| b == RSP_END) {
            Some(idx) => idx,
            None => return Err(RspError::TruncatedPacket),
        };

        let hash_abs = start + 1 + hash_rel;
        if hash_abs + 2 >= buf.len() {
            return Err(RspError::TruncatedPacket);
        }

        let wire_payload = &buf[start + 1..hash_abs];
        let expected_hi = hex_nibble(buf[hash_abs + 1]).ok_or(RspError::MalformedPacket)?;
        let expected_lo = hex_nibble(buf[hash_abs + 2]).ok_or(RspError::MalformedPacket)?;
        let expected = (expected_hi << 4) | expected_lo;
        let actual = rsp_checksum(wire_payload);
        if actual != expected {
            return Err(RspError::InvalidChecksum { expected, actual });
        }

        // Per GDB RSP spec, checksum is over wire bytes (pre-RLE, pre-unescape).
        // Responses may use RLE '*' and binary escaping '}'. Expand RLE first,
        // then unescape binary escape sequences.
        let rle_expanded = expand_rle(wire_payload, MAX_RLE_OUTPUT_BYTES)?;
        let unescaped = unescape_payload(&rle_expanded)?;

        Ok((Self { payload: unescaped }, hash_abs + 3))
    }
}

/// Computes the 8-bit modulo-256 RSP checksum over wire payload bytes.
pub fn rsp_checksum(bytes: &[u8]) -> u8 {
    let mut sum: u8 = 0;
    for &b in bytes {
        sum = sum.wrapping_add(b);
    }
    sum
}

/// Escapes RSP special bytes (`$`, `#`, `}`, `*`) using `0x7d` followed by
/// `byte ^ 0x20`.
pub fn escape_payload(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    for &b in raw {
        if b == RSP_START || b == RSP_END || b == RSP_ESCAPE || b == RSP_RLE {
            out.push(RSP_ESCAPE);
            out.push(b ^ RSP_ESCAPE_XOR);
        } else {
            out.push(b);
        }
    }
    out
}

/// Unescapes `0x7d` (`}`) sequences in an RSP payload by XORing the following
/// byte with `0x20`.
pub fn unescape_payload(escaped: &[u8]) -> Result<Vec<u8>, RspError> {
    let mut out = Vec::with_capacity(escaped.len());
    let mut i = 0usize;
    while i < escaped.len() {
        let b = escaped[i];
        if b == RSP_ESCAPE {
            if i + 1 >= escaped.len() {
                return Err(RspError::TruncatedEscape);
            }
            out.push(escaped[i + 1] ^ RSP_ESCAPE_XOR);
            i += 2;
        } else {
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

/// Expands GDB RSP run-length encoding (`<prev>*<count_byte>`).
///
/// In RSP, `<count_byte>` is an ASCII character in `32..=126` (excluding `$`
/// and `#`) representing `count_byte - 29` additional copies of `<prev>`.
/// Escaped `*` bytes (`0x7d 0x0a`) are left untouched so `unescape_payload`
/// handles them afterward.
pub fn expand_rle(wire: &[u8], max_output: usize) -> Result<Vec<u8>, RspError> {
    let mut out = Vec::with_capacity(wire.len());
    let mut i = 0usize;
    while i < wire.len() {
        let b = wire[i];
        if b == RSP_ESCAPE {
            // Preserve escape pair verbatim for unescape_payload.
            if i + 1 >= wire.len() {
                return Err(RspError::TruncatedEscape);
            }
            if out.len() + 2 > max_output {
                return Err(RspError::RleLimitExceeded);
            }
            out.push(b);
            out.push(wire[i + 1]);
            i += 2;
            continue;
        }
        if b == RSP_RLE {
            if out.is_empty() || i + 1 >= wire.len() {
                return Err(RspError::InvalidRle);
            }
            let count_byte = wire[i + 1];
            // Valid RLE count bytes are printable ASCII >= 32 (repeat 3..=97),
            // never '$' (36) or '#' (35).
            if count_byte < 32 || count_byte > 126 || count_byte == RSP_START || count_byte == RSP_END {
                return Err(RspError::InvalidRle);
            }
            let repeat = (count_byte - 29) as usize;
            if out.len().saturating_add(repeat) > max_output {
                return Err(RspError::RleLimitExceeded);
            }
            let prev = *out.last().unwrap();
            for _ in 0..repeat {
                out.push(prev);
            }
            i += 2;
        } else {
            if out.len() + 1 > max_output {
                return Err(RspError::RleLimitExceeded);
            }
            out.push(b);
            i += 1;
        }
    }
    Ok(out)
}

/// Encodes raw bytes as lowercase hexadecimal ASCII.
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let (hi, lo) = byte_to_hex_ascii(b);
        out.push(hi as char);
        out.push(lo as char);
    }
    out
}

/// Decodes a hexadecimal ASCII string into raw bytes.
pub fn decode_hex(hex: &str) -> Result<Vec<u8>, RspError> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err(RspError::InvalidHex);
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i]).ok_or(RspError::InvalidHex)?;
        let lo = hex_nibble(bytes[i + 1]).ok_or(RspError::InvalidHex)?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Ok(out)
}

/// Decodes a GDB `g` register reply where unavailable register bytes may be
/// encoded as `"xx"` (`None`) and valid bytes as hex (`Some(byte)`).
pub fn decode_register_hex(hex: &str) -> Result<Vec<Option<u8>>, RspError> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err(RspError::InvalidHex);
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0usize;
    while i < bytes.len() {
        let a = bytes[i];
        let b = bytes[i + 1];
        if (a == b'x' || a == b'X') && (b == b'x' || b == b'X') {
            out.push(None);
        } else {
            let hi = hex_nibble(a).ok_or(RspError::InvalidHex)?;
            let lo = hex_nibble(b).ok_or(RspError::InvalidHex)?;
            out.push(Some((hi << 4) | lo));
        }
        i += 2;
    }
    Ok(out)
}

/// Reads a little-endian `u64` from a decoded register buffer at `reg_index`
/// (assuming 8-byte registers, e.g. x86_64 GPRs).
pub fn read_reg_u64_le(regs: &[Option<u8>], reg_index: usize) -> Option<u64> {
    let start = reg_index.checked_mul(8)?;
    let slice = regs.get(start..start.checked_add(8)?)?;
    let mut buf = [0u8; 8];
    for (i, item) in slice.iter().enumerate() {
        buf[i] = (*item)?;
    }
    Some(u64::from_le_bytes(buf))
}

/// Checks whether a reply payload is an RSP error (`E<nn>`) or empty
/// (unsupported).
pub fn check_status_reply(payload: &str) -> Result<(), RspError> {
    if payload.is_empty() {
        return Err(RspError::Unsupported);
    }
    if let Some(code_str) = payload.strip_prefix('E') {
        if code_str.len() == 2 {
            if let Ok(code) = u8::from_str_radix(code_str, 16) {
                return Err(RspError::RemoteError(code));
            }
        }
    }
    Ok(())
}

/// Parses a `qSupported` reply into a map of feature names to `FeatureValue`.
pub fn parse_qsupported_reply(reply: &str) -> BTreeMap<String, FeatureValue> {
    let mut features = BTreeMap::new();
    for entry in reply.split(';') {
        if entry.is_empty() {
            continue;
        }
        if let Some((k, v)) = entry.split_once('=') {
            features.insert(String::from(k), FeatureValue::Value(String::from(v)));
        } else if let Some(k) = entry.strip_suffix('+') {
            features.insert(String::from(k), FeatureValue::Supported);
        } else if let Some(k) = entry.strip_suffix('-') {
            features.insert(String::from(k), FeatureValue::NotSupported);
        } else if let Some(k) = entry.strip_suffix('?') {
            features.insert(String::from(k), FeatureValue::Maybe);
        } else {
            features.insert(String::from(entry), FeatureValue::Supported);
        }
    }
    features
}

/// Parses an RSP stop reply (`S`, `T`, `W`, `X`).
pub fn parse_stop_reply(reply: &str) -> Result<StopReply, RspError> {
    let bytes = reply.as_bytes();
    if bytes.len() < 3 {
        return Err(RspError::MalformedStopReply);
    }
    let kind = bytes[0];
    let code = parse_hex_u8(&reply[1..3]).ok_or(RspError::MalformedStopReply)?;
    let rest = &reply[3..];

    match kind {
        b'S' => {
            if !rest.is_empty() {
                return Err(RspError::MalformedStopReply);
            }
            Ok(StopReply::Signal {
                signal: code,
                thread: None,
                registers: BTreeMap::new(),
                reason: None,
            })
        }
        b'W' => {
            let process = parse_exit_process(rest)?;
            Ok(StopReply::Exited { code, process })
        }
        b'X' => {
            let process = parse_exit_process(rest)?;
            Ok(StopReply::Terminated {
                signal: code,
                process,
            })
        }
        b'T' => {
            let mut thread: Option<ThreadId> = None;
            let mut registers: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
            let mut watch: Option<(WatchKind, u64)> = None;
            let mut reason: Option<String> = None;

            for pair in rest.split(';') {
                if pair.is_empty() {
                    continue;
                }
                let (k, v) = pair.split_once(':').ok_or(RspError::MalformedStopReply)?;
                match k {
                    "thread" => {
                        thread = Some(ThreadId::parse_rsp(v).ok_or(RspError::MalformedStopReply)?);
                    }
                    "watch" => {
                        let addr = u64::from_str_radix(v, 16).map_err(|_| RspError::MalformedStopReply)?;
                        watch = Some((WatchKind::Write, addr));
                    }
                    "rwatch" => {
                        let addr = u64::from_str_radix(v, 16).map_err(|_| RspError::MalformedStopReply)?;
                        watch = Some((WatchKind::Read, addr));
                    }
                    "awatch" => {
                        let addr = u64::from_str_radix(v, 16).map_err(|_| RspError::MalformedStopReply)?;
                        watch = Some((WatchKind::Access, addr));
                    }
                    "swbreak" | "hwbreak" | "library" | "fork" | "vfork" | "exec" | "syscall_entry"
                    | "syscall_return" | "replaylog" => {
                        reason = Some(String::from(k));
                    }
                    "core" | "create" => {
                        // Informational keys; ignore gracefully.
                    }
                    other => {
                        // Numeric hex keys denote expedited register values.
                        if let Ok(reg_num) = u32::from_str_radix(other, 16) {
                            let val = decode_hex(v).map_err(|_| RspError::MalformedStopReply)?;
                            registers.insert(reg_num, val);
                        }
                    }
                }
            }

            if let Some((wkind, addr)) = watch {
                Ok(StopReply::Watchpoint {
                    signal: code,
                    kind: wkind,
                    addr,
                    thread,
                    registers,
                })
            } else {
                Ok(StopReply::Signal {
                    signal: code,
                    thread,
                    registers,
                    reason,
                })
            }
        }
        _ => Err(RspError::MalformedStopReply),
    }
}

/// Interactive GDB Remote Serial Protocol client and session state machine.
#[derive(Clone, Debug)]
pub struct GdbRspClient {
    no_ack_mode: bool,
    max_packet_size: usize,
    supported_features: BTreeMap<String, FeatureValue>,
    breakpoints: Vec<Breakpoint>,
    next_bp_id: u32,
    last_stop: Option<StopReply>,
    active_thread: Option<ThreadId>,
    rx_buffer: Vec<u8>,
}

impl Default for GdbRspClient {
    fn default() -> Self {
        Self::new()
    }
}

impl GdbRspClient {
    /// Creates a fresh GDB RSP client session with default capabilities.
    pub fn new() -> Self {
        Self {
            no_ack_mode: false,
            max_packet_size: DEFAULT_MAX_PACKET_SIZE,
            supported_features: BTreeMap::new(),
            breakpoints: Vec::new(),
            next_bp_id: 1,
            last_stop: None,
            active_thread: None,
            rx_buffer: Vec::new(),
        }
    }

    /// Returns whether `QStartNoAckMode` has been negotiated.
    pub fn no_ack_mode(&self) -> bool {
        self.no_ack_mode
    }

    /// Enables or disables `QStartNoAckMode`.
    pub fn set_no_ack_mode(&mut self, enabled: bool) {
        self.no_ack_mode = enabled;
    }

    /// Returns the negotiated maximum RSP packet size.
    pub fn max_packet_size(&self) -> usize {
        self.max_packet_size
    }

    /// Returns the negotiated stub features map.
    pub fn supported_features(&self) -> &BTreeMap<String, FeatureValue> {
        &self.supported_features
    }

    /// Returns the currently tracked breakpoints and watchpoints.
    pub fn breakpoints(&self) -> &[Breakpoint] {
        &self.breakpoints
    }

    /// Returns the most recent stop reply observed by the client.
    pub fn last_stop(&self) -> Option<&StopReply> {
        self.last_stop.as_ref()
    }

    /// Returns the currently selected thread, if known.
    pub fn active_thread(&self) -> Option<ThreadId> {
        self.active_thread
    }

    /// Appends incoming wire bytes from the transport to the internal RX buffer.
    pub fn feed_rx(&mut self, bytes: &[u8]) {
        self.rx_buffer.extend_from_slice(bytes);
    }

    /// Attempts to pull the next complete `RspPacket` from the RX buffer.
    ///
    /// Returns `Ok(Some(packet))` when a full valid packet is extracted,
    /// `Ok(None)` when more bytes are needed, or `Err(...)` on checksum/framing
    /// error (consuming the corrupt frame so the stream can recover).
    pub fn try_pop_packet(&mut self) -> Result<Option<RspPacket>, RspError> {
        // Strip leading ACK/NACK bytes before scanning for '$'.
        let trim = self
            .rx_buffer
            .iter()
            .take_while(|&&b| b == RSP_ACK || b == RSP_NACK)
            .count();
        if trim > 0 {
            self.rx_buffer.drain(..trim);
        }
        if self.rx_buffer.is_empty() {
            return Ok(None);
        }

        match RspPacket::decode_from_stream(&self.rx_buffer) {
            Ok((pkt, consumed)) => {
                self.rx_buffer.drain(..consumed);
                Ok(Some(pkt))
            }
            Err(RspError::TruncatedPacket) => Ok(None),
            Err(err) => {
                // Drop through the end of the corrupt frame (if '#' + 2 bytes exist)
                // or drop the leading '$' to resynchronize.
                if let Some(start) = self.rx_buffer.iter().position(|&b| b == RSP_START) {
                    if let Some(hash_rel) = self.rx_buffer[start + 1..].iter().position(|&b| b == RSP_END) {
                        let end = (start + 1 + hash_rel + 3).min(self.rx_buffer.len());
                        self.rx_buffer.drain(..end);
                    } else {
                        self.rx_buffer.drain(..=start);
                    }
                } else {
                    self.rx_buffer.clear();
                }
                Err(err)
            }
        }
    }

    // ── Protocol Command Builders ────────────────────────────────────────────

    /// Builds a `qSupported` handshake packet advertising Spindle's capabilities.
    pub fn build_qsupported(&self, extra_features: &[&str]) -> RspPacket {
        let mut parts: Vec<&str> = vec!["swbreak+", "hwbreak+", "vContSupported+", "QStartNoAckMode+"];
        parts.extend_from_slice(extra_features);
        let payload = format!("qSupported:{}", parts.join(";"));
        RspPacket::from_str_payload(&payload)
    }

    /// Applies a `qSupported` reply from the stub, updating `supported_features`
    /// and `max_packet_size`.
    pub fn handle_qsupported_reply(&mut self, pkt: &RspPacket) -> Result<(), RspError> {
        let s = pkt.as_str().ok_or(RspError::MalformedPacket)?;
        check_status_reply(s)?;
        let parsed = parse_qsupported_reply(s);
        if let Some(FeatureValue::Value(sz)) = parsed.get("PacketSize") {
            if let Ok(parsed_sz) = usize::from_str_radix(sz, 16) {
                if parsed_sz >= 64 {
                    self.max_packet_size = parsed_sz;
                }
            }
        }
        self.supported_features = parsed;
        Ok(())
    }

    /// Builds a `QStartNoAckMode` request packet.
    pub fn build_start_no_ack_mode(&self) -> RspPacket {
        RspPacket::from_str_payload("QStartNoAckMode")
    }

    /// Builds a `?` packet to query the current halt reason.
    pub fn build_halt_reason(&self) -> RspPacket {
        RspPacket::from_str_payload("?")
    }

    /// Builds a `g` packet to read all general-purpose registers.
    pub fn build_read_registers(&self) -> RspPacket {
        RspPacket::from_str_payload("g")
    }

    /// Decodes a `g` register-read reply into `Vec<Option<u8>>`.
    pub fn handle_read_registers_reply(&self, pkt: &RspPacket) -> Result<Vec<Option<u8>>, RspError> {
        let s = pkt.as_str().ok_or(RspError::MalformedPacket)?;
        check_status_reply(s)?;
        decode_register_hex(s)
    }

    /// Builds a `G<hex>` packet to write all general-purpose registers.
    pub fn build_write_registers(&self, reg_bytes: &[u8]) -> RspPacket {
        let payload = format!("G{}", encode_hex(reg_bytes));
        RspPacket::from_str_payload(&payload)
    }

    /// Builds an `m<addr>,<len>` packet to read `len` bytes of target memory.
    pub fn build_read_memory(&self, addr: u64, len: usize) -> RspPacket {
        let payload = format!("m{:x},{:x}", addr, len);
        RspPacket::from_str_payload(&payload)
    }

    /// Decodes an `m` memory-read reply into raw bytes.
    pub fn handle_read_memory_reply(&self, pkt: &RspPacket) -> Result<Vec<u8>, RspError> {
        let s = pkt.as_str().ok_or(RspError::MalformedPacket)?;
        check_status_reply(s)?;
        decode_hex(s)
    }

    /// Builds an `M<addr>,<len>:<hex>` packet to write `data` to target memory.
    pub fn build_write_memory(&self, addr: u64, data: &[u8]) -> RspPacket {
        let payload = format!("M{:x},{:x}:{}", addr, data.len(), encode_hex(data));
        RspPacket::from_str_payload(&payload)
    }

    /// Builds a `Z<type>,<addr>,<kind>` packet to insert a breakpoint/watchpoint.
    pub fn build_insert_breakpoint(
        &self,
        kind: BreakpointKind,
        addr: u64,
        size: u32,
    ) -> RspPacket {
        let payload = format!("Z{},{:x},{:x}", kind.wire_type(), addr, size);
        RspPacket::from_str_payload(&payload)
    }

    /// Builds a `z<type>,<addr>,<kind>` packet to remove a breakpoint/watchpoint.
    pub fn build_remove_breakpoint(
        &self,
        kind: BreakpointKind,
        addr: u64,
        size: u32,
    ) -> RspPacket {
        let payload = format!("z{},{:x},{:x}", kind.wire_type(), addr, size);
        RspPacket::from_str_payload(&payload)
    }

    /// Registers a breakpoint/watchpoint locally and returns its `Z` packet.
    pub fn add_breakpoint(
        &mut self,
        kind: BreakpointKind,
        addr: u64,
        size: u32,
    ) -> Result<(Breakpoint, RspPacket), RspError> {
        if self.breakpoints.iter().any(|bp| bp.kind == kind && bp.addr == addr) {
            return Err(RspError::DuplicateBreakpoint);
        }
        if self.breakpoints.len() >= MAX_BREAKPOINTS {
            return Err(RspError::BreakpointTableFull);
        }
        let bp = Breakpoint {
            id: self.next_bp_id,
            kind,
            addr,
            size,
            enabled: true,
        };
        self.next_bp_id = self.next_bp_id.wrapping_add(1).max(1);
        self.breakpoints.push(bp);
        let pkt = self.build_insert_breakpoint(kind, addr, size);
        Ok((bp, pkt))
    }

    /// Removes a breakpoint/watchpoint by `(kind, addr)` and returns its `z` packet.
    pub fn remove_breakpoint(
        &mut self,
        kind: BreakpointKind,
        addr: u64,
    ) -> Result<(Breakpoint, RspPacket), RspError> {
        let idx = self
            .breakpoints
            .iter()
            .position(|bp| bp.kind == kind && bp.addr == addr)
            .ok_or(RspError::BreakpointNotFound)?;
        let bp = self.breakpoints.remove(idx);
        let pkt = self.build_remove_breakpoint(bp.kind, bp.addr, bp.size);
        Ok((bp, pkt))
    }

    /// Builds a `vCont?` query packet.
    pub fn build_vcont_query(&self) -> RspPacket {
        RspPacket::from_str_payload("vCont?")
    }

    /// Builds a `vCont;c` (continue) packet, optionally scoped to `thread`.
    pub fn build_vcont_continue(&self, thread: Option<ThreadId>) -> RspPacket {
        let payload = match thread {
            Some(tid) => format!("vCont;c:{}", tid.format_rsp()),
            None => String::from("vCont;c"),
        };
        RspPacket::from_str_payload(&payload)
    }

    /// Builds a `vCont;s` (single-step) packet, optionally scoped to `thread`.
    pub fn build_vcont_step(&self, thread: Option<ThreadId>) -> RspPacket {
        let payload = match thread {
            Some(tid) => format!("vCont;s:{}", tid.format_rsp()),
            None => String::from("vCont;s"),
        };
        RspPacket::from_str_payload(&payload)
    }

    /// Validates an `OK` reply packet (used by `G`, `M`, `Z`, `z`, `QStartNoAckMode`).
    pub fn handle_ok_reply(&self, pkt: &RspPacket) -> Result<(), RspError> {
        let s = pkt.as_str().ok_or(RspError::MalformedPacket)?;
        check_status_reply(s)?;
        if s == "OK" {
            Ok(())
        } else {
            Err(RspError::UnexpectedReply)
        }
    }

    /// Parses and records a stop reply packet (`S`, `T`, `W`, `X`), updating
    /// `last_stop` and `active_thread`.
    pub fn handle_stop_reply(&mut self, pkt: &RspPacket) -> Result<StopReply, RspError> {
        let s = pkt.as_str().ok_or(RspError::MalformedStopReply)?;
        let stop = parse_stop_reply(s)?;
        match &stop {
            StopReply::Signal { thread, .. } | StopReply::Watchpoint { thread, .. } => {
                if let Some(tid) = thread {
                    self.active_thread = Some(*tid);
                }
            }
            StopReply::Exited { .. } | StopReply::Terminated { .. } => {
                self.active_thread = None;
            }
        }
        self.last_stop = Some(stop.clone());
        Ok(stop)
    }
}

// ── Internal Hex & Parsing Helpers ───────────────────────────────────────────

const HEX_LOWER: &[u8; 16] = b"0123456789abcdef";

#[inline]
fn byte_to_hex_ascii(b: u8) -> (u8, u8) {
    (HEX_LOWER[(b >> 4) as usize], HEX_LOWER[(b & 0x0f) as usize])
}

#[inline]
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_u8(s: &str) -> Option<u8> {
    let b = s.as_bytes();
    if b.len() != 2 {
        return None;
    }
    let hi = hex_nibble(b[0])?;
    let lo = hex_nibble(b[1])?;
    Some((hi << 4) | lo)
}

fn parse_signed_hex(s: &str) -> Option<i64> {
    if let Some(rest) = s.strip_prefix('-') {
        let mag = u64::from_str_radix(rest, 16).ok()?;
        let val = i64::try_from(mag).ok()?;
        val.checked_neg()
    } else {
        let mag = u64::from_str_radix(s, 16).ok()?;
        i64::try_from(mag).ok()
    }
}

fn format_signed_hex(v: i64) -> String {
    if v < 0 {
        format!("-{:x}", v.unsigned_abs())
    } else {
        format!("{:x}", v as u64)
    }
}

fn parse_exit_process(rest: &str) -> Result<Option<u64>, RspError> {
    if rest.is_empty() {
        return Ok(None);
    }
    if let Some(proc_str) = rest.strip_prefix(";process:") {
        let pid = u64::from_str_radix(proc_str, 16).map_err(|_| RspError::MalformedStopReply)?;
        return Ok(Some(pid));
    }
    Err(RspError::MalformedStopReply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_checksum_and_roundtrip() {
        let pkt = RspPacket::from_str_payload("qSupported:swbreak+");
        let wire = pkt.encode();
        assert_eq!(wire[0], b'$');
        assert_eq!(wire[wire.len() - 3], b'#');

        let decoded = RspPacket::decode(&wire).expect("valid packet");
        assert_eq!(decoded, pkt);
        assert_eq!(decoded.as_str(), Some("qSupported:swbreak+"));
    }

    #[test]
    fn packet_rejects_bad_checksum() {
        let mut wire = RspPacket::from_str_payload("OK").encode();
        // Corrupt the last hex checksum digit.
        let last = wire.len() - 1;
        wire[last] = if wire[last] == b'0' { b'1' } else { b'0' };
        assert!(matches!(
            RspPacket::decode(&wire),
            Err(RspError::InvalidChecksum { .. })
        ));
    }

    #[test]
    fn packet_escaping_roundtrip() {
        // Include all four RSP special characters: $, #, }, *
        let raw = vec![0x00, b'$', b'#', b'}', b'*', 0xff, b'A'];
        let pkt = RspPacket::new(raw.clone());
        let wire = pkt.encode();

        // Inside the frame body (between '$' and '#'), none of $, #, * should appear raw.
        let body = &wire[1..wire.len() - 3];
        assert!(!body.contains(&b'$'));
        assert!(!body.contains(&b'#'));
        assert!(!body.contains(&b'*'));

        let decoded = RspPacket::decode(&wire).expect("escaped roundtrip");
        assert_eq!(decoded.payload, raw);
    }

    #[test]
    fn rle_expansion_in_response() {
        // "0* " -> '0' + (32 - 29 = 3) more '0's = "0000"
        // "a*#" is invalid, "0*'" -> 39 - 29 = 10 more '0's
        let wire_payload = b"0* ab*'z";
        let csum = rsp_checksum(wire_payload);
        let (hi, lo) = byte_to_hex_ascii(csum);
        let mut frame = Vec::new();
        frame.push(b'$');
        frame.extend_from_slice(wire_payload);
        frame.push(b'#');
        frame.push(hi);
        frame.push(lo);

        let pkt = RspPacket::decode(&frame).expect("rle decode");
        assert_eq!(pkt.as_str(), Some("0000abbbbbbbbbbbz"));
    }

    #[test]
    fn rle_rejects_invalid_and_overflow() {
        // Leading '*' with no previous char
        assert_eq!(expand_rle(b"* ", 64), Err(RspError::InvalidRle));
        // Invalid count byte '#' (35) and '$' (36)
        assert_eq!(expand_rle(b"0*#", 64), Err(RspError::InvalidRle));
        assert_eq!(expand_rle(b"0*$", 64), Err(RspError::InvalidRle));
        // Exceeding output cap
        assert_eq!(expand_rle(b"0*~", 10), Err(RspError::RleLimitExceeded));
    }

    #[test]
    fn truncated_and_streaming_packets() {
        let mut client = GdbRspClient::new();
        let wire1 = RspPacket::from_str_payload("OK").encode();
        let wire2 = RspPacket::from_str_payload("S05").encode();

        // Feed leading '+' ACK and partial first packet.
        client.feed_rx(&[b'+']);
        client.feed_rx(&wire1[..3]);
        assert_eq!(client.try_pop_packet(), Ok(None));

        // Feed remainder of first packet + second packet.
        client.feed_rx(&wire1[3..]);
        client.feed_rx(&[b'+']);
        client.feed_rx(&wire2);

        let p1 = client.try_pop_packet().unwrap().unwrap();
        assert_eq!(p1.as_str(), Some("OK"));
        let p2 = client.try_pop_packet().unwrap().unwrap();
        assert_eq!(p2.as_str(), Some("S05"));
        assert_eq!(client.try_pop_packet(), Ok(None));
    }

    #[test]
    fn qsupported_negotiation() {
        let mut client = GdbRspClient::new();
        let req = client.build_qsupported(&["multiprocess+"]);
        assert_eq!(
            req.as_str(),
            Some("qSupported:swbreak+;hwbreak+;vContSupported+;QStartNoAckMode+;multiprocess+")
        );

        let reply = RspPacket::from_str_payload(
            "PacketSize=1000;QStartNoAckMode+;hwbreak-;vContSupported?;swbreak+",
        );
        client.handle_qsupported_reply(&reply).unwrap();
        assert_eq!(client.max_packet_size(), 0x1000);
        assert_eq!(
            client.supported_features().get("QStartNoAckMode"),
            Some(&FeatureValue::Supported)
        );
        assert_eq!(
            client.supported_features().get("hwbreak"),
            Some(&FeatureValue::NotSupported)
        );
        assert_eq!(
            client.supported_features().get("vContSupported"),
            Some(&FeatureValue::Maybe)
        );
    }

    #[test]
    fn registers_and_memory_codecs() {
        let client = GdbRspClient::new();
        assert_eq!(client.build_read_registers().as_str(), Some("g"));

        // Two 64-bit registers: 0x0102030405060708 and unavailable (xxxxxxxx...)
        let reg_reply =
            RspPacket::from_str_payload("0807060504030201xxxxxxxxxxxxxxxx");
        let regs = client.handle_read_registers_reply(&reg_reply).unwrap();
        assert_eq!(read_reg_u64_le(&regs, 0), Some(0x0102_0304_0506_0708));
        assert_eq!(read_reg_u64_le(&regs, 1), None);

        let write_g = client.build_write_registers(&[0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(write_g.as_str(), Some("Gdeadbeef"));

        let read_m = client.build_read_memory(0xffff_8000_0010_0000, 16);
        assert_eq!(read_m.as_str(), Some("mffff800000100000,10"));

        let mem_reply = RspPacket::from_str_payload("4889e5c3");
        assert_eq!(
            client.handle_read_memory_reply(&mem_reply).unwrap(),
            vec![0x48, 0x89, 0xe5, 0xc3]
        );

        let write_m = client.build_write_memory(0x401000, &[0xcc, 0x90]);
        assert_eq!(write_m.as_str(), Some("M401000,2:cc90"));
    }

    #[test]
    fn breakpoint_z0_to_z4_management() {
        let mut client = GdbRspClient::new();

        let (bp0, pkt0) = client.add_breakpoint(BreakpointKind::Software, 0x401000, 1).unwrap();
        assert_eq!(bp0.id, 1);
        assert_eq!(pkt0.as_str(), Some("Z0,401000,1"));

        let (_bp1, pkt1) = client.add_breakpoint(BreakpointKind::Hardware, 0x401010, 1).unwrap();
        assert_eq!(pkt1.as_str(), Some("Z1,401010,1"));

        let (_bp2, pkt2) = client.add_breakpoint(BreakpointKind::WriteWatch, 0x600000, 8).unwrap();
        assert_eq!(pkt2.as_str(), Some("Z2,600000,8"));

        let (_bp3, pkt3) = client.add_breakpoint(BreakpointKind::ReadWatch, 0x600008, 4).unwrap();
        assert_eq!(pkt3.as_str(), Some("Z3,600008,4"));

        let (_bp4, pkt4) = client.add_breakpoint(BreakpointKind::AccessWatch, 0x600010, 8).unwrap();
        assert_eq!(pkt4.as_str(), Some("Z4,600010,8"));

        // Duplicate rejected
        assert_eq!(
            client.add_breakpoint(BreakpointKind::Software, 0x401000, 1),
            Err(RspError::DuplicateBreakpoint)
        );
        assert_eq!(client.breakpoints().len(), 5);

        let (removed, rm_pkt) = client.remove_breakpoint(BreakpointKind::WriteWatch, 0x600000).unwrap();
        assert_eq!(removed.addr, 0x600000);
        assert_eq!(rm_pkt.as_str(), Some("z2,600000,8"));
        assert_eq!(client.breakpoints().len(), 4);

        assert_eq!(
            client.remove_breakpoint(BreakpointKind::WriteWatch, 0x600000),
            Err(RspError::BreakpointNotFound)
        );
    }

    #[test]
    fn vcont_and_stop_reply_parsing() {
        let mut client = GdbRspClient::new();
        assert_eq!(client.build_vcont_continue(None).as_str(), Some("vCont;c"));
        assert_eq!(client.build_vcont_step(None).as_str(), Some("vCont;s"));
        let tid = ThreadId {
            process: Some(1),
            thread: 0x1a,
        };
        assert_eq!(client.build_vcont_continue(Some(tid)).as_str(), Some("vCont;c:p1.1a"));
        assert_eq!(client.build_vcont_step(Some(tid)).as_str(), Some("vCont;s:p1.1a"));

        // T05 with thread, swbreak, and expedited register 0x10 (RIP)
        let stop_pkt = RspPacket::from_str_payload("T05thread:p1.1a;swbreak:;10:0010400000000000;");
        let stop = client.handle_stop_reply(&stop_pkt).unwrap();
        match stop {
            StopReply::Signal {
                signal,
                thread,
                registers,
                reason,
            } => {
                assert_eq!(signal, 5);
                assert_eq!(thread, Some(tid));
                assert_eq!(reason.as_deref(), Some("swbreak"));
                assert_eq!(
                    registers.get(&0x10),
                    Some(&vec![0x00, 0x10, 0x40, 0x00, 0x00, 0x00, 0x00, 0x00])
                );
            }
            other => panic!("unexpected stop reply: {:?}", other),
        }
        assert_eq!(client.active_thread(), Some(tid));

        // Watchpoint stop
        let wp_pkt = RspPacket::from_str_payload("T05watch:600000;thread:2;");
        let wp = client.handle_stop_reply(&wp_pkt).unwrap();
        assert_eq!(
            wp,
            StopReply::Watchpoint {
                signal: 5,
                kind: WatchKind::Write,
                addr: 0x600000,
                thread: Some(ThreadId {
                    process: None,
                    thread: 2
                }),
                registers: BTreeMap::new(),
            }
        );

        // Exited & Terminated
        let ex = parse_stop_reply("W00;process:2a").unwrap();
        assert_eq!(
            ex,
            StopReply::Exited {
                code: 0,
                process: Some(0x2a)
            }
        );
        let term = parse_stop_reply("X09").unwrap();
        assert_eq!(
            term,
            StopReply::Terminated {
                signal: 9,
                process: None
            }
        );
    }

    #[test]
    fn remote_error_and_malformed_inputs() {
        let client = GdbRspClient::new();
        let err_pkt = RspPacket::from_str_payload("E14");
        assert_eq!(client.handle_ok_reply(&err_pkt), Err(RspError::RemoteError(0x14)));

        let empty_pkt = RspPacket::from_str_payload("");
        assert_eq!(client.handle_ok_reply(&empty_pkt), Err(RspError::Unsupported));

        assert_eq!(parse_stop_reply("T0"), Err(RspError::MalformedStopReply));
        assert_eq!(parse_stop_reply("Z05"), Err(RspError::MalformedStopReply));
        assert_eq!(unescape_payload(&[b'a', RSP_ESCAPE]), Err(RspError::TruncatedEscape));
        assert_eq!(decode_hex("abc"), Err(RspError::InvalidHex));
    }
}
