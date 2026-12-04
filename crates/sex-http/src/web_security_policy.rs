// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope Web Security Policy Engine (`#![no_std]` + `alloc`).
//!
//! Pure, zero-dependency implementation of the core W3C / WHATWG web security
//! invariants required by a modern browser networking & document layer:
//! - **CORS Engine** ([`CorsPolicy`], [`CorsRequest`], [`CorsDecision`], [`CorsPreflightCache`])
//!   including strict rejection of `Access-Control-Allow-Origin: *` when `credentials == Include`.
//! - **Content Security Policy Level 3** ([`CspPolicy`], [`CspDirective`], [`CspSource`],
//!   [`CspViolationReport`]) with `default-src` fallback, nonces, hashes, `'strict-dynamic'`,
//!   `frame-ancestors`, `upgrade-insecure-requests`, and JSON violation reporting.
//! - **Cross-Origin Isolation** ([`CoopPolicy`], [`CoepPolicy`], [`CorpPolicy`],
//!   [`is_cross_origin_isolated`], [`check_corp`]) unlocking `SharedArrayBuffer`.
//! - **CHIPS Partitioned SameSite Cookies** ([`PartitionedCookieJar`], [`SameSite`])
//!   enforcing `SameSite=None` + `Secure`, `Partitioned` + `Secure`, and `(top_level_site, domain)`
//!   partitioning.
//! - **Referrer-Policy** ([`ReferrerPolicy`], [`compute_referrer`]) with default
//!   `strict-origin-when-cross-origin` and `https` -> `http` downgrade stripping.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

// ============================================================================
// 0. URL, Origin & Schemeful-Site Primitives
// ============================================================================

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Parsed URL representation sufficient for web security policy evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    /// Parse an absolute URL (`scheme://host[:port][/path][?query][#fragment]`).
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let scheme_end = trimmed.find("://")?;
        if scheme_end == 0 {
            return None;
        }
        let scheme_raw = &trimmed[..scheme_end];
        if !scheme_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let scheme = scheme_raw.to_ascii_lowercase();
        let rest = &trimmed[scheme_end + 3..];

        let (before_frag, fragment) = match rest.find('#') {
            Some(i) => (&rest[..i], Some(rest[i + 1..].to_string())),
            None => (rest, None),
        };
        let (before_query, query) = match before_frag.find('?') {
            Some(i) => (&before_frag[..i], Some(before_frag[i + 1..].to_string())),
            None => (before_frag, None),
        };
        let (authority_raw, path) = match before_query.find('/') {
            Some(i) => (&before_query[..i], before_query[i..].to_string()),
            None => (before_query, String::from("/")),
        };

        let host_port = match authority_raw.rfind('@') {
            Some(i) => &authority_raw[i + 1..],
            None => authority_raw,
        };
        if host_port.is_empty() {
            return None;
        }
        let (host, port) = parse_host_port(host_port)?;
        if host.is_empty() {
            return None;
        }

        Some(Self { scheme, host, port, path, query, fragment })
    }

    pub fn effective_port(&self) -> Option<u16> {
        self.port.or_else(|| default_port_for_scheme(&self.scheme))
    }

    pub fn origin(&self) -> Origin {
        Origin::Tuple {
            scheme: self.scheme.clone(),
            host: self.host.clone(),
            port: self.effective_port(),
        }
    }

    pub fn is_potentially_trustworthy(&self) -> bool {
        self.scheme == "https" || self.scheme == "wss" || is_loopback_host(&self.host)
    }

    pub fn without_fragment(&self) -> String {
        let mut out = format!("{}://{}", self.scheme, self.host);
        if let Some(p) = self.port {
            if Some(p) != default_port_for_scheme(&self.scheme) {
                out.push(':');
                out.push_str(&p.to_string());
            }
        }
        out.push_str(&self.path);
        if let Some(ref q) = self.query {
            out.push('?');
            out.push_str(q);
        }
        out
    }

    pub fn origin_with_slash(&self) -> String {
        let mut s = self.origin().serialize();
        s.push('/');
        s
    }
}

fn parse_host_port(input: &str) -> Option<(String, Option<u16>)> {
    if input.starts_with('[') {
        let close = input.find(']')?;
        let host = input[..=close].to_ascii_lowercase();
        let after = &input[close + 1..];
        if after.is_empty() {
            Some((host, None))
        } else if let Some(ps) = after.strip_prefix(':') {
            Some((host, Some(ps.parse::<u16>().ok()?)))
        } else {
            None
        }
    } else if let Some(colon) = input.rfind(':') {
        let host = input[..colon].to_ascii_lowercase();
        let port = input[colon + 1..].parse::<u16>().ok()?;
        Some((host, Some(port)))
    } else {
        Some((input.to_ascii_lowercase(), None))
    }
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "localhost" || h.ends_with(".localhost") || h == "127.0.0.1" || h == "[::1]"
}

fn is_ip_literal(host: &str) -> bool {
    if host.starts_with('[') && host.ends_with(']') {
        return true;
    }
    let mut parts = 0usize;
    for seg in host.split('.') {
        if seg.is_empty() || seg.parse::<u8>().is_err() {
            return false;
        }
        parts += 1;
    }
    parts == 4
}

/// Compute the registrable domain (eTLD+1) for `host` from the Mozilla Public
/// Suffix List (the `psl` crate, ICANN and private sections), so `alice.github.io`
/// and `bob.github.io` are different sites. A host that is itself a public suffix
/// (or has no dot, or is an IP literal) is its own site.
pub fn registrable_domain(host: &str) -> String {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if is_ip_literal(&h) || !h.contains('.') {
        return h;
    }
    match psl::domain_str(&h) {
        Some(d) => d.to_string(),
        None => h,
    }
}

/// True if `domain` (lowercase, no leading dot) is a public suffix such as `com`,
/// `co.uk` or `github.io`, so a cookie must not be scoped to it (RFC 6265 §5.3 step 5).
pub fn is_public_suffix(domain: &str) -> bool {
    let d = domain.trim_end_matches('.');
    !d.is_empty() && !is_ip_literal(d) && psl::suffix_str(d) == Some(d)
}

/// Web security Origin (RFC 6454 / WHATWG HTML).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Opaque,
    Tuple { scheme: String, host: String, port: Option<u16> },
}

impl Origin {
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim();
        if s.eq_ignore_ascii_case("null") {
            return Some(Origin::Opaque);
        }
        Some(ParsedUrl::parse(s)?.origin())
    }

    pub fn tuple(scheme: &str, host: &str, port: Option<u16>) -> Self {
        let sc = scheme.to_ascii_lowercase();
        let eff = port.or_else(|| default_port_for_scheme(&sc));
        Origin::Tuple { scheme: sc, host: host.to_ascii_lowercase(), port: eff }
    }

    pub fn serialize(&self) -> String {
        match self {
            Origin::Opaque => String::from("null"),
            Origin::Tuple { scheme, host, port } => {
                let def = default_port_for_scheme(scheme);
                match port {
                    Some(p) if Some(*p) != def => format!("{}://{}:{}", scheme, host, p),
                    _ => format!("{}://{}", scheme, host),
                }
            }
        }
    }

    pub fn is_same_origin(&self, other: &Origin) -> bool {
        match (self, other) {
            (
                Origin::Tuple { scheme: s1, host: h1, port: p1 },
                Origin::Tuple { scheme: s2, host: h2, port: p2 },
            ) => {
                let ep1 = p1.or_else(|| default_port_for_scheme(s1));
                let ep2 = p2.or_else(|| default_port_for_scheme(s2));
                s1 == s2 && h1 == h2 && ep1 == ep2
            }
            _ => false,
        }
    }

    pub fn is_same_site(&self, other: &Origin) -> bool {
        match (self, other) {
            (
                Origin::Tuple { scheme: s1, host: h1, .. },
                Origin::Tuple { scheme: s2, host: h2, .. },
            ) => s1 == s2 && registrable_domain(h1) == registrable_domain(h2),
            _ => false,
        }
    }

    pub fn schemeful_site(&self) -> Option<String> {
        match self {
            Origin::Opaque => None,
            Origin::Tuple { scheme, host, .. } => {
                Some(format!("{}://{}", scheme, registrable_domain(host)))
            }
        }
    }

    pub fn is_potentially_trustworthy(&self) -> bool {
        match self {
            Origin::Opaque => false,
            Origin::Tuple { scheme, host, .. } => {
                scheme == "https" || scheme == "wss" || is_loopback_host(host)
            }
        }
    }
}

// ============================================================================
// 1. CORS Engine (WHATWG Fetch Standard §4.9)
// ============================================================================

/// Fetch `Request.credentials` mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorsCredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

/// Outgoing request descriptor for CORS evaluation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorsRequest {
    pub origin: Origin,
    pub target_url: ParsedUrl,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub credentials: CorsCredentialsMode,
}

impl CorsRequest {
    /// Returns `true` for CORS-safelisted methods (`GET`, `HEAD`, `POST`).
    pub fn is_safelisted_method(method: &str) -> bool {
        let m = method.trim();
        m.eq_ignore_ascii_case("GET")
            || m.eq_ignore_ascii_case("HEAD")
            || m.eq_ignore_ascii_case("POST")
    }

    /// Returns `true` for CORS-safelisted request headers (Fetch §2.2.2).
    pub fn is_safelisted_header(name: &str, value: &str) -> bool {
        let n = name.trim().to_ascii_lowercase();
        let v = value.trim();
        if v.len() > 128 {
            return false;
        }
        let has_unsafe = |s: &str| {
            s.bytes().any(|b| {
                (b < 0x20 && b != 0x09)
                    || b == 0x7F
                    || matches!(
                        b,
                        b'"' | b'(' | b')' | b':' | b'<' | b'>' | b'?' | b'@' | b'[' | b'\\'
                            | b']' | b'{' | b'}'
                    )
            })
        };
        match n.as_str() {
            "accept" => !has_unsafe(v),
            "accept-language" | "content-language" => v.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b' ' | b'*' | b',' | b'-' | b'.' | b';' | b'=')
            }),
            "content-type" => {
                if has_unsafe(v) {
                    return false;
                }
                let essence = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                matches!(
                    essence.as_str(),
                    "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
                )
            }
            "range" => {
                if let Some(rest) = v.strip_prefix("bytes=") {
                    if !rest.contains(',') {
                        if let Some((start, end)) = rest.split_once('-') {
                            return !start.is_empty()
                                && start.bytes().all(|b| b.is_ascii_digit())
                                && end.bytes().all(|b| b.is_ascii_digit());
                        }
                    }
                }
                false
            }
            _ => false,
        }
    }

    pub fn is_cross_origin(&self) -> bool {
        !self.origin.is_same_origin(&self.target_url.origin())
    }

    pub fn non_safelisted_header_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .headers
            .iter()
            .filter(|(k, v)| !Self::is_safelisted_header(k, v))
            .map(|(k, _)| k.trim().to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn requires_preflight(&self) -> bool {
        self.is_cross_origin()
            && (!Self::is_safelisted_method(&self.method)
                || !self.non_safelisted_header_names().is_empty())
    }

    pub fn build_preflight_headers(&self) -> Vec<(String, String)> {
        let mut hdrs = vec![
            (String::from("Origin"), self.origin.serialize()),
            (String::from("Access-Control-Request-Method"), self.method.trim().to_ascii_uppercase()),
        ];
        let req_headers = self.non_safelisted_header_names();
        if !req_headers.is_empty() {
            hdrs.push((String::from("Access-Control-Request-Headers"), req_headers.join(", ")));
        }
        hdrs
    }
}

/// Reason a CORS check was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorsRejectionReason {
    MissingAllowOrigin,
    /// Fetch spec invariant: `Access-Control-Allow-Origin: *` MUST be rejected
    /// when `credentials == Include`.
    WildcardOriginWithCredentials,
    OriginMismatch { expected: String, allowed: String },
    CredentialsNotAllowed,
    MethodNotAllowed(String),
    HeaderNotAllowed(String),
}

/// Result of evaluating a CORS policy against a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CorsDecision {
    Allowed { exposed_headers: Vec<String>, credentials_included: bool },
    PreflightRequired { request_method: String, request_headers: Vec<String> },
    Rejected(CorsRejectionReason),
}

/// Maximum `Access-Control-Max-Age` cap (7200s / 2 hours).
pub const CORS_MAX_PREFLIGHT_CACHE_SECS: u64 = 7200;

/// Parsed server CORS response policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CorsPolicy {
    pub allow_origin: Option<String>,
    pub allow_credentials: bool,
    pub allow_methods: Vec<String>,
    pub allow_headers: Vec<String>,
    pub expose_headers: Vec<String>,
    pub max_age_secs: Option<u64>,
}

impl CorsPolicy {
    /// Parse CORS headers from an HTTP response header list.
    pub fn from_headers(headers: &[(&str, &str)]) -> Self {
        let mut policy = Self::default();
        for &(name, value) in headers {
            let v = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "access-control-allow-origin" => policy.allow_origin = Some(v.to_string()),
                "access-control-allow-credentials" => policy.allow_credentials = v == "true",
                "access-control-allow-methods" => {
                    for t in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        policy.allow_methods.push(t.to_string());
                    }
                }
                "access-control-allow-headers" => {
                    for t in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        policy.allow_headers.push(t.to_ascii_lowercase());
                    }
                }
                "access-control-expose-headers" => {
                    for t in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        policy.expose_headers.push(t.to_ascii_lowercase());
                    }
                }
                "access-control-max-age" => {
                    policy.max_age_secs = Some(
                        v.parse::<u64>()
                            .map(|s| s.min(CORS_MAX_PREFLIGHT_CACHE_SECS))
                            .unwrap_or(0),
                    );
                }
                _ => {}
            }
        }
        policy
    }

    fn check_origin_and_credentials(&self, req: &CorsRequest) -> Result<(), CorsRejectionReason> {
        let allow_origin = match &self.allow_origin {
            Some(o) if !o.is_empty() => o.as_str(),
            _ => return Err(CorsRejectionReason::MissingAllowOrigin),
        };
        let creds = req.credentials == CorsCredentialsMode::Include;
        if allow_origin == "*" {
            return if creds {
                Err(CorsRejectionReason::WildcardOriginWithCredentials)
            } else {
                Ok(())
            };
        }
        let req_origin = req.origin.serialize();
        if allow_origin != req_origin {
            return Err(CorsRejectionReason::OriginMismatch {
                expected: req_origin,
                allowed: allow_origin.to_string(),
            });
        }
        if creds && !self.allow_credentials {
            return Err(CorsRejectionReason::CredentialsNotAllowed);
        }
        Ok(())
    }

    /// Evaluate CORS response headers for an actual (non-preflight) response.
    pub fn evaluate_actual(&self, req: &CorsRequest) -> CorsDecision {
        if !req.is_cross_origin() {
            return CorsDecision::Allowed {
                exposed_headers: self.expose_headers.clone(),
                credentials_included: req.credentials != CorsCredentialsMode::Omit,
            };
        }
        if let Err(reason) = self.check_origin_and_credentials(req) {
            return CorsDecision::Rejected(reason);
        }
        let creds = req.credentials == CorsCredentialsMode::Include;
        let exposed = if creds {
            self.expose_headers.iter().filter(|h| h.as_str() != "*").cloned().collect()
        } else {
            self.expose_headers.clone()
        };
        CorsDecision::Allowed { exposed_headers: exposed, credentials_included: creds }
    }

    /// Evaluate CORS response headers returned by an `OPTIONS` preflight.
    pub fn evaluate_preflight(&self, req: &CorsRequest) -> CorsDecision {
        if !req.is_cross_origin() {
            return CorsDecision::Allowed {
                exposed_headers: Vec::new(),
                credentials_included: req.credentials != CorsCredentialsMode::Omit,
            };
        }
        if let Err(reason) = self.check_origin_and_credentials(req) {
            return CorsDecision::Rejected(reason);
        }
        let creds = req.credentials == CorsCredentialsMode::Include;
        let method_upper = req.method.trim().to_ascii_uppercase();
        if !CorsRequest::is_safelisted_method(&method_upper) {
            let wildcard_ok = !creds && self.allow_methods.iter().any(|m| m == "*");
            let explicit_ok = self.allow_methods.iter().any(|m| m.eq_ignore_ascii_case(&method_upper));
            if !wildcard_ok && !explicit_ok {
                return CorsDecision::Rejected(CorsRejectionReason::MethodNotAllowed(method_upper));
            }
        }
        let wildcard_hdr = !creds && self.allow_headers.iter().any(|h| h == "*");
        for hdr in req.non_safelisted_header_names() {
            let allowed = (wildcard_hdr && hdr != "authorization")
                || self.allow_headers.iter().any(|h| h == &hdr);
            if !allowed {
                return CorsDecision::Rejected(CorsRejectionReason::HeaderNotAllowed(hdr));
            }
        }
        CorsDecision::Allowed {
            exposed_headers: self.expose_headers.clone(),
            credentials_included: creds,
        }
    }

    /// Return `Some(PreflightRequired)` if `req` needs a preflight not covered by `cache`.
    pub fn check_preflight_requirement(
        req: &CorsRequest,
        cache: Option<&CorsPreflightCache>,
        now_secs: u64,
    ) -> Option<CorsDecision> {
        if !req.requires_preflight() {
            return None;
        }
        if let Some(c) = cache {
            if c.is_authorized(req, now_secs) {
                return None;
            }
        }
        Some(CorsDecision::PreflightRequired {
            request_method: req.method.trim().to_ascii_uppercase(),
            request_headers: req.non_safelisted_header_names(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreflightCacheEntry {
    origin: String,
    url: String,
    credentials: bool,
    allowed_methods: Vec<String>,
    allowed_headers: Vec<String>,
    expires_at_secs: u64,
}

/// CORS preflight cache (`Access-Control-Max-Age`, Fetch §4.9).
#[derive(Clone, Debug, Default)]
pub struct CorsPreflightCache {
    entries: Vec<PreflightCacheEntry>,
}

impl CorsPreflightCache {
    pub fn new() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn insert(&mut self, req: &CorsRequest, policy: &CorsPolicy, now_secs: u64) {
        let max_age = policy.max_age_secs.unwrap_or(5);
        if max_age == 0 {
            return;
        }
        let origin = req.origin.serialize();
        let url = req.target_url.without_fragment();
        let creds = req.credentials == CorsCredentialsMode::Include;
        let expires_at_secs = now_secs.saturating_add(max_age);
        self.entries
            .retain(|e| !(e.origin == origin && e.url == url && e.credentials == creds));
        self.entries.push(PreflightCacheEntry {
            origin,
            url,
            credentials: creds,
            allowed_methods: policy.allow_methods.clone(),
            allowed_headers: policy.allow_headers.clone(),
            expires_at_secs,
        });
    }

    pub fn is_authorized(&self, req: &CorsRequest, now_secs: u64) -> bool {
        let origin = req.origin.serialize();
        let url = req.target_url.without_fragment();
        let creds = req.credentials == CorsCredentialsMode::Include;
        let method_upper = req.method.trim().to_ascii_uppercase();
        let needed_headers = req.non_safelisted_header_names();
        self.entries.iter().any(|e| {
            if e.origin != origin
                || e.url != url
                || e.credentials != creds
                || now_secs >= e.expires_at_secs
            {
                return false;
            }
            let method_ok = CorsRequest::is_safelisted_method(&method_upper)
                || (!creds && e.allowed_methods.iter().any(|m| m == "*"))
                || e.allowed_methods.iter().any(|m| m.eq_ignore_ascii_case(&method_upper));
            let wildcard_hdr = !creds && e.allowed_headers.iter().any(|h| h == "*");
            method_ok
                && needed_headers.iter().all(|h| {
                    (wildcard_hdr && h != "authorization")
                        || e.allowed_headers.iter().any(|a| a == h)
                })
        })
    }

    pub fn purge_expired(&mut self, now_secs: u64) {
        self.entries.retain(|e| now_secs < e.expires_at_secs);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// ============================================================================
// 2. Content Security Policy Level 3 (W3C CSP3)
// ============================================================================

/// CSP3 directive names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CspDirective {
    DefaultSrc,
    ScriptSrc,
    StyleSrc,
    ImgSrc,
    ConnectSrc,
    FontSrc,
    MediaSrc,
    ObjectSrc,
    FrameSrc,
    FrameAncestors,
    BaseUri,
    FormAction,
    UpgradeInsecureRequests,
    BlockAllMixedContent,
    ReportUri,
    ReportTo,
}

impl CspDirective {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "default-src" => Some(Self::DefaultSrc),
            "script-src" => Some(Self::ScriptSrc),
            "style-src" => Some(Self::StyleSrc),
            "img-src" => Some(Self::ImgSrc),
            "connect-src" => Some(Self::ConnectSrc),
            "font-src" => Some(Self::FontSrc),
            "media-src" => Some(Self::MediaSrc),
            "object-src" => Some(Self::ObjectSrc),
            "frame-src" => Some(Self::FrameSrc),
            "frame-ancestors" => Some(Self::FrameAncestors),
            "base-uri" => Some(Self::BaseUri),
            "form-action" => Some(Self::FormAction),
            "upgrade-insecure-requests" => Some(Self::UpgradeInsecureRequests),
            "block-all-mixed-content" => Some(Self::BlockAllMixedContent),
            "report-uri" => Some(Self::ReportUri),
            "report-to" => Some(Self::ReportTo),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::DefaultSrc => "default-src",
            Self::ScriptSrc => "script-src",
            Self::StyleSrc => "style-src",
            Self::ImgSrc => "img-src",
            Self::ConnectSrc => "connect-src",
            Self::FontSrc => "font-src",
            Self::MediaSrc => "media-src",
            Self::ObjectSrc => "object-src",
            Self::FrameSrc => "frame-src",
            Self::FrameAncestors => "frame-ancestors",
            Self::BaseUri => "base-uri",
            Self::FormAction => "form-action",
            Self::UpgradeInsecureRequests => "upgrade-insecure-requests",
            Self::BlockAllMixedContent => "block-all-mixed-content",
            Self::ReportUri => "report-uri",
            Self::ReportTo => "report-to",
        }
    }

    /// Fetch directives fall back to `default-src`; `frame-ancestors`, `base-uri`,
    /// and `form-action` do NOT.
    pub fn falls_back_to_default(&self) -> bool {
        matches!(
            self,
            Self::ScriptSrc
                | Self::StyleSrc
                | Self::ImgSrc
                | Self::ConnectSrc
                | Self::FontSrc
                | Self::MediaSrc
                | Self::ObjectSrc
                | Self::FrameSrc
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CspHashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CspPort {
    Exact(u16),
    Wildcard,
}

/// Parsed CSP3 source expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CspSource {
    None,
    SelfOrigin,
    UnsafeInline,
    UnsafeEval,
    StrictDynamic,
    Nonce(String),
    Hash { algorithm: CspHashAlgorithm, digest_b64: String },
    Scheme(String),
    Wildcard,
    Host { scheme: Option<String>, host: String, port: Option<CspPort>, path: Option<String> },
}

impl CspSource {
    pub fn parse(token: &str) -> Option<Self> {
        let t = token.trim();
        if t.is_empty() {
            return None;
        }
        let lower = t.to_ascii_lowercase();
        match lower.as_str() {
            "'none'" => return Some(Self::None),
            "'self'" => return Some(Self::SelfOrigin),
            "'unsafe-inline'" => return Some(Self::UnsafeInline),
            "'unsafe-eval'" => return Some(Self::UnsafeEval),
            "'strict-dynamic'" => return Some(Self::StrictDynamic),
            "*" => return Some(Self::Wildcard),
            _ => {}
        }

        if t.starts_with('\'') && t.ends_with('\'') && t.len() > 2 {
            let (prefix, rest) = t[1..t.len() - 1].split_once('-')?;
            if rest.is_empty() {
                return None;
            }
            return match prefix.to_ascii_lowercase().as_str() {
                "nonce" => Some(Self::Nonce(rest.to_string())),
                "sha256" => Some(Self::Hash {
                    algorithm: CspHashAlgorithm::Sha256,
                    digest_b64: rest.to_string(),
                }),
                "sha384" => Some(Self::Hash {
                    algorithm: CspHashAlgorithm::Sha384,
                    digest_b64: rest.to_string(),
                }),
                "sha512" => Some(Self::Hash {
                    algorithm: CspHashAlgorithm::Sha512,
                    digest_b64: rest.to_string(),
                }),
                _ => None,
            };
        }

        if t.ends_with(':') && !t.contains("://") {
            let sc = &lower[..lower.len() - 1];
            if !sc.is_empty()
                && sc
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            {
                return Some(Self::Scheme(sc.to_string()));
            }
            return None;
        }

        let (scheme, rest) = match t.find("://") {
            Some(i) => (Some(t[..i].to_ascii_lowercase()), &t[i + 3..]),
            None => (None, t),
        };
        let (host_port, path) = match rest.find('/') {
            Some(i) => (&rest[..i], Some(rest[i..].to_string())),
            None => (rest, None),
        };
        if host_port.is_empty() {
            return None;
        }

        let (host, port) = if host_port.starts_with('[') {
            let close = host_port.find(']')?;
            let h = host_port[..=close].to_ascii_lowercase();
            let after = &host_port[close + 1..];
            let p = if after.is_empty() {
                None
            } else if after == ":*" {
                Some(CspPort::Wildcard)
            } else if let Some(ps) = after.strip_prefix(':') {
                Some(CspPort::Exact(ps.parse::<u16>().ok()?))
            } else {
                return None;
            };
            (h, p)
        } else if let Some(colon) = host_port.rfind(':') {
            let h = host_port[..colon].to_ascii_lowercase();
            let ps = &host_port[colon + 1..];
            let p = if ps == "*" { CspPort::Wildcard } else { CspPort::Exact(ps.parse().ok()?) };
            (h, Some(p))
        } else {
            (host_port.to_ascii_lowercase(), None)
        };

        Some(Self::Host { scheme, host, port, path })
    }

    pub fn matches_url(&self, url: &ParsedUrl, document_origin: &Origin) -> bool {
        match self {
            Self::None
            | Self::UnsafeInline
            | Self::UnsafeEval
            | Self::StrictDynamic
            | Self::Nonce(_)
            | Self::Hash { .. } => false,
            Self::SelfOrigin => document_origin.is_same_origin(&url.origin()),
            Self::Scheme(sc) => url.scheme == *sc || (sc == "http" && url.scheme == "https"),
            Self::Wildcard => matches!(url.scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp"),
            Self::Host { scheme, host, port, path } => {
                let scheme_ok = match scheme {
                    Some(sc) => url.scheme == *sc || (sc == "http" && url.scheme == "https"),
                    None => match document_origin {
                        Origin::Tuple { scheme: doc_sc, .. } => {
                            url.scheme == *doc_sc || (doc_sc == "http" && url.scheme == "https")
                        }
                        Origin::Opaque => false,
                    },
                };
                if !scheme_ok {
                    return false;
                }
                let host_ok = if let Some(suffix) = host.strip_prefix("*.") {
                    url.host.len() > suffix.len() + 1
                        && url.host.ends_with(suffix)
                        && url.host.as_bytes()[url.host.len() - suffix.len() - 1] == b'.'
                } else {
                    url.host == *host
                };
                if !host_ok {
                    return false;
                }
                let port_ok = match port {
                    Some(CspPort::Wildcard) => true,
                    Some(CspPort::Exact(p)) => url.effective_port() == Some(*p),
                    None => url.effective_port() == default_port_for_scheme(&url.scheme),
                };
                if !port_ok {
                    return false;
                }
                match path {
                    None => true,
                    Some(p) if p.ends_with('/') => url.path.starts_with(p.as_str()),
                    Some(p) => url.path == *p,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CspDisposition {
    Enforce,
    Report,
}

impl CspDisposition {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::Report => "report",
        }
    }
}

/// CSP3 violation report payload (W3C CSP3 §5.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CspViolationReport {
    pub document_uri: String,
    pub violated_directive: String,
    pub effective_directive: String,
    pub original_policy: String,
    pub blocked_uri: String,
    pub disposition: CspDisposition,
    pub status_code: u16,
}

impl CspViolationReport {
    pub fn to_json(&self) -> String {
        format!(
            "{{\"csp-report\":{{\"document-uri\":\"{}\",\"violated-directive\":\"{}\",\"effective-directive\":\"{}\",\"original-policy\":\"{}\",\"blocked-uri\":\"{}\",\"disposition\":\"{}\",\"status-code\":{}}}}}",
            escape_json(&self.document_uri),
            escape_json(&self.violated_directive),
            escape_json(&self.effective_directive),
            escape_json(&self.original_policy),
            escape_json(&self.blocked_uri),
            self.disposition.as_str(),
            self.status_code,
        )
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Metadata for evaluating a resource or inline element against a [`CspPolicy`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CspCheckContext<'a> {
    pub document_url: &'a str,
    pub resource_url: Option<&'a str>,
    pub nonce: Option<&'a str>,
    pub hashes: &'a [(CspHashAlgorithm, &'a str)],
    pub is_inline: bool,
    pub is_parser_inserted: bool,
}

/// Parsed Content Security Policy Level 3 policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CspPolicy {
    pub raw_header: String,
    pub disposition: CspDisposition,
    pub directives: BTreeMap<CspDirective, Vec<CspSource>>,
    pub upgrade_insecure_requests: bool,
    pub block_all_mixed_content: bool,
    pub report_uris: Vec<String>,
    pub report_to: Option<String>,
}

impl CspPolicy {
    pub fn parse(header: &str) -> Self {
        Self::parse_with_disposition(header, CspDisposition::Enforce)
    }

    pub fn parse_report_only(header: &str) -> Self {
        Self::parse_with_disposition(header, CspDisposition::Report)
    }

    pub fn parse_with_disposition(header: &str, disposition: CspDisposition) -> Self {
        let mut directives: BTreeMap<CspDirective, Vec<CspSource>> = BTreeMap::new();
        let mut upgrade_insecure_requests = false;
        let mut block_all_mixed_content = false;
        let mut report_uris = Vec::new();
        let mut report_to = None;

        for part in header.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let mut tokens = part.split_ascii_whitespace();
            let Some(dir) = tokens.next().and_then(CspDirective::parse) else {
                continue;
            };
            match dir {
                CspDirective::UpgradeInsecureRequests => upgrade_insecure_requests = true,
                CspDirective::BlockAllMixedContent => block_all_mixed_content = true,
                CspDirective::ReportUri => {
                    if report_uris.is_empty() {
                        report_uris.extend(tokens.map(ToString::to_string));
                    }
                }
                CspDirective::ReportTo => {
                    if report_to.is_none() {
                        report_to = tokens.next().map(ToString::to_string);
                    }
                }
                other => {
                    if !directives.contains_key(&other) {
                        directives.insert(other, tokens.filter_map(CspSource::parse).collect());
                    }
                }
            }
        }

        Self {
            raw_header: header.to_string(),
            disposition,
            directives,
            upgrade_insecure_requests,
            block_all_mixed_content,
            report_uris,
            report_to,
        }
    }

    pub fn effective_sources(&self, directive: CspDirective) -> Option<(CspDirective, &[CspSource])> {
        if let Some(list) = self.directives.get(&directive) {
            return Some((directive, list.as_slice()));
        }
        if directive.falls_back_to_default() {
            if let Some(list) = self.directives.get(&CspDirective::DefaultSrc) {
                return Some((CspDirective::DefaultSrc, list.as_slice()));
            }
        }
        None
    }

    pub fn maybe_upgrade_url(&self, url: &ParsedUrl) -> ParsedUrl {
        if !self.upgrade_insecure_requests {
            return url.clone();
        }
        let mut u = url.clone();
        if u.scheme == "http" {
            u.scheme = String::from("https");
            if u.port == Some(80) {
                u.port = None;
            }
        } else if u.scheme == "ws" {
            u.scheme = String::from("wss");
            if u.port == Some(80) {
                u.port = None;
            }
        }
        u
    }

    pub fn check(
        &self,
        directive: CspDirective,
        ctx: &CspCheckContext<'_>,
    ) -> Result<(), CspViolationReport> {
        let Some((violated_dir, sources)) = self.effective_sources(directive) else {
            return Ok(());
        };
        let make_violation = |blocked_uri: String| CspViolationReport {
            document_uri: ctx.document_url.to_string(),
            violated_directive: violated_dir.as_str().to_string(),
            effective_directive: directive.as_str().to_string(),
            original_policy: self.raw_header.clone(),
            blocked_uri,
            disposition: self.disposition,
            status_code: 200,
        };

        if sources.is_empty() || (sources.len() == 1 && sources[0] == CspSource::None) {
            let blocked = if ctx.is_inline {
                String::from("inline")
            } else {
                ctx.resource_url.unwrap_or("").to_string()
            };
            return Err(make_violation(blocked));
        }

        let has_nonce_or_hash =
            sources.iter().any(|s| matches!(s, CspSource::Nonce(_) | CspSource::Hash { .. }));
        if let Some(nonce) = ctx.nonce {
            if !nonce.is_empty()
                && sources.iter().any(|s| matches!(s, CspSource::Nonce(n) if n == nonce))
            {
                return Ok(());
            }
        }
        if !ctx.hashes.is_empty()
            && sources.iter().any(|s| match s {
                CspSource::Hash { algorithm, digest_b64 } => {
                    ctx.hashes.iter().any(|(a, d)| a == algorithm && *d == digest_b64.as_str())
                }
                _ => false,
            })
        {
            return Ok(());
        }

        if ctx.is_inline {
            let has_sd = sources.iter().any(|s| *s == CspSource::StrictDynamic);
            if !has_nonce_or_hash
                && !has_sd
                && sources.iter().any(|s| *s == CspSource::UnsafeInline)
            {
                return Ok(());
            }
            return Err(make_violation(String::from("inline")));
        }

        let has_sd = directive == CspDirective::ScriptSrc
            && sources.iter().any(|s| *s == CspSource::StrictDynamic);
        if has_sd {
            return if !ctx.is_parser_inserted {
                Ok(())
            } else {
                Err(make_violation(ctx.resource_url.unwrap_or("").to_string()))
            };
        }

        let doc_origin =
            ParsedUrl::parse(ctx.document_url).map(|u| u.origin()).unwrap_or(Origin::Opaque);
        let res_str = ctx.resource_url.unwrap_or("");
        let res_url = match ParsedUrl::parse(res_str) {
            Some(u) => u,
            None => {
                if let Some((sc, _)) = res_str.split_once(':') {
                    let sc_low = sc.to_ascii_lowercase();
                    if sources
                        .iter()
                        .any(|s| matches!(s, CspSource::Scheme(allowed) if *allowed == sc_low))
                    {
                        return Ok(());
                    }
                }
                return Err(make_violation(res_str.to_string()));
            }
        };

        if sources.iter().any(|s| s.matches_url(&res_url, &doc_origin)) {
            Ok(())
        } else {
            Err(make_violation(res_str.to_string()))
        }
    }

    /// Evaluate `frame-ancestors` against every ancestor URL (no `default-src` fallback).
    pub fn check_frame_ancestors(
        &self,
        document_url: &str,
        ancestor_urls: &[&str],
    ) -> Result<(), CspViolationReport> {
        let Some(sources) = self.directives.get(&CspDirective::FrameAncestors) else {
            return Ok(());
        };
        let doc_origin =
            ParsedUrl::parse(document_url).map(|u| u.origin()).unwrap_or(Origin::Opaque);
        for &anc in ancestor_urls {
            let allowed = !(sources.is_empty()
                || (sources.len() == 1 && sources[0] == CspSource::None))
                && ParsedUrl::parse(anc)
                    .map(|u| sources.iter().any(|s| s.matches_url(&u, &doc_origin)))
                    .unwrap_or(false);
            if !allowed {
                return Err(CspViolationReport {
                    document_uri: document_url.to_string(),
                    violated_directive: String::from("frame-ancestors"),
                    effective_directive: String::from("frame-ancestors"),
                    original_policy: self.raw_header.clone(),
                    blocked_uri: anc.to_string(),
                    disposition: self.disposition,
                    status_code: 200,
                });
            }
        }
        Ok(())
    }
}

// ============================================================================
// 3. Cross-Origin Isolation: COOP, COEP, CORP
// ============================================================================

/// `Cross-Origin-Opener-Policy` (WHATWG HTML).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoopPolicy {
    #[default]
    UnsafeNone,
    SameOriginAllowPopups,
    SameOrigin,
}

impl CoopPolicy {
    pub fn parse(header: &str) -> Self {
        match header.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "same-origin" => Self::SameOrigin,
            "same-origin-allow-popups" => Self::SameOriginAllowPopups,
            _ => Self::UnsafeNone,
        }
    }
}

/// `Cross-Origin-Embedder-Policy` (WHATWG HTML).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoepPolicy {
    #[default]
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

impl CoepPolicy {
    pub fn parse(header: &str) -> Self {
        match header.split(';').next().unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "require-corp" => Self::RequireCorp,
            "credentialless" => Self::Credentialless,
            _ => Self::UnsafeNone,
        }
    }
}

/// `Cross-Origin-Resource-Policy` (Fetch §4.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorpPolicy {
    SameOrigin,
    SameSite,
    CrossOrigin,
}

impl CorpPolicy {
    pub fn parse(header: &str) -> Option<Self> {
        match header.trim().to_ascii_lowercase().as_str() {
            "same-origin" => Some(Self::SameOrigin),
            "same-site" => Some(Self::SameSite),
            "cross-origin" => Some(Self::CrossOrigin),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CorpBlockReason {
    SameOriginRequired,
    SameSiteRequired,
    MissingCorpUnderRequireCorp,
}

/// Compute `window.crossOriginIsolated`: true iff `COOP == same-origin` AND
/// `COEP ∈ {require-corp, credentialless}`.
pub fn is_cross_origin_isolated(coop: CoopPolicy, coep: CoepPolicy) -> bool {
    coop == CoopPolicy::SameOrigin
        && matches!(coep, CoepPolicy::RequireCorp | CoepPolicy::Credentialless)
}

/// Returns `true` iff `SharedArrayBuffer` may be unlocked (requires both
/// `crossOriginIsolated` and a secure context).
pub fn can_unlock_shared_array_buffer(
    coop: CoopPolicy,
    coep: CoepPolicy,
    is_secure_context: bool,
) -> bool {
    is_secure_context && is_cross_origin_isolated(coop, coep)
}

/// Enforce `Cross-Origin-Resource-Policy` and `COEP: require-corp` (Fetch §4.8).
pub fn check_corp(
    embedder_origin: &Origin,
    resource_origin: &Origin,
    resource_corp: Option<CorpPolicy>,
    embedder_coep: CoepPolicy,
    is_cors_enabled: bool,
) -> Result<(), CorpBlockReason> {
    match resource_corp {
        Some(CorpPolicy::SameOrigin) if !embedder_origin.is_same_origin(resource_origin) => {
            Err(CorpBlockReason::SameOriginRequired)
        }
        Some(CorpPolicy::SameSite) if !embedder_origin.is_same_site(resource_origin) => {
            Err(CorpBlockReason::SameSiteRequired)
        }
        None if embedder_coep == CoepPolicy::RequireCorp
            && !is_cors_enabled
            && !embedder_origin.is_same_origin(resource_origin) =>
        {
            Err(CorpBlockReason::MissingCorpUnderRequireCorp)
        }
        _ => Ok(()),
    }
}

// ============================================================================
// 4. CHIPS Partitioned SameSite Cookies (RFC 6265bis + CHIPS)
// ============================================================================

/// Cookie `SameSite` attribute (RFC 6265bis §4.1.2.7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    #[default]
    Lax,
    None,
}

/// Error returned when storing a cookie violates a security invariant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookieStoreError {
    InvalidSyntax,
    SameSiteNoneRequiresSecure,
    PartitionedRequiresSecure,
    SecureRequiresHttpsOrigin,
    SecurePrefixViolation,
    HostPrefixViolation,
    DomainMismatch,
}

/// Partition key isolating CHIPS cookies by `(top_level_site, cookie_domain)`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CookiePartitionKey {
    pub top_level_site: Option<String>,
    pub cookie_domain: String,
}

/// Stored cookie entry inside [`PartitionedCookieJar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartitionedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    pub partitioned: bool,
    pub top_level_site: Option<String>,
    pub expires_at_secs: Option<u64>,
}

impl PartitionedCookie {
    pub fn partition_key(&self) -> CookiePartitionKey {
        CookiePartitionKey {
            top_level_site: if self.partitioned { self.top_level_site.clone() } else { None },
            cookie_domain: self.domain.clone(),
        }
    }
}

/// CHIPS-aware, SameSite-enforcing cookie jar.
#[derive(Clone, Debug, Default)]
pub struct PartitionedCookieJar {
    cookies: Vec<PartitionedCookie>,
}

impl PartitionedCookieJar {
    pub fn new() -> Self {
        Self { cookies: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Parse and store a `Set-Cookie` header under `top_level_origin` for `request_url`.
    pub fn set_cookie_header(
        &mut self,
        header: &str,
        top_level_origin: &Origin,
        request_url: &ParsedUrl,
        now_secs: u64,
    ) -> Result<(), CookieStoreError> {
        let mut parts = header.split(';');
        let (name_raw, value_raw) = parts
            .next()
            .ok_or(CookieStoreError::InvalidSyntax)?
            .trim()
            .split_once('=')
            .ok_or(CookieStoreError::InvalidSyntax)?;
        let name = name_raw.trim().to_string();
        let value = value_raw.trim().to_string();
        if name.is_empty() {
            return Err(CookieStoreError::InvalidSyntax);
        }

        let mut domain_attr: Option<String> = None;
        let mut path_attr: Option<String> = None;
        let mut secure = false;
        let mut http_only = false;
        let mut same_site = SameSite::Lax;
        let mut partitioned = false;
        let mut expires_at_secs: Option<u64> = None;
        let mut expired_immediately = false;

        for a in parts.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((k, v)) = a.split_once('=') {
                let vt = v.trim();
                match k.trim().to_ascii_lowercase().as_str() {
                    "domain" => {
                        let d = vt.trim_start_matches('.').to_ascii_lowercase();
                        if !d.is_empty() {
                            domain_attr = Some(d);
                        }
                    }
                    "path" if vt.starts_with('/') => path_attr = Some(vt.to_string()),
                    "max-age" => {
                        if let Ok(delta) = vt.parse::<i64>() {
                            if delta <= 0 {
                                expired_immediately = true;
                                expires_at_secs = Some(0);
                            } else {
                                expires_at_secs = Some(now_secs.saturating_add(delta as u64));
                            }
                        }
                    }
                    "samesite" => match vt.to_ascii_lowercase().as_str() {
                        "strict" => same_site = SameSite::Strict,
                        "lax" => same_site = SameSite::Lax,
                        "none" => same_site = SameSite::None,
                        _ => {}
                    },
                    _ => {}
                }
            } else {
                match a.to_ascii_lowercase().as_str() {
                    "secure" => secure = true,
                    "httponly" => http_only = true,
                    "partitioned" => partitioned = true,
                    _ => {}
                }
            }
        }

        let is_secure_origin = request_url.is_potentially_trustworthy();
        if same_site == SameSite::None && !secure {
            return Err(CookieStoreError::SameSiteNoneRequiresSecure);
        }
        if partitioned && !secure {
            return Err(CookieStoreError::PartitionedRequiresSecure);
        }
        if secure && !is_secure_origin {
            return Err(CookieStoreError::SecureRequiresHttpsOrigin);
        }
        if name.starts_with("__Secure-") && (!secure || !is_secure_origin) {
            return Err(CookieStoreError::SecurePrefixViolation);
        }
        if name.starts_with("__Host-")
            && (!secure
                || !is_secure_origin
                || domain_attr.is_some()
                || path_attr.as_deref() != Some("/"))
        {
            return Err(CookieStoreError::HostPrefixViolation);
        }

        let (domain, host_only) = match domain_attr {
            // RFC 6265 §5.3 step 5: a public-suffix Domain is only allowed when it is
            // the request host itself, and then the cookie is host-only.
            Some(d) if is_public_suffix(&d) => {
                if d != request_url.host {
                    return Err(CookieStoreError::DomainMismatch);
                }
                (d, true)
            }
            Some(d) => {
                if !domain_matches(&request_url.host, &d) {
                    return Err(CookieStoreError::DomainMismatch);
                }
                (d, false)
            }
            None => (request_url.host.clone(), true),
        };
        let path = path_attr.unwrap_or_else(|| default_cookie_path(&request_url.path));
        let top_level_site = if partitioned { top_level_origin.schemeful_site() } else { None };

        let new_cookie = PartitionedCookie {
            name,
            value,
            domain,
            host_only,
            path,
            secure,
            http_only,
            same_site,
            partitioned,
            top_level_site,
            expires_at_secs,
        };
        // RFC 6265bis §5.7: an insecure origin may not set a cookie that would shadow
        // a Secure cookie of the same name on an overlapping domain and path.
        if !is_secure_origin
            && self.cookies.iter().any(|c| {
                c.secure
                    && c.name == new_cookie.name
                    && (domain_matches(&c.domain, &new_cookie.domain)
                        || domain_matches(&new_cookie.domain, &c.domain))
                    && cookie_path_matches(&new_cookie.path, &c.path)
            })
        {
            return Err(CookieStoreError::SecureRequiresHttpsOrigin);
        }
        let new_key = new_cookie.partition_key();
        self.cookies.retain(|c| {
            !(c.partition_key() == new_key && c.path == new_cookie.path && c.name == new_cookie.name)
        });
        if !expired_immediately {
            self.cookies.push(new_cookie);
        }
        Ok(())
    }

    /// Retrieve eligible cookies for a request under `top_level_origin` to `request_url`.
    pub fn cookies_for_request(
        &self,
        top_level_origin: &Origin,
        request_url: &ParsedUrl,
        is_top_level_navigation: bool,
        is_safe_method: bool,
        now_secs: u64,
    ) -> Vec<&PartitionedCookie> {
        let is_same_site = top_level_origin.is_same_site(&request_url.origin());
        let is_secure_req = request_url.is_potentially_trustworthy();
        let current_top_site = top_level_origin.schemeful_site();

        self.cookies
            .iter()
            .filter(|c| {
                if c.expires_at_secs.is_some_and(|exp| now_secs >= exp) {
                    return false;
                }
                if c.secure && !is_secure_req {
                    return false;
                }
                if c.partitioned && c.top_level_site != current_top_site {
                    return false;
                }
                let domain_ok = if c.host_only {
                    request_url.host == c.domain
                } else {
                    domain_matches(&request_url.host, &c.domain)
                };
                if !domain_ok || !cookie_path_matches(&request_url.path, &c.path) {
                    return false;
                }
                match c.same_site {
                    SameSite::Strict => is_same_site,
                    SameSite::Lax => is_same_site || (is_top_level_navigation && is_safe_method),
                    SameSite::None => true,
                }
            })
            .collect()
    }

    pub fn cookie_header_for_request(
        &self,
        top_level_origin: &Origin,
        request_url: &ParsedUrl,
        is_top_level_navigation: bool,
        is_safe_method: bool,
        now_secs: u64,
    ) -> Option<String> {
        let matched = self.cookies_for_request(
            top_level_origin,
            request_url,
            is_top_level_navigation,
            is_safe_method,
            now_secs,
        );
        if matched.is_empty() {
            return None;
        }
        Some(matched.iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>().join("; "))
    }

    pub fn purge_expired(&mut self, now_secs: u64) {
        self.cookies.retain(|c| c.expires_at_secs.map_or(true, |exp| now_secs < exp));
    }
}

fn domain_matches(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    !is_ip_literal(host)
        && host.len() > domain.len() + 1
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

fn default_cookie_path(req_path: &str) -> String {
    if !req_path.starts_with('/') {
        return String::from("/");
    }
    match req_path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(idx) => req_path[..idx].to_string(),
    }
}

fn cookie_path_matches(req_path: &str, cookie_path: &str) -> bool {
    req_path == cookie_path
        || (req_path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || req_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

// ============================================================================
// 5. Referrer-Policy (W3C Referrer Policy)
// ============================================================================

/// W3C `Referrer-Policy` header modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    Origin,
    OriginWhenCrossOrigin,
    SameOrigin,
    StrictOrigin,
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Parse a comma-separated `Referrer-Policy` header (last valid token wins).
    pub fn parse(header: &str) -> Option<Self> {
        let mut chosen = None;
        for token in header.split(',') {
            let parsed = match token.trim().to_ascii_lowercase().as_str() {
                "no-referrer" => Some(Self::NoReferrer),
                "no-referrer-when-downgrade" => Some(Self::NoReferrerWhenDowngrade),
                "origin" => Some(Self::Origin),
                "origin-when-cross-origin" => Some(Self::OriginWhenCrossOrigin),
                "same-origin" => Some(Self::SameOrigin),
                "strict-origin" => Some(Self::StrictOrigin),
                "strict-origin-when-cross-origin" => Some(Self::StrictOriginWhenCrossOrigin),
                "unsafe-url" => Some(Self::UnsafeUrl),
                _ => None,
            };
            if parsed.is_some() {
                chosen = parsed;
            }
        }
        chosen
    }
}

/// Compute the outgoing `Referer` header value according to `policy`.
pub fn compute_referrer(
    policy: ReferrerPolicy,
    referrer_url: &ParsedUrl,
    target_url: &ParsedUrl,
) -> Option<String> {
    if referrer_url.scheme != "http" && referrer_url.scheme != "https" {
        return None;
    }
    let is_downgrade = referrer_url.scheme == "https" && target_url.scheme == "http";
    let is_same_origin = referrer_url.origin().is_same_origin(&target_url.origin());

    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::NoReferrerWhenDowngrade => {
            if is_downgrade { None } else { Some(referrer_url.without_fragment()) }
        }
        ReferrerPolicy::Origin => Some(referrer_url.origin_with_slash()),
        ReferrerPolicy::OriginWhenCrossOrigin => {
            if is_same_origin {
                Some(referrer_url.without_fragment())
            } else {
                Some(referrer_url.origin_with_slash())
            }
        }
        ReferrerPolicy::SameOrigin => {
            if is_same_origin { Some(referrer_url.without_fragment()) } else { None }
        }
        ReferrerPolicy::StrictOrigin => {
            if is_downgrade { None } else { Some(referrer_url.origin_with_slash()) }
        }
        ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if is_downgrade {
                None
            } else if is_same_origin {
                Some(referrer_url.without_fragment())
            } else {
                Some(referrer_url.origin_with_slash())
            }
        }
        ReferrerPolicy::UnsafeUrl => Some(referrer_url.without_fragment()),
    }
}

// ============================================================================
// 6. Unified Document Security Context Facade
// ============================================================================

/// Complete web security policy state for a Kaleidoscope document.
#[derive(Clone, Debug)]
pub struct DocumentSecurityPolicy {
    pub document_url: ParsedUrl,
    pub csp_policies: Vec<CspPolicy>,
    pub coop: CoopPolicy,
    pub coep: CoepPolicy,
    pub referrer_policy: ReferrerPolicy,
}

impl DocumentSecurityPolicy {
    pub fn from_response_headers(document_url: ParsedUrl, headers: &[(&str, &str)]) -> Self {
        let mut csp_policies = Vec::new();
        let mut coop = CoopPolicy::UnsafeNone;
        let mut coep = CoepPolicy::UnsafeNone;
        let mut referrer_policy = ReferrerPolicy::StrictOriginWhenCrossOrigin;

        for &(name, value) in headers {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-security-policy" => csp_policies.push(CspPolicy::parse(value)),
                "content-security-policy-report-only" => {
                    csp_policies.push(CspPolicy::parse_report_only(value));
                }
                "cross-origin-opener-policy" => coop = CoopPolicy::parse(value),
                "cross-origin-embedder-policy" => coep = CoepPolicy::parse(value),
                "referrer-policy" => {
                    if let Some(rp) = ReferrerPolicy::parse(value) {
                        referrer_policy = rp;
                    }
                }
                _ => {}
            }
        }
        Self { document_url, csp_policies, coop, coep, referrer_policy }
    }

    pub fn is_cross_origin_isolated(&self) -> bool {
        is_cross_origin_isolated(self.coop, self.coep)
    }

    pub fn can_unlock_shared_array_buffer(&self) -> bool {
        can_unlock_shared_array_buffer(
            self.coop,
            self.coep,
            self.document_url.is_potentially_trustworthy(),
        )
    }

    pub fn compute_referrer(&self, target: &ParsedUrl) -> Option<String> {
        compute_referrer(self.referrer_policy, &self.document_url, target)
    }

    pub fn check_csp(
        &self,
        directive: CspDirective,
        ctx: &CspCheckContext<'_>,
    ) -> Vec<CspViolationReport> {
        self.csp_policies
            .iter()
            .filter_map(|p| p.check(directive, ctx).err())
            .collect()
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> ParsedUrl {
        ParsedUrl::parse(s).expect("valid test URL")
    }

    fn origin(s: &str) -> Origin {
        Origin::parse(s).expect("valid test origin")
    }

    #[test]
    fn test_cors_safelisted_vs_preflight_classification() {
        let simple_req = CorsRequest {
            origin: origin("https://app.example.com"),
            target_url: url("https://api.other.com/items"),
            method: String::from("POST"),
            headers: vec![
                (String::from("Accept"), String::from("application/json")),
                (String::from("Content-Type"), String::from("text/plain; charset=utf-8")),
            ],
            credentials: CorsCredentialsMode::Omit,
        };
        assert!(!simple_req.requires_preflight());

        let json_req = CorsRequest {
            headers: vec![(String::from("Content-Type"), String::from("application/json"))],
            ..simple_req.clone()
        };
        assert!(json_req.requires_preflight());
        assert_eq!(json_req.non_safelisted_header_names(), vec![String::from("content-type")]);

        let put_req = CorsRequest {
            method: String::from("PUT"),
            headers: vec![(String::from("X-Custom-Token"), String::from("abc"))],
            ..simple_req
        };
        assert!(put_req.requires_preflight());
        assert_eq!(
            put_req.build_preflight_headers(),
            vec![
                (String::from("Origin"), String::from("https://app.example.com")),
                (String::from("Access-Control-Request-Method"), String::from("PUT")),
                (String::from("Access-Control-Request-Headers"), String::from("x-custom-token")),
            ]
        );
    }

    #[test]
    fn test_cors_wildcard_origin_rejected_with_credentials() {
        let req = CorsRequest {
            origin: origin("https://app.example.com"),
            target_url: url("https://api.other.com/profile"),
            method: String::from("GET"),
            headers: Vec::new(),
            credentials: CorsCredentialsMode::Include,
        };
        let wildcard = CorsPolicy::from_headers(&[
            ("Access-Control-Allow-Origin", "*"),
            ("Access-Control-Allow-Credentials", "true"),
        ]);
        assert_eq!(
            wildcard.evaluate_actual(&req),
            CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials)
        );
        assert_eq!(
            wildcard.evaluate_preflight(&req),
            CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials)
        );

        let omit_req = CorsRequest { credentials: CorsCredentialsMode::Omit, ..req.clone() };
        assert_eq!(
            wildcard.evaluate_actual(&omit_req),
            CorsDecision::Allowed { exposed_headers: Vec::new(), credentials_included: false }
        );

        let explicit = CorsPolicy::from_headers(&[
            ("Access-Control-Allow-Origin", "https://app.example.com"),
            ("Access-Control-Allow-Credentials", "true"),
            ("Access-Control-Expose-Headers", "X-Request-Id"),
        ]);
        assert_eq!(
            explicit.evaluate_actual(&req),
            CorsDecision::Allowed {
                exposed_headers: vec![String::from("x-request-id")],
                credentials_included: true,
            }
        );
    }

    #[test]
    fn test_cors_preflight_and_max_age_cache() {
        let req = CorsRequest {
            origin: origin("https://app.example.com"),
            target_url: url("https://api.other.com/orders"),
            method: String::from("DELETE"),
            headers: vec![(String::from("Authorization"), String::from("Bearer tok"))],
            credentials: CorsCredentialsMode::Omit,
        };
        let wildcard_hdr = CorsPolicy::from_headers(&[
            ("Access-Control-Allow-Origin", "*"),
            ("Access-Control-Allow-Methods", "DELETE"),
            ("Access-Control-Allow-Headers", "*"),
        ]);
        assert_eq!(
            wildcard_hdr.evaluate_preflight(&req),
            CorsDecision::Rejected(CorsRejectionReason::HeaderNotAllowed(String::from(
                "authorization"
            )))
        );

        let valid = CorsPolicy::from_headers(&[
            ("Access-Control-Allow-Origin", "https://app.example.com"),
            ("Access-Control-Allow-Methods", "GET, DELETE"),
            ("Access-Control-Allow-Headers", "Authorization, Content-Type"),
            ("Access-Control-Max-Age", "600"),
        ]);
        assert!(matches!(valid.evaluate_preflight(&req), CorsDecision::Allowed { .. }));

        let mut cache = CorsPreflightCache::new();
        assert!(matches!(
            CorsPolicy::check_preflight_requirement(&req, Some(&cache), 1000),
            Some(CorsDecision::PreflightRequired { .. })
        ));
        cache.insert(&req, &valid, 1000);
        assert!(CorsPolicy::check_preflight_requirement(&req, Some(&cache), 1599).is_none());
        assert!(matches!(
            CorsPolicy::check_preflight_requirement(&req, Some(&cache), 1600),
            Some(CorsDecision::PreflightRequired { .. })
        ));
    }

    #[test]
    fn test_csp_nonce_hash_and_violation_report() {
        let policy = CspPolicy::parse(
            "default-src 'self'; script-src 'nonce-R4nd0m' 'sha256-abc123==' 'unsafe-inline'",
        );
        let ok_nonce = CspCheckContext {
            document_url: "https://site.example/index.html",
            nonce: Some("R4nd0m"),
            is_inline: true,
            ..Default::default()
        };
        assert!(policy.check(CspDirective::ScriptSrc, &ok_nonce).is_ok());

        let hashes = [(CspHashAlgorithm::Sha256, "abc123==")];
        let ok_hash = CspCheckContext {
            document_url: "https://site.example/index.html",
            hashes: &hashes,
            is_inline: true,
            ..Default::default()
        };
        assert!(policy.check(CspDirective::ScriptSrc, &ok_hash).is_ok());

        let bad_inline = CspCheckContext {
            document_url: "https://site.example/index.html",
            is_inline: true,
            ..Default::default()
        };
        let report = policy.check(CspDirective::ScriptSrc, &bad_inline).unwrap_err();
        assert_eq!(report.violated_directive, "script-src");
        assert_eq!(report.blocked_uri, "inline");
        let json = report.to_json();
        assert!(json.contains("\"violated-directive\":\"script-src\""));
        assert!(json.contains("\"blocked-uri\":\"inline\""));
    }

    #[test]
    fn test_csp_none_default_fallback_wildcards_and_upgrade() {
        let policy = CspPolicy::parse(
            "default-src https: *.cdn.example.com; object-src 'none'; upgrade-insecure-requests",
        );
        let obj_ctx = CspCheckContext {
            document_url: "https://app.example.com/",
            resource_url: Some("https://app.example.com/flash.swf"),
            ..Default::default()
        };
        assert!(policy.check(CspDirective::ObjectSrc, &obj_ctx).is_err());

        let img_ok = CspCheckContext {
            document_url: "https://app.example.com/",
            resource_url: Some("https://img.cdn.example.com/logo.png"),
            ..Default::default()
        };
        assert!(policy.check(CspDirective::ImgSrc, &img_ok).is_ok());

        let img_bad = CspCheckContext {
            document_url: "https://app.example.com/",
            resource_url: Some("http://evil.invalid/pixel.gif"),
            ..Default::default()
        };
        let report = policy.check(CspDirective::ImgSrc, &img_bad).unwrap_err();
        assert_eq!(report.violated_directive, "default-src");
        assert_eq!(report.effective_directive, "img-src");

        let upgraded = policy.maybe_upgrade_url(&url("http://assets.example.com:80/a.js"));
        assert_eq!(upgraded.scheme, "https");
        assert_eq!(upgraded.port, None);
    }

    #[test]
    fn test_csp_frame_ancestors_and_strict_dynamic() {
        let no_fa = CspPolicy::parse("default-src 'none'");
        assert!(no_fa
            .check_frame_ancestors("https://widget.example/", &["https://parent.example/"])
            .is_ok());

        let with_fa = CspPolicy::parse("frame-ancestors 'self' https://trusted.example");
        assert!(with_fa
            .check_frame_ancestors("https://widget.example/embed", &["https://trusted.example/page"])
            .is_ok());
        assert!(with_fa
            .check_frame_ancestors(
                "https://widget.example/embed",
                &["https://trusted.example/page", "https://clickjack.evil/"]
            )
            .is_err());

        let sd = CspPolicy::parse("script-src 'nonce-xyz' 'strict-dynamic' https://cdn.example");
        let parser_script = CspCheckContext {
            document_url: "https://app.example/",
            resource_url: Some("https://cdn.example/lib.js"),
            is_parser_inserted: true,
            ..Default::default()
        };
        assert!(sd.check(CspDirective::ScriptSrc, &parser_script).is_err());
        assert!(sd
            .check(CspDirective::ScriptSrc, &CspCheckContext { is_parser_inserted: false, ..parser_script })
            .is_ok());
    }

    #[test]
    fn test_coop_coep_cross_origin_isolated_truth_table() {
        let cases = [
            (CoopPolicy::UnsafeNone, CoepPolicy::UnsafeNone, false),
            (CoopPolicy::UnsafeNone, CoepPolicy::RequireCorp, false),
            (CoopPolicy::UnsafeNone, CoepPolicy::Credentialless, false),
            (CoopPolicy::SameOriginAllowPopups, CoepPolicy::RequireCorp, false),
            (CoopPolicy::SameOrigin, CoepPolicy::UnsafeNone, false),
            (CoopPolicy::SameOrigin, CoepPolicy::RequireCorp, true),
            (CoopPolicy::SameOrigin, CoepPolicy::Credentialless, true),
        ];
        for (coop, coep, expected) in cases {
            assert_eq!(is_cross_origin_isolated(coop, coep), expected);
        }
        assert_eq!(CoopPolicy::parse("same-origin; report-to=\"coop\""), CoopPolicy::SameOrigin);
        assert_eq!(
            CoepPolicy::parse("credentialless; report-to=\"coep\""),
            CoepPolicy::Credentialless
        );
        assert!(can_unlock_shared_array_buffer(CoopPolicy::SameOrigin, CoepPolicy::RequireCorp, true));
        assert!(!can_unlock_shared_array_buffer(
            CoopPolicy::SameOrigin,
            CoepPolicy::RequireCorp,
            false
        ));
    }

    #[test]
    fn test_corp_and_coep_resource_blocking() {
        let app = origin("https://app.example.com");
        let sub = origin("https://cdn.example.com");
        let other = origin("https://thirdparty.net");
        let insecure_sub = origin("http://cdn.example.com");

        assert!(check_corp(&app, &app, Some(CorpPolicy::SameOrigin), CoepPolicy::UnsafeNone, false).is_ok());
        assert_eq!(
            check_corp(&app, &sub, Some(CorpPolicy::SameOrigin), CoepPolicy::UnsafeNone, false),
            Err(CorpBlockReason::SameOriginRequired)
        );
        assert!(check_corp(&app, &sub, Some(CorpPolicy::SameSite), CoepPolicy::UnsafeNone, false).is_ok());
        assert_eq!(
            check_corp(&app, &other, Some(CorpPolicy::SameSite), CoepPolicy::UnsafeNone, false),
            Err(CorpBlockReason::SameSiteRequired)
        );
        assert_eq!(
            check_corp(&app, &insecure_sub, Some(CorpPolicy::SameSite), CoepPolicy::UnsafeNone, false),
            Err(CorpBlockReason::SameSiteRequired)
        );
        assert_eq!(
            check_corp(&app, &other, None, CoepPolicy::RequireCorp, false),
            Err(CorpBlockReason::MissingCorpUnderRequireCorp)
        );
        assert!(
            check_corp(&app, &other, Some(CorpPolicy::CrossOrigin), CoepPolicy::RequireCorp, false)
                .is_ok()
        );
        assert!(check_corp(&app, &other, None, CoepPolicy::RequireCorp, true).is_ok());
    }

    #[test]
    fn test_chips_partitioned_cookie_isolation() {
        let mut jar = PartitionedCookieJar::new();
        let site_a = origin("https://site-a.example");
        let site_b = origin("https://site-b.example");
        let tracker_url = url("https://embed.tracker.net/widget");

        jar.set_cookie_header(
            "sid=alpha123; Secure; SameSite=None; Partitioned; Path=/",
            &site_a,
            &tracker_url,
            1000,
        )
        .unwrap();
        assert_eq!(
            jar.cookie_header_for_request(&site_a, &tracker_url, false, true, 1001).as_deref(),
            Some("sid=alpha123")
        );
        assert_eq!(jar.cookie_header_for_request(&site_b, &tracker_url, false, true, 1001), None);

        jar.set_cookie_header(
            "sid=beta456; Secure; SameSite=None; Partitioned; Path=/",
            &site_b,
            &tracker_url,
            1002,
        )
        .unwrap();
        assert_eq!(
            jar.cookie_header_for_request(&site_a, &tracker_url, false, true, 1003).as_deref(),
            Some("sid=alpha123")
        );
        assert_eq!(
            jar.cookie_header_for_request(&site_b, &tracker_url, false, true, 1003).as_deref(),
            Some("sid=beta456")
        );
    }

    #[test]
    fn test_cookie_samesite_and_secure_invariants() {
        let mut jar = PartitionedCookieJar::new();
        let top = origin("https://shop.example.com");
        let https_url = url("https://shop.example.com/checkout");
        let other_top = origin("https://blog.other.org");

        assert_eq!(
            jar.set_cookie_header("a=1; SameSite=None", &top, &https_url, 100),
            Err(CookieStoreError::SameSiteNoneRequiresSecure)
        );
        assert_eq!(
            jar.set_cookie_header("b=2; Partitioned", &top, &https_url, 100),
            Err(CookieStoreError::PartitionedRequiresSecure)
        );
        assert_eq!(
            jar.set_cookie_header(
                "__Host-tok=x; Secure; Domain=shop.example.com; Path=/",
                &top,
                &https_url,
                100
            ),
            Err(CookieStoreError::HostPrefixViolation)
        );

        jar.set_cookie_header("strict_c=1; SameSite=Strict; Path=/", &top, &https_url, 100).unwrap();
        jar.set_cookie_header("lax_c=2; SameSite=Lax; Path=/", &top, &https_url, 100).unwrap();

        assert_eq!(
            jar.cookie_header_for_request(&other_top, &https_url, true, true, 101).as_deref(),
            Some("lax_c=2")
        );
        assert_eq!(jar.cookie_header_for_request(&other_top, &https_url, false, true, 101), None);
        assert_eq!(
            jar.cookie_header_for_request(&top, &https_url, false, true, 101).as_deref(),
            Some("strict_c=1; lax_c=2")
        );
    }

    #[test]
    fn test_referrer_policy_and_downgrade_stripping() {
        let https_src = url("https://bank.example/account/123?secret=1#frag");
        let https_same = url("https://bank.example/transfer");
        let https_cross = url("https://cdn.other.org/asset.js");
        let http_downgrade = url("http://insecure.other.org/page");

        let default_rp = ReferrerPolicy::default();
        assert_eq!(default_rp, ReferrerPolicy::StrictOriginWhenCrossOrigin);
        assert_eq!(
            compute_referrer(default_rp, &https_src, &https_same).as_deref(),
            Some("https://bank.example/account/123?secret=1")
        );
        assert_eq!(
            compute_referrer(default_rp, &https_src, &https_cross).as_deref(),
            Some("https://bank.example/")
        );
        assert_eq!(compute_referrer(default_rp, &https_src, &http_downgrade), None);
        assert_eq!(compute_referrer(ReferrerPolicy::NoReferrer, &https_src, &https_same), None);
        assert_eq!(
            compute_referrer(ReferrerPolicy::Origin, &https_src, &http_downgrade).as_deref(),
            Some("https://bank.example/")
        );
        assert_eq!(
            compute_referrer(ReferrerPolicy::StrictOrigin, &https_src, &https_same).as_deref(),
            Some("https://bank.example/")
        );
        assert_eq!(
            compute_referrer(ReferrerPolicy::StrictOrigin, &https_src, &http_downgrade),
            None
        );
        assert_eq!(
            compute_referrer(ReferrerPolicy::SameOrigin, &https_src, &https_same).as_deref(),
            Some("https://bank.example/account/123?secret=1")
        );
        assert_eq!(compute_referrer(ReferrerPolicy::SameOrigin, &https_src, &https_cross), None);
        assert_eq!(
            ReferrerPolicy::parse("no-referrer, invalid-token, strict-origin"),
            Some(ReferrerPolicy::StrictOrigin)
        );
    }

    #[test]
    fn test_document_security_policy_facade() {
        let doc_url = url("https://app.kaleidoscope.dev/workspace?tab=1");
        let doc_policy = DocumentSecurityPolicy::from_response_headers(
            doc_url,
            &[
                ("Content-Security-Policy", "default-src 'self'"),
                ("Content-Security-Policy-Report-Only", "script-src 'nonce-only'"),
                ("Cross-Origin-Opener-Policy", "same-origin"),
                ("Cross-Origin-Embedder-Policy", "require-corp"),
                ("Referrer-Policy", "strict-origin-when-cross-origin"),
            ],
        );
        assert!(doc_policy.is_cross_origin_isolated());
        assert!(doc_policy.can_unlock_shared_array_buffer());
        assert_eq!(doc_policy.compute_referrer(&url("http://plain.example/")), None);
        assert_eq!(
            doc_policy.compute_referrer(&url("https://other.example/")).as_deref(),
            Some("https://app.kaleidoscope.dev/")
        );

        let ctx = CspCheckContext {
            document_url: "https://app.kaleidoscope.dev/workspace?tab=1",
            resource_url: Some("https://app.kaleidoscope.dev/app.js"),
            ..Default::default()
        };
        let reports = doc_policy.check_csp(CspDirective::ScriptSrc, &ctx);
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].disposition, CspDisposition::Report);
    }

    #[test]
    fn test_registrable_domain_uses_the_public_suffix_list() {
        assert_eq!(registrable_domain("alice.github.io"), "alice.github.io");
        assert_ne!(registrable_domain("alice.github.io"), registrable_domain("bob.github.io"));
        assert_eq!(registrable_domain("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(registrable_domain("www.example.com"), "example.com");
        assert_eq!(registrable_domain("github.io"), "github.io");
        assert_eq!(registrable_domain("192.168.0.1"), "192.168.0.1");
        assert!(!origin("https://alice.github.io").is_same_site(&origin("https://bob.github.io")));
        assert!(origin("https://a.example.com").is_same_site(&origin("https://b.example.com")));
        assert!(is_public_suffix("com") && is_public_suffix("co.uk") && is_public_suffix("github.io"));
        assert!(!is_public_suffix("example.com"));
    }

    #[test]
    fn test_partitioned_jar_rejects_public_suffix_domain_and_secure_shadowing() {
        let mut jar = PartitionedCookieJar::new();
        let top = origin("https://evil.com");
        assert_eq!(
            jar.set_cookie_header("x=1; Domain=com; Path=/", &top, &url("https://evil.com/"), 1000),
            Err(CookieStoreError::DomainMismatch)
        );
        assert_eq!(
            jar.set_cookie_header("x=1; Domain=github.io", &top, &url("https://alice.github.io/"), 1000),
            Err(CookieStoreError::DomainMismatch)
        );
        let site = origin("https://example.com");
        jar.set_cookie_header("sid=good; Secure; Path=/", &site, &url("https://example.com/"), 1000)
            .unwrap();
        assert_eq!(
            jar.set_cookie_header("sid=evil; Path=/app", &site, &url("http://example.com/app/x"), 1001),
            Err(CookieStoreError::SecureRequiresHttpsOrigin)
        );
    }
}
