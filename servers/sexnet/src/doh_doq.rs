// SPDX-License-Identifier: GPL-3.0-only
//! RFC 8484 DNS-over-HTTPS (DoH) and RFC 9250 DNS-over-QUIC (DoQ) framing
//! plus upstream failover resolver state for `sexnet`.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions):
//! - **RFC 4648 Section 5 Base64url** (unpadded, per RFC 8484 Section 6).
//! - **RFC 8484 DoH**: HTTP/1.1 `GET <path>?dns=<b64url>` and `POST <path>`
//!   with `Content-Type: application/dns-message` request/response encoding
//!   and decoding (including `Content-Length`, `Transfer-Encoding: chunked`,
//!   and `Cache-Control: max-age=` parsing).
//! - **RFC 9250 DoQ**: 2-byte big-endian length-prefixed QUIC stream framing
//!   with mandatory `msg_id == 0` enforcement (Section 4.2.1) and incremental
//!   [`DoqStreamParser`].
//! - **Upstream failover**: [`UpstreamResolverState`] tracking server health
//!   (`Healthy` / `Degraded` / `CircuitOpen`), integer EWMA RTT, exponential
//!   backoff, and priority-ordered failover candidates.

extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// RFC 8484 media type for wire-format DNS messages.
pub const DOH_CONTENT_TYPE: &str = "application/dns-message";
/// Minimum valid DNS message length (12-byte RFC 1035 header).
pub const MIN_DNS_MESSAGE_LEN: usize = 12;
/// Maximum DNS message length representable in a 16-bit TCP/DoQ length prefix.
pub const MAX_DNS_MESSAGE_LEN: usize = u16::MAX as usize;
/// Default RFC 9250 DoQ UDP port.
pub const DOQ_DEFAULT_PORT: u16 = 853;
/// Default RFC 8484 DoH HTTPS port.
pub const DOH_DEFAULT_PORT: u16 = 443;
/// RFC 9250 ALPN token for DNS-over-QUIC.
pub const DOQ_ALPN: &[u8] = b"doq";

/// RFC 9250 Section 4.3 application error codes.
pub const DOQ_ERROR_NO_ERROR: u64 = 0x0;
pub const DOQ_ERROR_INTERNAL: u64 = 0x1;
pub const DOQ_ERROR_PROTOCOL: u64 = 0x2;
pub const DOQ_ERROR_REQUEST_CANCELLED: u64 = 0x3;
pub const DOQ_ERROR_EXCESSIVE_LOAD: u64 = 0x4;
pub const DOQ_ERROR_UNSPECIFIED: u64 = 0x5;

/// Errors produced by DoH/DoQ framing and decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsTransportError {
    MessageTooShort,
    MessageTooLarge,
    InvalidBase64Url,
    PaddingNotAllowed,
    NonCanonicalBase64Url,
    InvalidHttpHeader,
    UnsupportedMethod,
    MissingDnsQueryParam,
    InvalidContentType,
    MissingContentLength,
    InvalidChunkedEncoding,
    HttpStatus(u16),
    Incomplete { needed: usize },
    /// RFC 9250 Section 4.2.1 mandates DNS Message ID == 0 on DoQ streams.
    NonZeroDoqMessageId(u16),
    InvalidHostOrPath,
}

const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[inline]
fn b64url_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// Encodes `input` as unpadded RFC 4648 Section 5 base64url (RFC 8484 Section 6).
pub fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = (input[i] as u32) << 16;
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        }
        2 => {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(B64URL_ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 6) & 0x3f) as usize] as char);
        }
        _ => {}
    }
    out
}

/// Decodes unpadded RFC 4648 Section 5 base64url. Rejects `=` padding and
/// non-canonical trailing bits.
pub fn base64url_decode(input: &str) -> Result<Vec<u8>, DnsTransportError> {
    let bytes = input.as_bytes();
    if bytes.contains(&b'=') {
        return Err(DnsTransportError::PaddingNotAllowed);
    }
    if bytes.len() % 4 == 1 {
        return Err(DnsTransportError::InvalidBase64Url);
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut i = 0;
    while i + 4 <= bytes.len() {
        let a = b64url_val(bytes[i]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
        let b = b64url_val(bytes[i + 1]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
        let c = b64url_val(bytes[i + 2]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
        let d = b64url_val(bytes[i + 3]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
        i += 4;
    }
    match bytes.len() - i {
        0 => {}
        2 => {
            let a = b64url_val(bytes[i]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
            let b = b64url_val(bytes[i + 1]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
            if (b & 0x0f) != 0 {
                return Err(DnsTransportError::NonCanonicalBase64Url);
            }
            let n = (a << 18) | (b << 12);
            out.push(((n >> 16) & 0xff) as u8);
        }
        3 => {
            let a = b64url_val(bytes[i]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
            let b = b64url_val(bytes[i + 1]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
            let c = b64url_val(bytes[i + 2]).ok_or(DnsTransportError::InvalidBase64Url)? as u32;
            if (c & 0x03) != 0 {
                return Err(DnsTransportError::NonCanonicalBase64Url);
            }
            let n = (a << 18) | (b << 12) | (c << 6);
            out.push(((n >> 16) & 0xff) as u8);
            out.push(((n >> 8) & 0xff) as u8);
        }
        _ => return Err(DnsTransportError::InvalidBase64Url),
    }
    Ok(out)
}

#[inline]
fn validate_dns_len(dns_wire: &[u8]) -> Result<(), DnsTransportError> {
    if dns_wire.len() < MIN_DNS_MESSAGE_LEN {
        return Err(DnsTransportError::MessageTooShort);
    }
    if dns_wire.len() > MAX_DNS_MESSAGE_LEN {
        return Err(DnsTransportError::MessageTooLarge);
    }
    Ok(())
}

#[inline]
fn validate_token_no_crlf(s: &str) -> Result<(), DnsTransportError> {
    if s.is_empty() || s.bytes().any(|b| b == b'\r' || b == b'\n' || b == b' ') {
        return Err(DnsTransportError::InvalidHostOrPath);
    }
    Ok(())
}

/// HTTP method for RFC 8484 DNS-over-HTTPS requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DohMethod {
    Get,
    Post,
}

/// Decoded RFC 8484 DoH HTTP request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedDohRequest {
    pub method: DohMethod,
    pub path: String,
    pub host: String,
    pub dns_wire: Vec<u8>,
}

/// Decoded RFC 8484 DoH HTTP response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedDohResponse {
    pub status: u16,
    pub dns_wire: Vec<u8>,
    pub cache_max_age_secs: Option<u32>,
}

/// Encodes an RFC 8484 DoH `GET` request (`GET <path>?dns=<b64url> HTTP/1.1`).
pub fn encode_doh_get(host: &str, path: &str, dns_wire: &[u8]) -> Result<Vec<u8>, DnsTransportError> {
    validate_dns_len(dns_wire)?;
    validate_token_no_crlf(host)?;
    validate_token_no_crlf(path)?;
    let encoded = base64url_encode(dns_wire);
    let sep = if path.contains('?') { '&' } else { '?' };
    let req = format!(
        "GET {}{}dns={} HTTP/1.1\r\nHost: {}\r\nAccept: {}\r\nConnection: keep-alive\r\n\r\n",
        path, sep, encoded, host, DOH_CONTENT_TYPE
    );
    Ok(req.into_bytes())
}

/// Encodes an RFC 8484 DoH `POST` request with `Content-Type: application/dns-message`.
pub fn encode_doh_post(
    host: &str,
    path: &str,
    dns_wire: &[u8],
) -> Result<Vec<u8>, DnsTransportError> {
    validate_dns_len(dns_wire)?;
    validate_token_no_crlf(host)?;
    validate_token_no_crlf(path)?;
    let header = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: {}\r\nAccept: {}\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n",
        path,
        host,
        DOH_CONTENT_TYPE,
        DOH_CONTENT_TYPE,
        dns_wire.len()
    );
    let mut out = Vec::with_capacity(header.len() + dns_wire.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(dns_wire);
    Ok(out)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn parse_u64_ascii(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut val: u64 = 0;
    for b in trimmed.bytes() {
        if !b.is_ascii_digit() {
            return None;
        }
        val = val.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(val)
}

fn parse_hex_usize(s: &str) -> Option<usize> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut val: usize = 0;
    for b in trimmed.bytes() {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as usize,
            b'a'..=b'f' => (b - b'a' + 10) as usize,
            b'A'..=b'F' => (b - b'A' + 10) as usize,
            _ => return None,
        };
        val = val.checked_mul(16)?.checked_add(d)?;
    }
    Some(val)
}

fn decode_chunked_body(mut body: &[u8]) -> Result<Vec<u8>, DnsTransportError> {
    let mut out = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or(DnsTransportError::InvalidChunkedEncoding)?;
        let size_str = core::str::from_utf8(&body[..line_end])
            .map_err(|_| DnsTransportError::InvalidChunkedEncoding)?;
        let size_token = size_str.split(';').next().unwrap_or("");
        let chunk_len =
            parse_hex_usize(size_token).ok_or(DnsTransportError::InvalidChunkedEncoding)?;
        body = &body[line_end + 2..];
        // Bound the size before any framing arithmetic so a huge size line
        // is a decode error, not an overflow.
        if out.len().saturating_add(chunk_len) > MAX_DNS_MESSAGE_LEN {
            return Err(DnsTransportError::MessageTooLarge);
        }
        if chunk_len == 0 {
            if body.len() < 2 || &body[..2] != b"\r\n" {
                return Err(DnsTransportError::InvalidChunkedEncoding);
            }
            return Ok(out);
        }
        if body.len() < chunk_len + 2 {
            return Err(DnsTransportError::Incomplete {
                needed: (chunk_len + 2) - body.len(),
            });
        }
        out.extend_from_slice(&body[..chunk_len]);
        if &body[chunk_len..chunk_len + 2] != b"\r\n" {
            return Err(DnsTransportError::InvalidChunkedEncoding);
        }
        body = &body[chunk_len + 2..];
    }
}

/// Decodes an RFC 8484 DoH HTTP/1.1 request (`GET` or `POST`).
pub fn decode_doh_request(http_bytes: &[u8]) -> Result<DecodedDohRequest, DnsTransportError> {
    let hdr_end = find_header_end(http_bytes).ok_or(DnsTransportError::InvalidHttpHeader)?;
    let hdr_str =
        core::str::from_utf8(&http_bytes[..hdr_end - 4]).map_err(|_| DnsTransportError::InvalidHttpHeader)?;
    let mut lines = hdr_str.split("\r\n");
    let req_line = lines.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    let mut parts = req_line.split(' ');
    let method_str = parts.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    let target = parts.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    let version = parts.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    if !version.starts_with("HTTP/1.") {
        return Err(DnsTransportError::InvalidHttpHeader);
    }

    let method = match method_str {
        "GET" => DohMethod::Get,
        "POST" => DohMethod::Post,
        _ => return Err(DnsTransportError::UnsupportedMethod),
    };

    let mut host = String::new();
    let mut content_type_ok = false;
    let mut content_length: Option<usize> = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("host") {
                host = val.to_string();
            } else if key.eq_ignore_ascii_case("content-type") {
                let media = val.split(';').next().unwrap_or("").trim();
                if media.eq_ignore_ascii_case(DOH_CONTENT_TYPE) {
                    content_type_ok = true;
                }
            } else if key.eq_ignore_ascii_case("content-length") {
                content_length = parse_u64_ascii(val).map(|n| n as usize);
            }
        }
    }

    match method {
        DohMethod::Get => {
            let (path, query) = target
                .split_once('?')
                .ok_or(DnsTransportError::MissingDnsQueryParam)?;
            let mut dns_param: Option<&str> = None;
            for pair in query.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "dns" {
                        dns_param = Some(v);
                        break;
                    }
                }
            }
            let b64 = dns_param.ok_or(DnsTransportError::MissingDnsQueryParam)?;
            let dns_wire = base64url_decode(b64)?;
            validate_dns_len(&dns_wire)?;
            Ok(DecodedDohRequest {
                method,
                path: path.to_string(),
                host,
                dns_wire,
            })
        }
        DohMethod::Post => {
            if !content_type_ok {
                return Err(DnsTransportError::InvalidContentType);
            }
            let cl = content_length.ok_or(DnsTransportError::MissingContentLength)?;
            let body = &http_bytes[hdr_end..];
            if body.len() < cl {
                return Err(DnsTransportError::Incomplete {
                    needed: cl - body.len(),
                });
            }
            let dns_wire = body[..cl].to_vec();
            validate_dns_len(&dns_wire)?;
            Ok(DecodedDohRequest {
                method,
                path: target.to_string(),
                host,
                dns_wire,
            })
        }
    }
}

/// Encodes an RFC 8484 DoH HTTP/1.1 response.
pub fn encode_doh_response(
    status: u16,
    dns_wire: &[u8],
    cache_max_age_secs: Option<u32>,
) -> Result<Vec<u8>, DnsTransportError> {
    validate_dns_len(dns_wire)?;
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        415 => "Unsupported Media Type",
        _ => "Status",
    };
    let mut header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
        status,
        reason,
        DOH_CONTENT_TYPE,
        dns_wire.len()
    );
    if let Some(age) = cache_max_age_secs {
        header.push_str(&format!("Cache-Control: max-age={}\r\n", age));
    }
    header.push_str("\r\n");
    let mut out = Vec::with_capacity(header.len() + dns_wire.len());
    out.extend_from_slice(header.as_bytes());
    out.extend_from_slice(dns_wire);
    Ok(out)
}

/// Decodes an RFC 8484 DoH HTTP/1.1 response, validating HTTP 200 and
/// `Content-Type: application/dns-message`.
pub fn decode_doh_response(http_bytes: &[u8]) -> Result<DecodedDohResponse, DnsTransportError> {
    let hdr_end = find_header_end(http_bytes).ok_or(DnsTransportError::InvalidHttpHeader)?;
    let hdr_str = core::str::from_utf8(&http_bytes[..hdr_end - 4])
        .map_err(|_| DnsTransportError::InvalidHttpHeader)?;
    let mut lines = hdr_str.split("\r\n");
    let status_line = lines.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    let mut parts = status_line.split(' ');
    let version = parts.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    let status_str = parts.next().ok_or(DnsTransportError::InvalidHttpHeader)?;
    if !version.starts_with("HTTP/1.") {
        return Err(DnsTransportError::InvalidHttpHeader);
    }
    let status = parse_u64_ascii(status_str).ok_or(DnsTransportError::InvalidHttpHeader)? as u16;
    if status != 200 {
        return Err(DnsTransportError::HttpStatus(status));
    }

    let mut content_type_ok = false;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut cache_max_age_secs: Option<u32> = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-type") {
                let media = val.split(';').next().unwrap_or("").trim();
                if media.eq_ignore_ascii_case(DOH_CONTENT_TYPE) {
                    content_type_ok = true;
                }
            } else if key.eq_ignore_ascii_case("content-length") {
                content_length = parse_u64_ascii(val).map(|n| n as usize);
            } else if key.eq_ignore_ascii_case("transfer-encoding") {
                if val.to_ascii_lowercase().contains("chunked") {
                    chunked = true;
                }
            } else if key.eq_ignore_ascii_case("cache-control") {
                for directive in val.split(',') {
                    let d = directive.trim();
                    if let Some((dk, dv)) = d.split_once('=') {
                        if dk.trim().eq_ignore_ascii_case("max-age") {
                            if let Some(secs) = parse_u64_ascii(dv) {
                                cache_max_age_secs = Some(secs.min(u32::MAX as u64) as u32);
                            }
                        }
                    }
                }
            }
        }
    }

    if !content_type_ok {
        return Err(DnsTransportError::InvalidContentType);
    }

    let body = &http_bytes[hdr_end..];
    let dns_wire = if chunked {
        decode_chunked_body(body)?
    } else if let Some(cl) = content_length {
        if body.len() < cl {
            return Err(DnsTransportError::Incomplete {
                needed: cl - body.len(),
            });
        }
        body[..cl].to_vec()
    } else {
        return Err(DnsTransportError::MissingContentLength);
    };

    validate_dns_len(&dns_wire)?;
    Ok(DecodedDohResponse {
        status,
        dns_wire,
        cache_max_age_secs,
    })
}

/// Zeroes the 2-byte DNS Message ID in-place for RFC 9250 DoQ transmission and
/// returns the original message ID so callers can restore it on the response.
pub fn zero_dns_message_id(dns_wire: &mut [u8]) -> Result<u16, DnsTransportError> {
    validate_dns_len(dns_wire)?;
    let orig = u16::from_be_bytes([dns_wire[0], dns_wire[1]]);
    dns_wire[0] = 0;
    dns_wire[1] = 0;
    Ok(orig)
}

/// Restores the original 2-byte DNS Message ID in a decoded DoQ response.
pub fn restore_dns_message_id(dns_wire: &mut [u8], orig_id: u16) -> Result<(), DnsTransportError> {
    validate_dns_len(dns_wire)?;
    let bytes = orig_id.to_be_bytes();
    dns_wire[0] = bytes[0];
    dns_wire[1] = bytes[1];
    Ok(())
}

/// Encodes an RFC 9250 DoQ stream message: 2-byte big-endian length prefix +
/// DNS wire message with mandatory `msg_id == 0` (RFC 9250 Section 4.2.1).
pub fn encode_doq_message(dns_wire: &[u8]) -> Result<Vec<u8>, DnsTransportError> {
    validate_dns_len(dns_wire)?;
    let msg_id = u16::from_be_bytes([dns_wire[0], dns_wire[1]]);
    if msg_id != 0 {
        return Err(DnsTransportError::NonZeroDoqMessageId(msg_id));
    }
    let mut out = Vec::with_capacity(2 + dns_wire.len());
    out.extend_from_slice(&(dns_wire.len() as u16).to_be_bytes());
    out.extend_from_slice(dns_wire);
    Ok(out)
}

/// Decodes one RFC 9250 DoQ length-prefixed stream message, enforcing
/// `msg_id == 0`. Returns `(dns_wire, bytes_consumed)`.
pub fn decode_doq_message(stream_bytes: &[u8]) -> Result<(Vec<u8>, usize), DnsTransportError> {
    if stream_bytes.len() < 2 {
        return Err(DnsTransportError::Incomplete {
            needed: 2 - stream_bytes.len(),
        });
    }
    let msg_len = u16::from_be_bytes([stream_bytes[0], stream_bytes[1]]) as usize;
    if msg_len < MIN_DNS_MESSAGE_LEN {
        return Err(DnsTransportError::MessageTooShort);
    }
    let total = 2 + msg_len;
    if stream_bytes.len() < total {
        return Err(DnsTransportError::Incomplete {
            needed: total - stream_bytes.len(),
        });
    }
    let payload = &stream_bytes[2..total];
    let msg_id = u16::from_be_bytes([payload[0], payload[1]]);
    if msg_id != 0 {
        return Err(DnsTransportError::NonZeroDoqMessageId(msg_id));
    }
    Ok((payload.to_vec(), total))
}

/// Incremental RFC 9250 DoQ stream parser for arbitrarily fragmented QUIC stream
/// chunks.
#[derive(Clone, Debug, Default)]
pub struct DoqStreamParser {
    buf: Vec<u8>,
}

impl DoqStreamParser {
    pub const fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    pub fn next_message(&mut self) -> Result<Option<Vec<u8>>, DnsTransportError> {
        if self.buf.is_empty() {
            return Ok(None);
        }
        match decode_doq_message(&self.buf) {
            Ok((msg, consumed)) => {
                self.buf.drain(..consumed);
                Ok(Some(msg))
            }
            Err(DnsTransportError::Incomplete { .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

/// Transport protocol used by an encrypted DNS upstream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamProtocol {
    DoQ,
    DoHPost,
    DoHGet,
}

/// Health state of an upstream encrypted DNS server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpstreamHealth {
    Healthy,
    Degraded,
    CircuitOpen,
}

/// Configuration and live telemetry for one encrypted DNS upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamServer {
    pub id: u16,
    pub host: String,
    pub path: String,
    pub port: u16,
    pub protocol: UpstreamProtocol,
    /// Lower value = higher preference.
    pub priority: u8,
    pub health: UpstreamHealth,
    pub consecutive_failures: u32,
    pub backoff_until_ms: u64,
    pub ewma_rtt_us: u32,
    pub successes: u64,
    pub failures: u64,
}

impl UpstreamServer {
    pub fn new(
        id: u16,
        host: &str,
        path: &str,
        port: u16,
        protocol: UpstreamProtocol,
        priority: u8,
    ) -> Self {
        Self {
            id,
            host: host.to_string(),
            path: path.to_string(),
            port,
            protocol,
            priority,
            health: UpstreamHealth::Healthy,
            consecutive_failures: 0,
            backoff_until_ms: 0,
            ewma_rtt_us: 25_000, // 25 ms initial prior
            successes: 0,
            failures: 0,
        }
    }

    /// Returns `true` if the server is eligible to receive a query at `now_ms`.
    #[inline]
    pub fn is_available(&self, now_ms: u64) -> bool {
        match self.health {
            UpstreamHealth::Healthy | UpstreamHealth::Degraded => true,
            UpstreamHealth::CircuitOpen => now_ms >= self.backoff_until_ms,
        }
    }
}

/// Upstream failover resolver state for DoQ / DoH.
#[derive(Clone, Debug)]
pub struct UpstreamResolverState {
    servers: Vec<UpstreamServer>,
    pub degrade_threshold: u32,
    pub circuit_open_threshold: u32,
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl UpstreamResolverState {
    pub const fn new() -> Self {
        Self {
            servers: Vec::new(),
            degrade_threshold: 1,
            circuit_open_threshold: 3,
            base_backoff_ms: 2_000,
            max_backoff_ms: 60_000,
        }
    }

    pub fn add_server(&mut self, server: UpstreamServer) {
        self.servers.push(server);
    }

    pub fn servers(&self) -> &[UpstreamServer] {
        &self.servers
    }

    /// Records a successful DNS exchange, resetting failure streaks and updating
    /// the integer EWMA RTT (`7/8 * old + 1/8 * sample`).
    pub fn record_success(&mut self, idx: usize, rtt_us: u32) {
        if let Some(s) = self.servers.get_mut(idx) {
            s.consecutive_failures = 0;
            s.backoff_until_ms = 0;
            s.health = UpstreamHealth::Healthy;
            s.successes = s.successes.saturating_add(1);
            let sample = rtt_us.max(100);
            if s.successes == 1 {
                s.ewma_rtt_us = sample;
            } else {
                s.ewma_rtt_us = ((s.ewma_rtt_us as u64 * 7 + sample as u64) / 8) as u32;
            }
        }
    }

    /// Records a failed query attempt, transitioning `Healthy -> Degraded -> CircuitOpen`
    /// with bounded exponential backoff.
    pub fn record_failure(&mut self, idx: usize, now_ms: u64) {
        if let Some(s) = self.servers.get_mut(idx) {
            s.consecutive_failures = s.consecutive_failures.saturating_add(1);
            s.failures = s.failures.saturating_add(1);
            if s.consecutive_failures >= self.circuit_open_threshold {
                s.health = UpstreamHealth::CircuitOpen;
                let shift = (s.consecutive_failures - self.circuit_open_threshold).min(5);
                let backoff = (self.base_backoff_ms << shift).min(self.max_backoff_ms);
                s.backoff_until_ms = now_ms.saturating_add(backoff);
            } else if s.consecutive_failures >= self.degrade_threshold {
                s.health = UpstreamHealth::Degraded;
            }
        }
    }

    /// Returns ranked server indices eligible at `now_ms`, sorted by:
    /// 1. Health rank (`Healthy` < `Degraded` < half-open `CircuitOpen`)
    /// 2. Configured priority (lower is preferred)
    /// 3. Integer EWMA RTT (lower is preferred)
    pub fn failover_order(&self, now_ms: u64) -> Vec<usize> {
        let mut candidates: Vec<usize> = self
            .servers
            .iter()
            .enumerate()
            .filter(|(_, s)| s.is_available(now_ms))
            .map(|(i, _)| i)
            .collect();

        candidates.sort_by_key(|&i| {
            let s = &self.servers[i];
            let health_rank: u8 = match s.health {
                UpstreamHealth::Healthy => 0,
                UpstreamHealth::Degraded => 1,
                UpstreamHealth::CircuitOpen => 2,
            };
            (health_rank, s.priority, s.ewma_rtt_us)
        });
        candidates
    }

    /// Selects the single best available upstream server index at `now_ms`.
    pub fn select_upstream(&self, now_ms: u64) -> Option<usize> {
        self.failover_order(now_ms).into_iter().next()
    }
}

impl Default for UpstreamResolverState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dns_query(msg_id: u16) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&msg_id.to_be_bytes()); // ID
        pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
        // QNAME: example.com
        pkt.push(7);
        pkt.extend_from_slice(b"example");
        pkt.push(3);
        pkt.extend_from_slice(b"com");
        pkt.push(0);
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QTYPE=A
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS=IN
        pkt
    }

    #[test]
    fn base64url_roundtrip_and_strict_rejection() {
        for len in 0..=32 {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let enc = base64url_encode(&data);
            assert!(!enc.contains('='));
            assert!(!enc.contains('+'));
            assert!(!enc.contains('/'));
            let dec = base64url_decode(&enc).unwrap();
            assert_eq!(dec, data);
        }
        assert_eq!(base64url_decode("AA=="), Err(DnsTransportError::PaddingNotAllowed));
        assert_eq!(base64url_decode("A"), Err(DnsTransportError::InvalidBase64Url));
        assert_eq!(base64url_decode("AB"), Err(DnsTransportError::NonCanonicalBase64Url));
        assert_eq!(base64url_decode("AB+C"), Err(DnsTransportError::InvalidBase64Url));
    }

    #[test]
    fn doh_get_and_post_roundtrip() {
        let query = sample_dns_query(0xBEEF);

        // GET roundtrip
        let get_req = encode_doh_get("dns.quad9.net", "/dns-query", &query).unwrap();
        let dec_get = decode_doh_request(&get_req).unwrap();
        assert_eq!(dec_get.method, DohMethod::Get);
        assert_eq!(dec_get.path, "/dns-query");
        assert_eq!(dec_get.host, "dns.quad9.net");
        assert_eq!(dec_get.dns_wire, query);

        // POST roundtrip
        let post_req = encode_doh_post("cloudflare-dns.com", "/dns-query", &query).unwrap();
        let dec_post = decode_doh_request(&post_req).unwrap();
        assert_eq!(dec_post.method, DohMethod::Post);
        assert_eq!(dec_post.path, "/dns-query");
        assert_eq!(dec_post.host, "cloudflare-dns.com");
        assert_eq!(dec_post.dns_wire, query);

        // Response roundtrip with Cache-Control
        let resp_bytes = encode_doh_response(200, &query, Some(300)).unwrap();
        let dec_resp = decode_doh_response(&resp_bytes).unwrap();
        assert_eq!(dec_resp.status, 200);
        assert_eq!(dec_resp.dns_wire, query);
        assert_eq!(dec_resp.cache_max_age_secs, Some(300));
    }

    #[test]
    fn doh_chunked_response_and_error_cases() {
        let query = sample_dns_query(0x1234);
        let split = query.len() / 2;
        let mut raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            split
        )
        .into_bytes();
        raw.extend_from_slice(&query[..split]);
        raw.extend_from_slice(format!("\r\n{:x}\r\n", query.len() - split).as_bytes());
        raw.extend_from_slice(&query[split..]);
        raw.extend_from_slice(b"\r\n0\r\n\r\n");

        let dec = decode_doh_response(&raw).unwrap();
        assert_eq!(dec.dns_wire, query);

        // Non-200 status fails cleanly
        let err_400 = b"HTTP/1.1 400 Bad Request\r\nContent-Type: application/dns-message\r\nContent-Length: 0\r\n\r\n";
        assert_eq!(decode_doh_response(err_400), Err(DnsTransportError::HttpStatus(400)));

        // Wrong Content-Type rejected
        let bad_ct = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\n0123456789ab";
        assert_eq!(decode_doh_response(bad_ct), Err(DnsTransportError::InvalidContentType));

        // A size line near usize::MAX is a clean error, not an overflow.
        let huge = b"HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\nab";
        assert_eq!(decode_doh_response(huge), Err(DnsTransportError::MessageTooLarge));
    }

    #[test]
    fn doq_framing_enforces_zero_msg_id_and_streaming() {
        // Non-zero msg_id must be rejected on encode
        let non_zero = sample_dns_query(0x1234);
        assert_eq!(
            encode_doq_message(&non_zero),
            Err(DnsTransportError::NonZeroDoqMessageId(0x1234))
        );

        // Zeroing helper + encode + streaming fragmented decode + restore
        let mut q1 = sample_dns_query(0xABCD);
        let orig_id = zero_dns_message_id(&mut q1).unwrap();
        assert_eq!(orig_id, 0xABCD);
        let framed1 = encode_doq_message(&q1).unwrap();
        assert_eq!(u16::from_be_bytes([framed1[0], framed1[1]]) as usize, q1.len());

        let q2 = sample_dns_query(0x0000);
        let framed2 = encode_doq_message(&q2).unwrap();

        let mut parser = DoqStreamParser::new();
        // Feed 1 byte at a time across two back-to-back messages
        let mut combined = Vec::new();
        combined.extend_from_slice(&framed1);
        combined.extend_from_slice(&framed2);

        let mut decoded = Vec::new();
        for &b in &combined {
            parser.push(&[b]);
            while let Some(msg) = parser.next_message().unwrap() {
                decoded.push(msg);
            }
        }
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], q1);
        assert_eq!(decoded[1], q2);
        assert_eq!(parser.buffered_len(), 0);

        restore_dns_message_id(&mut decoded[0], orig_id).unwrap();
        assert_eq!(u16::from_be_bytes([decoded[0][0], decoded[0][1]]), 0xABCD);

        // Corrupt msg_id on wire must fail decode
        let mut bad_wire = framed2.clone();
        bad_wire[2] = 0x00;
        bad_wire[3] = 0x01;
        assert_eq!(
            decode_doq_message(&bad_wire),
            Err(DnsTransportError::NonZeroDoqMessageId(1))
        );
    }

    #[test]
    fn upstream_failover_circuit_breaker_and_recovery() {
        let mut resolver = UpstreamResolverState::new();
        resolver.add_server(UpstreamServer::new(
            1,
            "dns.adguard-dns.com",
            "/dns-query",
            DOQ_DEFAULT_PORT,
            UpstreamProtocol::DoQ,
            0,
        ));
        resolver.add_server(UpstreamServer::new(
            2,
            "cloudflare-dns.com",
            "/dns-query",
            DOH_DEFAULT_PORT,
            UpstreamProtocol::DoHPost,
            1,
        ));
        resolver.add_server(UpstreamServer::new(
            3,
            "dns.quad9.net",
            "/dns-query",
            DOH_DEFAULT_PORT,
            UpstreamProtocol::DoHGet,
            2,
        ));

        // Primary DoQ selected initially
        assert_eq!(resolver.select_upstream(1_000), Some(0));

        // 1 failure degrades server 0 -> fails over to healthy server 1
        resolver.record_failure(0, 1_100);
        assert_eq!(resolver.servers()[0].health, UpstreamHealth::Degraded);
        assert_eq!(resolver.select_upstream(1_200), Some(1));

        // 2 more failures open circuit breaker on server 0 (backoff 2000 ms -> until 3300)
        resolver.record_failure(0, 1_250);
        resolver.record_failure(0, 1_300);
        assert_eq!(resolver.servers()[0].health, UpstreamHealth::CircuitOpen);
        assert_eq!(resolver.failover_order(2_000), vec![1, 2]);

        // After backoff expires at 3_300, server 0 becomes half-open fallback candidate
        assert_eq!(resolver.failover_order(3_300), vec![1, 2, 0]);

        // Once server 0 succeeds again, it returns to Healthy and reclaims primary slot
        resolver.record_success(0, 8_000);
        assert_eq!(resolver.servers()[0].health, UpstreamHealth::Healthy);
        assert_eq!(resolver.select_upstream(3_400), Some(0));
    }
}
