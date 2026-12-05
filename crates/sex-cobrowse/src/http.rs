// SPDX-License-Identifier: GPL-3.0-only
//! Just enough HTTP/1.1 for a loopback MCP server: requests with a `Content-Length`
//! body (no chunked uploads), and complete replies.
use alloc::string::String;
use alloc::vec::Vec;

/// The most a request head may take.
pub const HEAD_MAX: usize = 16 * 1024;
/// The most a request body may take (tool arguments are small).
pub const BODY_MAX: usize = 1 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The path without its query.
    pub path: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    /// The bearer token from `Authorization`, if one was sent.
    pub fn bearer(&self) -> Option<&str> {
        let v = self.header("authorization")?.trim();
        let (scheme, token) = v.split_once(' ')?;
        scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
    }
    /// The connection should close after this reply.
    pub fn wants_close(&self) -> bool {
        self.header("connection").is_some_and(|c| c.split(',').any(|t| t.trim().eq_ignore_ascii_case("close")))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parse {
    /// Not all of the request has come yet.
    More,
    /// A request, and how many bytes of the buffer it took.
    Done(Request, usize),
    /// Unreadable: answer this status and close.
    Bad(u16),
}

/// Reads one request from the start of `buf`.
pub fn parse(buf: &[u8]) -> Parse {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > HEAD_MAX { Parse::Bad(431) } else { Parse::More };
    };
    if end > HEAD_MAX { return Parse::Bad(431); }
    let Ok(head) = core::str::from_utf8(&buf[..end]) else { return Parse::Bad(400) };
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next()) else { return Parse::Bad(400) };
    if !version.starts_with("HTTP/1.") || method.is_empty() { return Parse::Bad(400); }
    let mut headers = Vec::new();
    for l in lines {
        let Some((n, v)) = l.split_once(':') else { return Parse::Bad(400) };
        headers.push((n.trim().to_ascii_lowercase(), String::from(v.trim())));
    }
    let mut req = Request { method: String::from(method), path: String::from(target.split('?').next().unwrap_or("")), headers, body: Vec::new() };
    if req.header("transfer-encoding").is_some() { return Parse::Bad(411); }
    let len = match req.header("content-length") {
        None => 0,
        Some(v) => match v.parse::<usize>() { Ok(n) => n, Err(_) => return Parse::Bad(400) },
    };
    if len > BODY_MAX { return Parse::Bad(413); }
    let start = end + 4;
    if buf.len() < start + len { return Parse::More; }
    req.body = buf[start..start + len].to_vec();
    Parse::Done(req, start + len)
}

pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK", 202 => "Accepted", 204 => "No Content", 400 => "Bad Request", 401 => "Unauthorized",
        403 => "Forbidden", 404 => "Not Found", 405 => "Method Not Allowed", 409 => "Conflict", 411 => "Length Required",
        413 => "Content Too Large", 415 => "Unsupported Media Type", 431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

/// A complete reply.
pub fn response(status: u16, content_type: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = alloc::format!("HTTP/1.1 {} {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n", status, reason(status), body.len()).into_bytes();
    if !content_type.is_empty() { out.extend_from_slice(alloc::format!("Content-Type: {content_type}\r\n").as_bytes()); }
    for (n, v) in extra { out.extend_from_slice(alloc::format!("{n}: {v}\r\n").as_bytes()); }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(body);
    out
}

/// An `Origin` a page on this machine could have, or none at all (a program, not a
/// page). Anything else is refused, so a web page can't reach the server through
/// the browser itself (DNS rebinding), as the MCP transport asks.
pub fn origin_ok(origin: Option<&str>) -> bool {
    let Some(o) = origin else { return true };
    let host = o.strip_prefix("http://").or_else(|| o.strip_prefix("https://")).unwrap_or("");
    let host = if host.starts_with('[') { host.split(']').next().map(|h| &h[1..]).unwrap_or("") } else { host.split(':').next().unwrap_or("") };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_a_post_in_pieces() {
        let raw = b"POST /mcp?x=1 HTTP/1.1\r\nHost: 127.0.0.1:9223\r\nContent-Length: 2\r\nAuthorization: Bearer abc\r\n\r\n{}GET";
        assert_eq!(parse(&raw[..20]), Parse::More);
        assert_eq!(parse(&raw[..raw.len() - 4]), Parse::More);
        let Parse::Done(r, used) = parse(raw) else { panic!() };
        assert_eq!((r.method.as_str(), r.path.as_str(), r.body.as_slice(), used), ("POST", "/mcp", &b"{}"[..], raw.len() - 3));
        assert_eq!(r.bearer(), Some("abc"));
        assert!(!r.wants_close());
    }
    #[test]
    fn refuses_what_it_cannot_read() {
        assert_eq!(parse(b"nonsense\r\n\r\n"), Parse::Bad(400));
        assert_eq!(parse(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"), Parse::Bad(411));
        assert_eq!(parse(b"POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"), Parse::Bad(413));
        let mut big = alloc::vec![b'a'; HEAD_MAX + 1];
        big.extend_from_slice(b"\r\n");
        assert_eq!(parse(&big), Parse::Bad(431));
    }
    #[test]
    fn only_local_origins() {
        assert!(origin_ok(None));
        assert!(origin_ok(Some("http://localhost:5173")));
        assert!(origin_ok(Some("http://127.0.0.1")));
        assert!(origin_ok(Some("http://[::1]:80")));
        assert!(!origin_ok(Some("https://evil.example")));
        assert!(!origin_ok(Some("http://127.0.0.1.evil.example")));
        assert!(!origin_ok(Some("null")));
    }
    #[test]
    fn writes_a_reply() {
        let r = response(200, "application/json", &[("Mcp-Session-Id", "s1")], b"{}");
        let t = core::str::from_utf8(&r).unwrap();
        assert!(t.starts_with("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n"));
        assert!(t.contains("Mcp-Session-Id: s1\r\n") && t.ends_with("\r\n\r\n{}"));
    }
}
