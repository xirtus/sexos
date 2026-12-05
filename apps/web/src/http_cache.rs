// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope's HTTP cache: replies a site marks as reusable (`Cache-Control:
//! max-age`) are kept on disk and served again while fresh, so a revisit does not
//! download a site's scripts, style sheets and pictures again. YouTube's main script
//! alone is 10 MB; on the x17's Wi-Fi every visit fetched it again.
//!
//! Files `Kaleidoscope/http/<hash>` hold one reply each: the address (checked on
//! reading, so a hash collision is a miss), when it stops being fresh (civil time,
//! ms), the status, the header lines and the body. Only GETs of http(s) addresses that
//! carry a `max-age` (or `s-maxage`) and no `no-store`/`no-cache` are kept. Private
//! tabs keep nothing. There is no revalidation yet: a stale entry is a miss.
//!
//! Entries are replaced by removing the old file first (see sexfs #909: rewriting a
//! large file in place could lose it).

use alloc::string::String;
use alloc::vec::Vec;
use sex_app::{files, Window};

const DIR: &str = "Kaleidoscope/http";
const MAGIC: &[u8; 6] = b"SXHC1\n";
/// The biggest reply kept.
const ENTRY_MAX: usize = 24 << 20;
/// Disk the cache may use; past it the folder is emptied and starts again.
const TOTAL_MAX: u64 = 512 << 20;
/// Longest freshness honoured.
const FRESH_MAX_MS: u64 = 365 * 24 * 3600 * 1000;

#[derive(Default)]
pub struct HttpCache {
    /// Bytes on disk, once counted (the folder is listed on first use).
    bytes: Option<u64>,
    pub hits: u32,
    pub stored: u32,
}

fn now_ms() -> Option<u64> { sex_pdx::civil_time_ms().ok().filter(|&t| t > 1_600_000_000_000) }

fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() { h ^= b as u64; h = h.wrapping_mul(0x100_0000_01b3); }
    h
}

fn path_of(url: &str) -> String { alloc::format!("{DIR}/{:016x}", fnv(url)) }

/// How long a reply with these header lines stays fresh, if it may be kept at all.
pub fn freshness_ms(headers: &str) -> Option<u64> {
    let mut max_age: Option<u64> = None;
    let mut shared: Option<u64> = None;
    for line in headers.split("\r\n") {
        let Some((k, v)) = line.split_once(':') else { continue };
        let k = k.trim();
        if k.eq_ignore_ascii_case("vary") && v.trim() == "*" { return None; }
        if k.eq_ignore_ascii_case("pragma") && v.to_ascii_lowercase().contains("no-cache") { return None; }
        if !k.eq_ignore_ascii_case("cache-control") { continue; }
        for d in v.split(',') {
            let d = d.trim().to_ascii_lowercase();
            if d == "no-store" || d == "no-cache" { return None; }
            if let Some(n) = d.strip_prefix("max-age=") { max_age = n.trim_matches('"').parse().ok(); }
            if let Some(n) = d.strip_prefix("s-maxage=") { shared = n.trim_matches('"').parse().ok(); }
        }
    }
    // A browser cache is a private cache, so max-age wins over s-maxage.
    let secs = max_age.or(shared)?;
    (secs > 0).then(|| (secs * 1000).min(FRESH_MAX_MS))
}

impl HttpCache {
    /// A fresh kept reply for `url`: (final address, status, header lines, body).
    pub fn get(&mut self, window: &mut Window, url: &str) -> Option<(String, u16, String, Vec<u8>)> {
        if !url.starts_with("http") { return None; }
        let now = now_ms()?;
        let path = path_of(url);
        let size = files::size(window, path.as_bytes()).ok()?;
        if size < 24 || size > (ENTRY_MAX + 64 * 1024) as u64 { return None; }
        let mut buf = alloc::vec![0u8; size as usize];
        let n = files::read(window, path.as_bytes(), &mut buf).ok()?;
        buf.truncate(n);
        let entry = decode(&buf)?;
        if entry.asked != url { return None; }
        if now >= entry.until {
            let _ = files::remove(window, path.as_bytes());
            if let Some(b) = self.bytes.as_mut() { *b = b.saturating_sub(n as u64); }
            return None;
        }
        self.hits += 1;
        sex_pdx::serial_record!("[web.cache.hit] bytes={} url={}", entry.body.len(), url);
        Some((String::from(entry.url), entry.status, String::from(entry.headers), Vec::from(entry.body)))
    }

    /// Keeps a reply to a GET of `asked` (which landed at `url`) if its headers allow.
    pub fn put(&mut self, window: &mut Window, asked: &str, url: &str, status: u16, headers: &str, body: &[u8]) {
        if !asked.starts_with("http") || status != 200 || body.is_empty() || body.len() > ENTRY_MAX { return; }
        let Some(fresh) = freshness_ms(headers) else { return };
        let Some(now) = now_ms() else { return };
        if self.bytes.is_none() {
            let _ = files::mkdir(window, b"Kaleidoscope");
            let _ = files::mkdir(window, DIR.as_bytes());
            self.bytes = Some(files::list(window, DIR.as_bytes()).map(|l| l.iter().map(|e| e.size).sum()).unwrap_or(0));
        }
        let mut data = Vec::with_capacity(body.len() + headers.len() + url.len() + asked.len() + 32);
        data.extend_from_slice(MAGIC);
        data.extend_from_slice(&(now + fresh).to_le_bytes());
        data.extend_from_slice(&status.to_le_bytes());
        for s in [asked.as_bytes(), url.as_bytes(), headers.as_bytes()] {
            data.extend_from_slice(&(s.len() as u32).to_le_bytes());
            data.extend_from_slice(s);
        }
        data.extend_from_slice(body);
        let path = path_of(asked);
        let total = self.bytes.unwrap_or(0);
        if total + data.len() as u64 > TOTAL_MAX { self.clear(window); }
        let old = files::size(window, path.as_bytes()).unwrap_or(0);
        if old > 0 { let _ = files::remove(window, path.as_bytes()); }
        if files::write(window, path.as_bytes(), &data).is_err() { let _ = files::remove(window, path.as_bytes()); return; }
        self.bytes = Some(self.bytes.unwrap_or(0).saturating_sub(old) + data.len() as u64);
        self.stored += 1;
        sex_pdx::serial_record!("[web.cache.stored] bytes={} fresh_s={} url={}", body.len(), fresh / 1000, asked);
    }

    /// Forgets every kept reply (also what "forget site" and clearing data use).
    pub fn clear(&mut self, window: &mut Window) {
        if let Ok(list) = files::list(window, DIR.as_bytes()) {
            for e in list { if !e.dir { let _ = files::remove(window, alloc::format!("{DIR}/{}", String::from_utf8_lossy(&e.name)).as_bytes()); } }
        }
        self.bytes = Some(0);
    }
}

struct Entry<'a> { until: u64, status: u16, asked: &'a str, url: &'a str, headers: &'a str, body: &'a [u8] }

fn decode(b: &[u8]) -> Option<Entry<'_>> {
    let rest = b.strip_prefix(&MAGIC[..])?;
    let until = u64::from_le_bytes(rest.get(..8)?.try_into().ok()?);
    let status = u16::from_le_bytes(rest.get(8..10)?.try_into().ok()?);
    let mut at = 10;
    let asked = field(rest, &mut at)?;
    let url = field(rest, &mut at)?;
    let headers = field(rest, &mut at)?;
    Some(Entry { until, status, asked, url, headers, body: &rest[at..] })
}

fn field<'a>(rest: &'a [u8], at: &mut usize) -> Option<&'a str> {
    let n = u32::from_le_bytes(rest.get(*at..*at + 4)?.try_into().ok()?) as usize;
    let s = core::str::from_utf8(rest.get(*at + 4..*at + 4 + n)?).ok()?;
    *at += 4 + n;
    Some(s)
}
