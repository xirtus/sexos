// SPDX-License-Identifier: GPL-3.0-only
//! RFC 6265bis Cookie Jar with CHIPS `Partitioned` isolation and LRU eviction
//! (`#![no_std]` + `alloc`).
//!
//! Features:
//! - `Set-Cookie` parser & `Cookie` request header serializer.
//! - Attributes: `Domain`, `Path`, `Max-Age`, `Expires` (RFC 6265 §5.1.1 HTTP-date
//!   parser to Unix epoch seconds), `Secure`, `HttpOnly`, `SameSite::{Strict, Lax, None}`,
//!   and CHIPS `Partitioned`.
//! - RFC 6265bis security invariants:
//!   - `SameSite=None` strictly requires `Secure`.
//!   - `__Secure-` prefix requires `Secure` and a secure (`https`) origin.
//!   - `__Host-` prefix requires `Secure`, secure origin, no `Domain` attribute (host-only),
//!     and explicit `Path=/`.
//!   - `Partitioned` requires `Secure` and a secure origin, and isolates cookies by
//!     top-level site partition key.
//!   - Non-HTTP APIs (`document.cookie`) cannot read or overwrite `HttpOnly` cookies.
//!   - Non-secure origins cannot set `Secure` cookies or overwrite existing `Secure` cookies.
//! - Per-origin and global LRU eviction caps with expiry purging and telemetry.

use alloc::string::String;
use alloc::vec::Vec;

/// Default maximum cookies stored per origin/domain.
pub const DEFAULT_MAX_COOKIES_PER_ORIGIN: usize = 50;

/// Default maximum total cookies stored across the entire jar.
pub const DEFAULT_MAX_TOTAL_COOKIES: usize = 3000;

/// RFC 6265bis maximum cookie `name.len() + value.len()` size (4096 octets).
pub const DEFAULT_MAX_COOKIE_BYTES: usize = 4096;

/// `SameSite` attribute policy (RFC 6265bis §4.1.2.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    /// Sent only in first-party (same-site) contexts.
    Strict,
    /// Sent in same-site contexts and top-level safe cross-site navigations (default).
    Lax,
    /// Sent in all contexts; strictly requires `Secure`.
    None,
}

/// Request site relationship used when evaluating `SameSite` cookie eligibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSiteContext {
    /// Request is same-site with the target origin.
    SameSite,
    /// Cross-site top-level navigation using a safe HTTP method (e.g. `GET`).
    CrossSiteTopLevelSafe,
    /// Cross-site subresource, iframe, or unsafe method request.
    CrossSite,
}

/// Request metadata provided when storing (`Set-Cookie`) or querying (`Cookie`) cookies.
#[derive(Clone, Copy, Debug)]
pub struct RequestContext<'a> {
    /// Target request hostname (ASCII, e.g. `"api.example.com"`).
    pub host: &'a str,
    /// Target request URI path (e.g. `"/v1/items"`).
    pub path: &'a str,
    /// True if the request uses a secure transport (`https`).
    pub is_secure: bool,
    /// True for HTTP protocol headers; false for non-HTTP APIs like `document.cookie`.
    pub is_http_api: bool,
    /// Same-site classification of the request.
    pub same_site: SameSiteContext,
    /// Optional top-level site key for CHIPS `Partitioned` third-party cookie isolation.
    pub top_level_site: Option<&'a str>,
    /// Current wall-clock time in Unix epoch seconds.
    pub now_unix_secs: i64,
}

impl<'a> RequestContext<'a> {
    /// Convenience constructor for a same-site HTTPS HTTP request.
    pub const fn https(host: &'a str, path: &'a str, now_unix_secs: i64) -> Self {
        Self {
            host,
            path,
            is_secure: true,
            is_http_api: true,
            same_site: SameSiteContext::SameSite,
            top_level_site: None,
            now_unix_secs,
        }
    }

    /// Convenience constructor for a same-site cleartext HTTP request.
    pub const fn http(host: &'a str, path: &'a str, now_unix_secs: i64) -> Self {
        Self {
            host,
            path,
            is_secure: false,
            is_http_api: true,
            same_site: SameSiteContext::SameSite,
            top_level_site: None,
            now_unix_secs,
        }
    }
}

/// Eviction and size limits enforced by [`CookieJar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CookieJarLimits {
    pub max_cookies_per_origin: usize,
    pub max_total_cookies: usize,
    pub max_cookie_bytes: usize,
}

impl Default for CookieJarLimits {
    fn default() -> Self {
        Self {
            max_cookies_per_origin: DEFAULT_MAX_COOKIES_PER_ORIGIN,
            max_total_cookies: DEFAULT_MAX_TOTAL_COOKIES,
            max_cookie_bytes: DEFAULT_MAX_COOKIE_BYTES,
        }
    }
}

/// Telemetry counters tracked by [`CookieJar`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CookieJarStats {
    pub evicted_per_origin: u64,
    pub evicted_global: u64,
    pub expired_purged: u64,
}

/// Errors returned when parsing or validating a `Set-Cookie` header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieError {
    /// Header was empty, missing `'='`, had empty name, or contained illegal control characters.
    MalformedSyntax,
    /// `name.len() + value.len()` exceeded `max_cookie_bytes` (4096 bytes).
    TooLarge,
    /// `Domain` attribute did not domain-match the request host.
    DomainMismatch,
    /// `SameSite=None` was specified without the `Secure` attribute.
    SameSiteNoneRequiresSecure,
    /// `__Secure-` prefix invariant violated (requires `Secure` attribute and HTTPS origin).
    SecurePrefixViolation,
    /// `__Host-` prefix invariant violated (requires `Secure`, HTTPS origin, no `Domain`, `Path=/`).
    HostPrefixViolation,
    /// CHIPS `Partitioned` attribute requires `Secure` attribute and HTTPS origin.
    PartitionedRequiresSecure,
    /// Non-secure origin attempted to set a `Secure` cookie or overwrite an existing `Secure` cookie.
    InsecureOriginRejected,
    /// Non-HTTP API attempted to set or overwrite an `HttpOnly` cookie.
    HttpOnlyViolation,
}

/// Stored RFC 6265bis cookie entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Normalized lowercase domain without leading dot.
    pub domain: String,
    /// True if `Domain=` was omitted (cookie matches only exact `domain`).
    pub host_only: bool,
    /// Cookie path (always begins with `'/'`).
    pub path: String,
    /// Optional expiration timestamp in Unix epoch seconds (`None` = session cookie).
    pub expires_at: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// CHIPS partition key (`Some(top_level_site)` when `Partitioned` is set, `None` otherwise).
    pub partition_key: Option<String>,
    /// Monotonic sequence number at initial creation (tie-breaker for RFC 6265 §5.4 ordering).
    creation_seq: u64,
    /// Monotonic sequence number of most recent insert/update/read (for LRU eviction).
    last_access_seq: u64,
}

impl Cookie {
    /// Returns `true` if this cookie is expired at `now_unix_secs`.
    #[inline]
    pub fn is_expired(&self, now_unix_secs: i64) -> bool {
        matches!(self.expires_at, Some(exp) if exp <= now_unix_secs)
    }

    /// Returns `true` if this cookie has the CHIPS `Partitioned` attribute.
    #[inline]
    pub fn is_partitioned(&self) -> bool {
        self.partition_key.is_some()
    }
}

/// RFC 6265bis Cookie Jar with CHIPS partitioning and per-origin / global LRU eviction.
#[derive(Clone, Debug)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
    limits: CookieJarLimits,
    next_seq: u64,
    stats: CookieJarStats,
}

impl Default for CookieJar {
    fn default() -> Self {
        Self::new()
    }
}

impl CookieJar {
    /// Creates an empty cookie jar with default RFC 6265bis limits.
    pub fn new() -> Self {
        Self::with_limits(CookieJarLimits::default())
    }

    /// Creates an empty cookie jar with custom eviction & size limits.
    pub fn with_limits(limits: CookieJarLimits) -> Self {
        Self {
            cookies: Vec::new(),
            limits,
            next_seq: 1,
            stats: CookieJarStats::default(),
        }
    }

    /// Returns the number of cookies currently stored in the jar.
    #[inline]
    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    /// Returns `true` if no cookies are currently stored.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Returns current eviction and expiry telemetry counters.
    #[inline]
    pub fn stats(&self) -> CookieJarStats {
        self.stats
    }

    /// Returns a read-only slice of all currently stored cookies.
    #[inline]
    pub fn cookies(&self) -> &[Cookie] {
        &self.cookies
    }

    /// Removes all cookies that are expired at `now_unix_secs`, returning the number purged.
    pub fn purge_expired(&mut self, now_unix_secs: i64) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| !c.is_expired(now_unix_secs));
        let removed = before - self.cookies.len();
        self.stats.expired_purged = self.stats.expired_purged.saturating_add(removed as u64);
        removed
    }

    /// Removes all session cookies (cookies without `Max-Age` or `Expires`).
    pub fn clear_session_cookies(&mut self) {
        self.cookies.retain(|c| c.expires_at.is_some());
    }

    /// Removes all cookies from the jar.
    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    /// Parses a `Set-Cookie` header value and stores (or deletes, if expired) the cookie
    /// according to RFC 6265bis and CHIPS rules.
    ///
    /// Returns `Ok(true)` if a cookie was stored/updated, or `Ok(false)` if it was already
    /// expired (e.g. `Max-Age=0`) and deleted any matching entry.
    pub fn set_cookie(&mut self, header_value: &str, ctx: &RequestContext<'_>) -> Result<bool, CookieError> {
        let parsed = parse_set_cookie(header_value, ctx, self.limits.max_cookie_bytes)?;
        self.purge_expired(ctx.now_unix_secs);

        // RFC 6265bis §5.7 step 16: an insecure origin may not set a cookie that would
        // shadow a Secure cookie of the same name whose domain overlaps and whose path
        // the new cookie's path falls under (not just an exact `(domain, path)` match).
        if !ctx.is_secure
            && self.cookies.iter().any(|c| {
                c.secure
                    && c.name == parsed.name
                    && (domain_matches(&c.domain, &parsed.domain)
                        || domain_matches(&parsed.domain, &c.domain))
                    && path_matches(&parsed.path, &c.path)
            })
        {
            return Err(CookieError::InsecureOriginRejected);
        }

        // Locate any existing cookie with the same `(name, domain, path, partition_key)`.
        let existing_idx = self.cookies.iter().position(|c| {
            c.name == parsed.name
                && c.domain == parsed.domain
                && c.path == parsed.path
                && c.partition_key == parsed.partition_key
        });

        if let Some(idx) = existing_idx {
            let existing = &self.cookies[idx];
            // RFC 6265bis §5.6: non-HTTP APIs cannot overwrite HttpOnly cookies.
            if !ctx.is_http_api && existing.http_only {
                return Err(CookieError::HttpOnlyViolation);
            }
            // RFC 6265bis §5.6: non-secure origins cannot overwrite Secure cookies.
            if !ctx.is_secure && existing.secure {
                return Err(CookieError::InsecureOriginRejected);
            }
        }

        // If the cookie is already expired (e.g. Max-Age <= 0 or past Expires), remove any match.
        if parsed.is_expired(ctx.now_unix_secs) {
            if let Some(idx) = existing_idx {
                self.cookies.remove(idx);
            }
            return Ok(false);
        }

        let seq = self.alloc_seq();

        if let Some(idx) = existing_idx {
            let creation_seq = self.cookies[idx].creation_seq;
            let mut updated = parsed;
            updated.creation_seq = creation_seq;
            updated.last_access_seq = seq;
            self.cookies[idx] = updated;
            return Ok(true);
        }

        // Enforce per-origin LRU cap before inserting a brand-new cookie.
        if self.limits.max_cookies_per_origin == 0 || self.limits.max_total_cookies == 0 {
            return Ok(false);
        }
        while self.count_for_domain(&parsed.domain) >= self.limits.max_cookies_per_origin {
            if self.evict_lru_for_domain(&parsed.domain) {
                self.stats.evicted_per_origin = self.stats.evicted_per_origin.saturating_add(1);
            } else {
                break;
            }
        }

        // Enforce global LRU cap before inserting.
        while self.cookies.len() >= self.limits.max_total_cookies {
            if self.evict_lru_global() {
                self.stats.evicted_global = self.stats.evicted_global.saturating_add(1);
            } else {
                break;
            }
        }

        let mut cookie = parsed;
        cookie.creation_seq = seq;
        cookie.last_access_seq = seq;
        self.cookies.push(cookie);
        Ok(true)
    }

    /// Serializes the RFC 6265 `Cookie` request header value for `ctx`, updating LRU access
    /// timestamps on matched cookies.
    ///
    /// Returns `None` if no cookies match `ctx`.
    pub fn cookie_header(&mut self, ctx: &RequestContext<'_>) -> Option<String> {
        self.purge_expired(ctx.now_unix_secs);

        let req_host = normalize_host(ctx.host);
        let req_path = if ctx.path.is_empty() { "/" } else { ctx.path };
        let effective_partition = effective_partition_key(ctx, &req_host);

        let mut matched_indices: Vec<usize> = Vec::new();
        for (i, cookie) in self.cookies.iter().enumerate() {
            if cookie_matches(cookie, &req_host, req_path, ctx, &effective_partition) {
                matched_indices.push(i);
            }
        }

        if matched_indices.is_empty() {
            return None;
        }

        // RFC 6265 §5.4: longer path first; ties broken by earlier creation_seq first.
        matched_indices.sort_by(|&a, &b| {
            let ca = &self.cookies[a];
            let cb = &self.cookies[b];
            cb.path
                .len()
                .cmp(&ca.path.len())
                .then_with(|| ca.creation_seq.cmp(&cb.creation_seq))
        });

        let access_seq = self.alloc_seq();
        let mut out = String::new();
        for (pos, idx) in matched_indices.into_iter().enumerate() {
            let cookie = &mut self.cookies[idx];
            cookie.last_access_seq = access_seq;
            if pos > 0 {
                out.push_str("; ");
            }
            out.push_str(&cookie.name);
            out.push('=');
            out.push_str(&cookie.value);
        }
        Some(out)
    }

    fn count_for_domain(&self, domain: &str) -> usize {
        self.cookies.iter().filter(|c| c.domain == domain).count()
    }

    fn evict_lru_for_domain(&mut self, domain: &str) -> bool {
        let victim = self
            .cookies
            .iter()
            .enumerate()
            .filter(|(_, c)| c.domain == domain)
            .min_by_key(|(_, c)| c.last_access_seq)
            .map(|(i, _)| i);
        if let Some(idx) = victim {
            self.cookies.remove(idx);
            true
        } else {
            false
        }
    }

    fn evict_lru_global(&mut self) -> bool {
        let victim = self
            .cookies
            .iter()
            .enumerate()
            .min_by_key(|(_, c)| c.last_access_seq)
            .map(|(i, _)| i);
        if let Some(idx) = victim {
            self.cookies.remove(idx);
            true
        } else {
            false
        }
    }
}

// ============================================================================
// Set-Cookie Parser, Domain/Path Matching & RFC 6265 §5.1.1 Date Parser
// ============================================================================

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn effective_partition_key(ctx: &RequestContext<'_>, normalized_host: &str) -> String {
    match ctx.top_level_site {
        Some(site) => normalize_host(site),
        None => String::from(normalized_host),
    }
}

fn is_ip_literal(host: &str) -> bool {
    if host.contains(':') {
        return true;
    }
    let mut parts = 0usize;
    for part in host.split('.') {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        parts += 1;
    }
    parts == 4
}

/// RFC 6265 §5.1.3 domain matching (`req_host` and `cookie_domain` are already lowercase).
pub fn domain_matches(req_host: &str, cookie_domain: &str) -> bool {
    if req_host == cookie_domain {
        return true;
    }
    if is_ip_literal(req_host) || cookie_domain.is_empty() {
        return false;
    }
    if req_host.len() <= cookie_domain.len() + 1 {
        return false;
    }
    req_host.ends_with(cookie_domain)
        && req_host.as_bytes()[req_host.len() - cookie_domain.len() - 1] == b'.'
}

/// RFC 6265 §5.1.4 default path calculation from the request URI path.
pub fn default_path(request_path: &str) -> String {
    if !request_path.starts_with('/') {
        return String::from("/");
    }
    match request_path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(pos) => String::from(&request_path[..pos]),
    }
}

/// RFC 6265 §5.1.4 path matching.
pub fn path_matches(req_path: &str, cookie_path: &str) -> bool {
    if req_path == cookie_path {
        return true;
    }
    if req_path.starts_with(cookie_path) {
        if cookie_path.ends_with('/') {
            return true;
        }
        if req_path.as_bytes().get(cookie_path.len()) == Some(&b'/') {
            return true;
        }
    }
    false
}

fn has_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

fn cookie_matches(
    cookie: &Cookie,
    req_host: &str,
    req_path: &str,
    ctx: &RequestContext<'_>,
    effective_partition: &str,
) -> bool {
    if cookie.is_expired(ctx.now_unix_secs) {
        return false;
    }
    if cookie.secure && !ctx.is_secure {
        return false;
    }
    if cookie.http_only && !ctx.is_http_api {
        return false;
    }

    // Domain match
    if cookie.host_only {
        if req_host != cookie.domain {
            return false;
        }
    } else if !domain_matches(req_host, &cookie.domain) {
        return false;
    }

    // Path match
    if !path_matches(req_path, &cookie.path) {
        return false;
    }

    // CHIPS Partitioned isolation: partitioned cookies match ONLY within their top-level site.
    if let Some(ref pkey) = cookie.partition_key {
        if pkey != effective_partition {
            return false;
        }
    }

    // SameSite enforcement
    match cookie.same_site {
        SameSite::Strict => matches!(ctx.same_site, SameSiteContext::SameSite),
        SameSite::Lax => matches!(
            ctx.same_site,
            SameSiteContext::SameSite | SameSiteContext::CrossSiteTopLevelSafe
        ),
        SameSite::None => true,
    }
}

fn parse_set_cookie(
    header_value: &str,
    ctx: &RequestContext<'_>,
    max_cookie_bytes: usize,
) -> Result<Cookie, CookieError> {
    if header_value.is_empty() || has_control_chars(header_value) {
        return Err(CookieError::MalformedSyntax);
    }

    let mut parts = header_value.split(';');
    let name_value = parts.next().ok_or(CookieError::MalformedSyntax)?;
    let (raw_name, raw_value) = name_value
        .split_once('=')
        .ok_or(CookieError::MalformedSyntax)?;

    let name = raw_name.trim();
    let value = raw_value.trim();
    if name.is_empty() {
        return Err(CookieError::MalformedSyntax);
    }
    if name.len().saturating_add(value.len()) > max_cookie_bytes {
        return Err(CookieError::TooLarge);
    }

    let mut domain_attr: Option<String> = None;
    let mut path_attr: Option<String> = None;
    let mut max_age: Option<i64> = None;
    let mut expires: Option<i64> = None;
    let mut secure = false;
    let mut http_only = false;
    let mut same_site = SameSite::Lax; // RFC 6265bis default
    let mut partitioned = false;

    for raw_attr in parts {
        let attr = raw_attr.trim();
        if attr.is_empty() {
            continue;
        }
        let (attr_name, attr_val) = match attr.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (attr, None),
        };

        if attr_name.eq_ignore_ascii_case("Domain") {
            if let Some(v) = attr_val {
                let cleaned = v.trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
                if !cleaned.is_empty() {
                    domain_attr = Some(cleaned);
                }
            }
        } else if attr_name.eq_ignore_ascii_case("Path") {
            if let Some(v) = attr_val {
                if v.starts_with('/') {
                    path_attr = Some(String::from(v));
                }
            }
        } else if attr_name.eq_ignore_ascii_case("Max-Age") {
            if let Some(v) = attr_val {
                if let Some(secs) = parse_max_age(v) {
                    max_age = Some(secs);
                }
            }
        } else if attr_name.eq_ignore_ascii_case("Expires") {
            if let Some(v) = attr_val {
                if let Some(ts) = parse_http_date(v) {
                    expires = Some(ts);
                }
            }
        } else if attr_name.eq_ignore_ascii_case("Secure") {
            secure = true;
        } else if attr_name.eq_ignore_ascii_case("HttpOnly") {
            http_only = true;
        } else if attr_name.eq_ignore_ascii_case("SameSite") {
            if let Some(v) = attr_val {
                if v.eq_ignore_ascii_case("Strict") {
                    same_site = SameSite::Strict;
                } else if v.eq_ignore_ascii_case("Lax") {
                    same_site = SameSite::Lax;
                } else if v.eq_ignore_ascii_case("None") {
                    same_site = SameSite::None;
                }
            }
        } else if attr_name.eq_ignore_ascii_case("Partitioned") {
            partitioned = true;
        }
    }

    // RFC 6265bis: non-HTTP APIs cannot set HttpOnly cookies.
    if http_only && !ctx.is_http_api {
        return Err(CookieError::HttpOnlyViolation);
    }

    // RFC 6265bis: non-secure origins cannot set Secure cookies.
    if secure && !ctx.is_secure {
        return Err(CookieError::InsecureOriginRejected);
    }

    // RFC 6265bis: SameSite=None strictly requires Secure.
    if same_site == SameSite::None && !secure {
        return Err(CookieError::SameSiteNoneRequiresSecure);
    }

    // CHIPS: Partitioned strictly requires Secure + secure origin.
    if partitioned && (!secure || !ctx.is_secure) {
        return Err(CookieError::PartitionedRequiresSecure);
    }

    // RFC 6265bis §4.1.3: `__Secure-` prefix invariant.
    if name.starts_with("__Secure-") && (!secure || !ctx.is_secure) {
        return Err(CookieError::SecurePrefixViolation);
    }

    // RFC 6265bis §4.1.3: `__Host-` prefix invariant.
    if name.starts_with("__Host-") {
        let valid_host_prefix =
            secure && ctx.is_secure && domain_attr.is_none() && path_attr.as_deref() == Some("/");
        if !valid_host_prefix {
            return Err(CookieError::HostPrefixViolation);
        }
    }

    let req_host = normalize_host(ctx.host);
    if req_host.is_empty() {
        return Err(CookieError::DomainMismatch);
    }

    let (domain, host_only) = match domain_attr {
        // RFC 6265 §5.3 step 5: a public-suffix Domain (`com`, `co.uk`, `github.io`)
        // is only allowed when it is the request host itself, and then is host-only.
        Some(d) if crate::web_security_policy::is_public_suffix(&d) => {
            if d != req_host {
                return Err(CookieError::DomainMismatch);
            }
            (d, true)
        }
        Some(d) => {
            if !domain_matches(&req_host, &d) {
                return Err(CookieError::DomainMismatch);
            }
            (d, false)
        }
        None => (req_host.clone(), true),
    };

    let path = match path_attr {
        Some(p) => p,
        None => default_path(ctx.path),
    };

    // Max-Age takes precedence over Expires (RFC 6265 §5.3).
    let expires_at = if let Some(delta) = max_age {
        if delta <= 0 {
            Some(i64::MIN)
        } else {
            Some(ctx.now_unix_secs.saturating_add(delta))
        }
    } else {
        expires
    };

    let partition_key = if partitioned {
        Some(effective_partition_key(ctx, &req_host))
    } else {
        None
    };

    Ok(Cookie {
        name: String::from(name),
        value: String::from(value),
        domain,
        host_only,
        path,
        expires_at,
        secure,
        http_only,
        same_site,
        partition_key,
        creation_seq: 0,
        last_access_seq: 0,
    })
}

fn parse_max_age(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let start = if bytes[0] == b'-' { 1 } else { 0 };
    if start == bytes.len() || !bytes[start..].iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

/// Parses an RFC 6265 §5.1.1 HTTP-date (IMF-fixdate, RFC 850, or asctime) into Unix epoch seconds.
pub fn parse_http_date(input: &str) -> Option<i64> {
    let mut time: Option<(u32, u32, u32)> = None;
    let mut day_of_month: Option<u32> = None;
    let mut month: Option<u32> = None;
    let mut year: Option<i32> = None;

    // Tokenize on RFC 6265 §5.1.1 delimiters (whitespace, comma, hyphen, etc.).
    for token in input.split(|c: char| matches!(c, ' ' | '\t' | ',' | ';')) {
        if token.is_empty() {
            continue;
        }
        // Handle RFC 850 hyphenated dates like `06-Nov-94` by splitting on `-` if needed.
        for sub in token.split('-') {
            if sub.is_empty() {
                continue;
            }
            if time.is_none() {
                if let Some(hms) = parse_hms(sub) {
                    time = Some(hms);
                    continue;
                }
            }
            if month.is_none() {
                if let Some(m) = parse_month(sub) {
                    month = Some(m);
                    continue;
                }
            }
            if sub.bytes().all(|b| b.is_ascii_digit()) {
                if day_of_month.is_none() && (1..=2).contains(&sub.len()) {
                    if let Ok(d) = sub.parse::<u32>() {
                        day_of_month = Some(d);
                        continue;
                    }
                }
                if year.is_none() && (sub.len() == 2 || sub.len() == 4) {
                    if let Ok(mut y) = sub.parse::<i32>() {
                        if sub.len() == 2 {
                            y += if y >= 70 { 1900 } else { 2000 };
                        }
                        year = Some(y);
                        continue;
                    }
                }
            }
        }
    }

    let (hour, minute, second) = time?;
    let day = day_of_month?;
    let mon = month?;
    let yr = year?;

    if !(1..=31).contains(&day) || yr < 1601 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }

    let days = days_from_civil(yr as i64, mon, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add((hour as i64) * 3600)?
        .checked_add((minute as i64) * 60)?
        .checked_add(second as i64)?;
    Some(secs)
}

fn parse_hms(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split(':');
    let h = parts.next()?.parse::<u32>().ok()?;
    let m = parts.next()?.parse::<u32>().ok()?;
    let sec = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((h, m, sec))
}

fn parse_month(s: &str) -> Option<u32> {
    if s.len() < 3 {
        return None;
    }
    let prefix = &s[..3];
    if prefix.eq_ignore_ascii_case("jan") {
        Some(1)
    } else if prefix.eq_ignore_ascii_case("feb") {
        Some(2)
    } else if prefix.eq_ignore_ascii_case("mar") {
        Some(3)
    } else if prefix.eq_ignore_ascii_case("apr") {
        Some(4)
    } else if prefix.eq_ignore_ascii_case("may") {
        Some(5)
    } else if prefix.eq_ignore_ascii_case("jun") {
        Some(6)
    } else if prefix.eq_ignore_ascii_case("jul") {
        Some(7)
    } else if prefix.eq_ignore_ascii_case("aug") {
        Some(8)
    } else if prefix.eq_ignore_ascii_case("sep") {
        Some(9)
    } else if prefix.eq_ignore_ascii_case("oct") {
        Some(10)
    } else if prefix.eq_ignore_ascii_case("nov") {
        Some(11)
    } else if prefix.eq_ignore_ascii_case("dec") {
        Some(12)
    } else {
        None
    }
}

/// Howard Hinnant's civil-to-days algorithm: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_set_cookie_domain_path_sorting_and_httponly() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;
        let ctx = RequestContext::https("api.example.com", "/v1/users/list", now);

        // Host-only cookie with default path `/v1/users`.
        assert_eq!(jar.set_cookie("sid=abc123; HttpOnly; Secure", &ctx), Ok(true));
        // Domain-scoped cookie with shorter path `/`.
        assert_eq!(
            jar.set_cookie("theme=dark; Domain=example.com; Path=/", &ctx),
            Ok(true)
        );
        // Domain-scoped cookie with exact path `/v1/users/list`.
        assert_eq!(
            jar.set_cookie("scope=full; Domain=.example.com; Path=/v1/users/list", &ctx),
            Ok(true)
        );

        // RFC 6265 §5.4 order: longest path first (`/v1/users/list`, `/v1/users`, `/`).
        assert_eq!(
            jar.cookie_header(&ctx).as_deref(),
            Some("scope=full; sid=abc123; theme=dark")
        );

        // Sibling subdomain sees `theme` and `scope` (for matching path) but NOT host-only `sid`.
        let sibling = RequestContext::https("web.example.com", "/v1/users/list", now);
        assert_eq!(
            jar.cookie_header(&sibling).as_deref(),
            Some("scope=full; theme=dark")
        );

        // Non-HTTP API (e.g. document.cookie) cannot see or overwrite HttpOnly `sid`.
        let mut js_ctx = ctx;
        js_ctx.is_http_api = false;
        assert_eq!(
            jar.cookie_header(&js_ctx).as_deref(),
            Some("scope=full; theme=dark")
        );
        assert_eq!(
            jar.set_cookie("sid=hijacked; Path=/v1/users; Secure", &js_ctx),
            Err(CookieError::HttpOnlyViolation)
        );
    }

    #[test]
    fn enforces_samesite_and_requires_secure_for_samesite_none() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;
        let ctx = RequestContext::https("shop.example.com", "/", now);

        // SameSite=None without Secure MUST be rejected.
        assert_eq!(
            jar.set_cookie("trk=1; SameSite=None", &ctx),
            Err(CookieError::SameSiteNoneRequiresSecure)
        );

        // Valid Strict, Lax (default), and None+Secure cookies.
        assert_eq!(jar.set_cookie("s=1; SameSite=Strict; Secure", &ctx), Ok(true));
        assert_eq!(jar.set_cookie("l=2; Secure", &ctx), Ok(true));
        assert_eq!(jar.set_cookie("n=3; SameSite=None; Secure", &ctx), Ok(true));

        // Same-site request gets all three.
        assert_eq!(jar.cookie_header(&ctx).as_deref(), Some("s=1; l=2; n=3"));

        // Top-level safe cross-site navigation gets Lax + None, not Strict.
        let mut nav_ctx = ctx;
        nav_ctx.same_site = SameSiteContext::CrossSiteTopLevelSafe;
        assert_eq!(jar.cookie_header(&nav_ctx).as_deref(), Some("l=2; n=3"));

        // Cross-site subresource gets only None.
        let mut sub_ctx = ctx;
        sub_ctx.same_site = SameSiteContext::CrossSite;
        assert_eq!(jar.cookie_header(&sub_ctx).as_deref(), Some("n=3"));
    }

    #[test]
    fn enforces_host_and_secure_prefix_invariants() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;
        let https_ctx = RequestContext::https("app.example.com", "/dash", now);
        let http_ctx = RequestContext::http("app.example.com", "/dash", now);

        // `__Secure-` requires Secure attribute and HTTPS origin.
        assert_eq!(
            jar.set_cookie("__Secure-tok=1; Path=/", &https_ctx),
            Err(CookieError::SecurePrefixViolation)
        );
        assert_eq!(
            jar.set_cookie("__Secure-tok=1; Secure; Path=/", &http_ctx),
            Err(CookieError::InsecureOriginRejected)
        );
        assert_eq!(
            jar.set_cookie("__Secure-tok=1; Secure; Domain=example.com; Path=/", &https_ctx),
            Ok(true)
        );

        // `__Host-` requires Secure, HTTPS, NO Domain, and explicit Path=/.
        assert_eq!(
            jar.set_cookie("__Host-id=1; Secure; Domain=app.example.com; Path=/", &https_ctx),
            Err(CookieError::HostPrefixViolation)
        );
        assert_eq!(
            jar.set_cookie("__Host-id=1; Secure; Path=/dash", &https_ctx),
            Err(CookieError::HostPrefixViolation)
        );
        assert_eq!(
            jar.set_cookie("__Host-id=1; Secure", &https_ctx),
            Err(CookieError::HostPrefixViolation)
        );
        assert_eq!(
            jar.set_cookie("__Host-id=1; Secure; Path=/", &https_ctx),
            Ok(true)
        );

        // Domain mismatch rejection.
        assert_eq!(
            jar.set_cookie("evil=1; Domain=other.com", &https_ctx),
            Err(CookieError::DomainMismatch)
        );
    }

    #[test]
    fn chips_partitioned_cookies_isolate_by_top_level_site() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;

        let mut embed_in_a = RequestContext::https("embed.cdn.net", "/", now);
        embed_in_a.same_site = SameSiteContext::CrossSite;
        embed_in_a.top_level_site = Some("site-a.example");

        // Partitioned without Secure is rejected.
        assert_eq!(
            jar.set_cookie("p=1; Partitioned", &embed_in_a),
            Err(CookieError::PartitionedRequiresSecure)
        );

        // Set partitioned cookie under site-a.example.
        assert_eq!(
            jar.set_cookie("p=fromA; Secure; SameSite=None; Partitioned; Path=/", &embed_in_a),
            Ok(true)
        );

        // Same embed on site-a.example receives `p=fromA`.
        assert_eq!(jar.cookie_header(&embed_in_a).as_deref(), Some("p=fromA"));

        // Same embed on site-b.example MUST NOT receive site-a's partitioned cookie!
        let mut embed_in_b = embed_in_a;
        embed_in_b.top_level_site = Some("site-b.example");
        assert_eq!(jar.cookie_header(&embed_in_b), None);

        // Setting `p=fromB` under site-b.example creates an independent partitioned cookie.
        assert_eq!(
            jar.set_cookie("p=fromB; Secure; SameSite=None; Partitioned; Path=/", &embed_in_b),
            Ok(true)
        );
        assert_eq!(jar.cookie_header(&embed_in_a).as_deref(), Some("p=fromA"));
        assert_eq!(jar.cookie_header(&embed_in_b).as_deref(), Some("p=fromB"));
        assert_eq!(jar.len(), 2);
    }

    #[test]
    fn expiry_max_age_http_date_and_lru_eviction_caps() {
        // Verify RFC 6265 §5.1.1 HTTP-date parser against known Unix timestamps.
        assert_eq!(
            parse_http_date("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(0)
        );
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            parse_http_date("Wednesday, 06-Nov-94 08:49:37 GMT"),
            Some(784_111_777)
        );

        // Max-Age precedence over Expires, plus expiry & deletion via Max-Age=0.
        let mut jar = CookieJar::with_limits(CookieJarLimits {
            max_cookies_per_origin: 2,
            max_total_cookies: 3,
            max_cookie_bytes: 4096,
        });
        let t0 = 1_700_000_000i64;
        let ctx_a = RequestContext::https("a.example", "/", t0);

        assert_eq!(
            jar.set_cookie("c1=1; Max-Age=60; Expires=Thu, 01 Jan 1970 00:00:00 GMT", &ctx_a),
            Ok(true)
        );
        assert_eq!(jar.set_cookie("c2=2; Max-Age=300", &ctx_a), Ok(true));

        // Touch `c1` via `cookie_header`? Both c1 and c2 are touched, so let's instead
        // update `c1` so `c2` becomes the LRU entry for `a.example`.
        assert_eq!(jar.set_cookie("c1=1b; Max-Age=60", &ctx_a), Ok(true));
        // Inserting `c3` exceeds `max_cookies_per_origin = 2` -> evicts LRU `c2`!
        assert_eq!(jar.set_cookie("c3=3; Max-Age=300", &ctx_a), Ok(true));
        assert_eq!(jar.stats().evicted_per_origin, 1);
        assert_eq!(jar.cookie_header(&ctx_a).as_deref(), Some("c1=1b; c3=3"));

        // Global LRU eviction across origins (`max_total_cookies = 3`).
        let ctx_b = RequestContext::https("b.example", "/", t0);
        assert_eq!(jar.set_cookie("b1=1; Max-Age=300", &ctx_b), Ok(true));
        assert_eq!(jar.len(), 3);
        // Reading `a.example` refreshes `c1` and `c3` LRU timestamps so `b1` is now globally LRU.
        assert_eq!(jar.cookie_header(&ctx_a).as_deref(), Some("c1=1b; c3=3"));
        let ctx_c = RequestContext::https("c.example", "/", t0);
        assert_eq!(jar.set_cookie("g1=1; Max-Age=300", &ctx_c), Ok(true));
        assert_eq!(jar.len(), 3);
        assert_eq!(jar.stats().evicted_global, 1);
        assert_eq!(jar.cookie_header(&ctx_b), None);

        // Advance time past c1's 60s Max-Age -> c1 expires and is purged.
        let ctx_a_later = RequestContext::https("a.example", "/", t0 + 120);
        assert_eq!(jar.cookie_header(&ctx_a_later).as_deref(), Some("c3=3"));
        assert_eq!(jar.stats().expired_purged, 1);

        // Max-Age=0 deletes c3 immediately.
        assert_eq!(jar.set_cookie("c3=gone; Max-Age=0", &ctx_a_later), Ok(false));
        assert_eq!(jar.cookie_header(&ctx_a_later), None);
    }

    #[test]
    fn public_suffix_domain_attribute_is_rejected_unless_it_is_the_host() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;
        let ctx = RequestContext::https("evil.com", "/", now);
        assert_eq!(jar.set_cookie("x=1; Domain=com", &ctx), Err(CookieError::DomainMismatch));
        let gh = RequestContext::https("alice.github.io", "/", now);
        assert_eq!(jar.set_cookie("x=1; Domain=github.io", &gh), Err(CookieError::DomainMismatch));
        let uk = RequestContext::https("shop.example.co.uk", "/", now);
        assert_eq!(jar.set_cookie("x=1; Domain=co.uk", &uk), Err(CookieError::DomainMismatch));
        assert_eq!(jar.set_cookie("x=1; Domain=example.co.uk", &uk), Ok(true));
        // A public-suffix Domain equal to the host becomes host-only.
        let suffix_host = RequestContext::https("github.io", "/", now);
        assert_eq!(jar.set_cookie("y=1; Domain=github.io", &suffix_host), Ok(true));
        assert!(jar.cookies().iter().any(|c| c.name == "y" && c.host_only));
        assert_eq!(jar.cookie_header(&gh), None);
    }

    #[test]
    fn insecure_write_cannot_shadow_a_secure_cookie_on_a_sub_path() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000i64;
        let secure = RequestContext::https("example.com", "/", now);
        assert_eq!(jar.set_cookie("sid=good; Secure; Path=/", &secure), Ok(true));
        let insecure = RequestContext::http("example.com", "/app/page", now);
        // Different path and domain attribute: still overlaps the Secure cookie.
        assert_eq!(
            jar.set_cookie("sid=evil; Path=/app", &insecure),
            Err(CookieError::InsecureOriginRejected)
        );
        assert_eq!(
            jar.set_cookie("sid=evil; Domain=example.com; Path=/app", &insecure),
            Err(CookieError::InsecureOriginRejected)
        );
        let sub = RequestContext::http("www.example.com", "/", now);
        assert_eq!(jar.set_cookie("sid=evil; Path=/", &sub), Err(CookieError::InsecureOriginRejected));
        // Other names are unaffected.
        assert_eq!(jar.set_cookie("theme=dark; Path=/app", &insecure), Ok(true));
    }
}
