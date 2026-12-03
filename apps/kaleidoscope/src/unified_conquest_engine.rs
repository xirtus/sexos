// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope Unified End-to-End Real-Web Page Engine (`#![no_std]` + `alloc`).
//!
//! Models and executes the complete 8-stage live navigation & rendering pipeline:
//! 1. **Stage 1 — Transport & Security Gate** ([`Stage1Transport`]): HSTS HTTP->HTTPS
//!    upgrade, TLS 1.3 ALPN (`h2`/`h3`), RFC 9111 HTTP cache (`Fresh`/`StaleWhileRevalidate`/`Miss`),
//!    and Content-Encoding decode budget (`brotli`/`zstd`/`gzip`).
//! 2. **Stage 2 — Policy & Isolation Gate** ([`Stage2Policy`]): CORS, CSP3, COOP/COEP
//!    (`crossOriginIsolated` -> unlocks `SharedArrayBuffer`), `X-Frame-Options`/`frame-ancestors`,
//!    and hardware PKU `SiteInstance` domain allocation (`pku_key: 1..=15`).
//! 3. **Stage 3 — HTML5 Parse & Preload** ([`Stage3Html5`]): HTML5 DOM parse, speculative
//!    preload extraction (`<script>`, `<link rel=stylesheet>`, `<img loading=eager>`), and
//!    `<template>`/`<svg>` namespace tracking.
//! 4. **Stage 4 — Style, Layout & Observers** ([`Stage4Layout`]): CSS4 selector & cascade
//!    resolution, Flexbox/Grid/Stacking-Context layout, sticky/scroll container clamping, and
//!    `IntersectionObserver` + `ResizeObserver` flush.
//! 5. **Stage 5 — JS/Wasm Execution & Event Loop** ([`Stage5Runtime`]): ES2024 script/module
//!    dispatch, Tier-2 SSA hot-loop tracking, WebAssembly instantiation (gated on CSP +
//!    COOP/COEP for SAB), and macrotask + microtask checkpoint draining.
//! 6. **Stage 6 — 3D, Canvas2D & 4K60 Media** ([`Stage6Media3d`]): WebGPU/WebGL2 draw
//!    submission, SVG2/Canvas2D command stream, and 4K60 ABR + EME ClearKey / `SXCH` Qupid
//!    Cinema offload hook.
//! 7. **Stage 7 — 240 Hz Compositor Present** ([`Stage7Present`]): `rAF` VSync batching
//!    (`4.16 ms` / `4_166 us` 240 Hz budget), damage-rect submission to `SexDisplay`, and
//!    per-stage microsecond telemetry ([`NavigationTimingReport`]).
//! 8. **Stage 8 — SPA Soft Navigation & BFCache** ([`KaleidoscopeEngine::navigate_spa`],
//!    [`KaleidoscopeEngine::go_back_bfcache`]): same-origin `pushState` & instant `0 ms` BFCache.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

// --- Constants & Core Types ---

pub const COMPOSITOR_VSYNC_HZ: u32 = 240;
pub const FRAME_BUDGET_240HZ_US: u32 = 4_166;
pub const SXCH_OFFLOAD_MAGIC: [u8; 4] = *b"SXCH";
pub const SXCH_OFFLOAD_VERSION: u16 = 1;
pub const TIER2_SSA_PROMOTION_THRESHOLD: u32 = 1_000;
pub const PKU_KEY_MIN: u8 = 1;
pub const PKU_KEY_MAX: u8 = 15;
const MAX_MICROTASKS_PER_CHECKPOINT: usize = 4_096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    InvalidUrl(String),
    TabNotFound(u64),
    DecodeBudgetExceeded { encoding: ContentEncoding, decoded_bytes: usize, limit_bytes: usize },
    DecodeExpansionRatioExceeded { encoding: ContentEncoding, ratio: u32, max_ratio: u32 },
    HstsDowngradeBlocked(String),
    FramingBlocked { reason: String },
    CrossOriginPushState { current_origin: String, target_origin: String },
    BfCacheUnavailable(String),
    NoHistoryToGoBack(u64),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(u) => write!(f, "invalid URL: {u}"),
            Self::TabNotFound(id) => write!(f, "tab {id} not found"),
            Self::DecodeBudgetExceeded { encoding, decoded_bytes, limit_bytes } => {
                write!(f, "{encoding:?} decode budget exceeded: {decoded_bytes} > {limit_bytes}")
            }
            Self::DecodeExpansionRatioExceeded { encoding, ratio, max_ratio } => {
                write!(f, "{encoding:?} expansion ratio exceeded: {ratio}x > {max_ratio}x")
            }
            Self::HstsDowngradeBlocked(h) => write!(f, "HSTS blocks plaintext HTTP to {h}"),
            Self::FramingBlocked { reason } => write!(f, "iframe framing blocked: {reason}"),
            Self::CrossOriginPushState { current_origin, target_origin } => {
                write!(f, "cross-origin pushState rejected: {current_origin} != {target_origin}")
            }
            Self::BfCacheUnavailable(r) => write!(f, "BFCache unavailable: {r}"),
            Self::NoHistoryToGoBack(id) => write!(f, "tab {id} has no prior history entry"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    pub fn parse(raw: &str) -> Result<Self, EngineError> {
        let trimmed = raw.trim();
        let (scheme, rest) = trimmed
            .split_once("://")
            .ok_or_else(|| EngineError::InvalidUrl(trimmed.to_string()))?;
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower != "http" && scheme_lower != "https" {
            return Err(EngineError::InvalidUrl(trimmed.to_string()));
        }
        let (before_frag, fragment) = match rest.split_once('#') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (rest, None),
        };
        let (before_query, query) = match before_frag.split_once('?') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (before_frag, None),
        };
        let (authority, path) = match before_query.split_once('/') {
            Some((a, b)) => (a, format!("/{b}")),
            None => (before_query, "/".to_string()),
        };
        if authority.is_empty() {
            return Err(EngineError::InvalidUrl(trimmed.to_string()));
        }
        let default_port = if scheme_lower == "https" { 443 } else { 80 };
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                let port = p.parse::<u16>().map_err(|_| EngineError::InvalidUrl(trimmed.to_string()))?;
                (h.to_ascii_lowercase(), port)
            }
            _ => (authority.to_ascii_lowercase(), default_port),
        };
        Ok(Self { scheme: scheme_lower, host, port, path, query, fragment })
    }

    pub fn origin(&self) -> Origin {
        Origin { scheme: self.scheme.clone(), host: self.host.clone(), port: self.port }
    }

    pub fn to_url_string(&self) -> String {
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        let mut out = if self.port == default_port {
            format!("{}://{}{}", self.scheme, self.host, self.path)
        } else {
            format!("{}://{}:{}{}", self.scheme, self.host, self.port, self.path)
        };
        if let Some(q) = &self.query { out.push('?'); out.push_str(q); }
        if let Some(f) = &self.fragment { out.push('#'); out.push_str(f); }
        out
    }

    pub fn upgraded_to_https(&self) -> Self {
        let mut next = self.clone();
        next.scheme = "https".to_string();
        if next.port == 80 { next.port = 443; }
        next
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin {
    pub fn serialize(&self) -> String {
        let default_port = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default_port {
            format!("{}://{}", self.scheme, self.host)
        } else {
            format!("{}://{}:{}", self.scheme, self.host, self.port)
        }
    }

    pub fn site_key(&self) -> String {
        let parts: Vec<&str> = self.host.split('.').collect();
        if parts.len() >= 2 {
            format!("{}://{}.{}", self.scheme, parts[parts.len() - 2], parts[parts.len() - 1])
        } else {
            self.serialize()
        }
    }
}

// --- Stage 1: Transport & Security Gate ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlpnProtocol { H3, H2, Http11 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentEncoding { Identity, Gzip, Brotli, Zstd }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheLookupStatus { Fresh, StaleWhileRevalidate, Miss, BypassedNoStore }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HstsEntry {
    pub max_age_secs: u64,
    pub include_subdomains: bool,
    pub preload: bool,
    pub expires_at_secs: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransportCapabilities {
    pub supports_tls13: bool,
    pub supports_h3: bool,
    pub supports_h2: bool,
    pub zero_rtt_enabled: bool,
}

impl Default for TransportCapabilities {
    fn default() -> Self {
        Self { supports_tls13: true, supports_h3: true, supports_h2: true, zero_rtt_enabled: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeBudget {
    pub max_decoded_bytes: usize,
    pub max_expansion_ratio: u32,
}

impl Default for DecodeBudget {
    fn default() -> Self { Self { max_decoded_bytes: 32 * 1024 * 1024, max_expansion_ratio: 100 } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpCacheEntry {
    pub url: String,
    pub stored_at_secs: u64,
    pub max_age_secs: u64,
    pub stale_while_revalidate_secs: u64,
    pub etag: Option<String>,
    pub body_len: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheControlDirectives {
    pub max_age_secs: Option<u64>,
    pub stale_while_revalidate_secs: Option<u64>,
    pub no_store: bool,
    pub no_cache: bool,
}

impl CacheControlDirectives {
    pub fn parse(header: &str) -> Self {
        let mut out = Self::default();
        for token in header.split(',') {
            let t = token.trim().to_ascii_lowercase();
            if t == "no-store" {
                out.no_store = true;
            } else if t == "no-cache" {
                out.no_cache = true;
            } else if let Some(val) = t.strip_prefix("max-age=") {
                if let Ok(n) = val.trim().parse::<u64>() { out.max_age_secs = Some(n); }
            } else if let Some(val) = t.strip_prefix("stale-while-revalidate=") {
                if let Ok(n) = val.trim().parse::<u64>() { out.stale_while_revalidate_secs = Some(n); }
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage1Report {
    pub requested_url: String,
    pub effective_url: String,
    pub hsts_upgraded: bool,
    pub tls13_active: bool,
    pub alpn: AlpnProtocol,
    pub cache_status: CacheLookupStatus,
    pub content_encoding: ContentEncoding,
    pub encoded_bytes: usize,
    pub decoded_bytes: usize,
    pub no_store: bool,
    pub duration_us: u32,
}

#[derive(Clone, Debug)]
pub struct Stage1Transport {
    hsts_store: BTreeMap<String, HstsEntry>,
    http_cache: BTreeMap<String, HttpCacheEntry>,
    pub decode_budget: DecodeBudget,
}

impl Default for Stage1Transport {
    fn default() -> Self { Self::new() }
}

impl Stage1Transport {
    pub fn new() -> Self {
        let mut hsts_store = BTreeMap::new();
        for host in ["youtube.com", "figma.com", "github.com", "secure.example"] {
            hsts_store.insert(
                host.to_string(),
                HstsEntry {
                    max_age_secs: 31_536_000,
                    include_subdomains: true,
                    preload: true,
                    expires_at_secs: u64::MAX,
                },
            );
        }
        Self { hsts_store, http_cache: BTreeMap::new(), decode_budget: DecodeBudget::default() }
    }

    pub fn register_hsts(&mut self, host: &str, max_age_secs: u64, include_subdomains: bool, now_secs: u64) {
        let key = host.to_ascii_lowercase();
        if max_age_secs == 0 {
            self.hsts_store.remove(&key);
        } else {
            self.hsts_store.insert(
                key,
                HstsEntry {
                    max_age_secs,
                    include_subdomains,
                    preload: false,
                    expires_at_secs: now_secs.saturating_add(max_age_secs),
                },
            );
        }
    }

    pub fn is_hsts_active(&self, host: &str, now_secs: u64) -> bool {
        let lower = host.to_ascii_lowercase();
        if let Some(entry) = self.hsts_store.get(&lower) {
            if entry.expires_at_secs >= now_secs { return true; }
        }
        let mut cursor = lower.as_str();
        while let Some((_, parent)) = cursor.split_once('.') {
            if let Some(entry) = self.hsts_store.get(parent) {
                if entry.include_subdomains && entry.expires_at_secs >= now_secs { return true; }
            }
            cursor = parent;
        }
        false
    }

    pub fn execute(
        &mut self,
        raw_url: &str,
        now_secs: u64,
        caps: TransportCapabilities,
        headers: &BTreeMap<String, String>,
        encoding: ContentEncoding,
        encoded_bytes: usize,
        decoded_bytes: usize,
    ) -> Result<(ParsedUrl, Stage1Report), EngineError> {
        let mut effective = ParsedUrl::parse(raw_url)?;
        let mut hsts_upgraded = false;
        if effective.scheme == "http" && self.is_hsts_active(&effective.host, now_secs) {
            if !caps.supports_tls13 {
                return Err(EngineError::HstsDowngradeBlocked(effective.host.clone()));
            }
            effective = effective.upgraded_to_https();
            hsts_upgraded = true;
        }

        let tls13_active = effective.scheme == "https" && caps.supports_tls13;
        let alpn = if tls13_active {
            if caps.supports_h3 { AlpnProtocol::H3 }
            else if caps.supports_h2 { AlpnProtocol::H2 }
            else { AlpnProtocol::Http11 }
        } else {
            AlpnProtocol::Http11
        };

        if tls13_active {
            if let Some(sts) = get_header_ci(headers, "strict-transport-security") {
                let lower = sts.to_ascii_lowercase();
                let mut max_age = 0u64;
                let include_sub = lower.contains("includesubdomains");
                for part in lower.split(';') {
                    if let Some(v) = part.trim().strip_prefix("max-age=") {
                        if let Ok(n) = v.trim().parse::<u64>() { max_age = n; }
                    }
                }
                if max_age > 0 { self.register_hsts(&effective.host, max_age, include_sub, now_secs); }
            }
        }

        if decoded_bytes > self.decode_budget.max_decoded_bytes {
            return Err(EngineError::DecodeBudgetExceeded {
                encoding, decoded_bytes, limit_bytes: self.decode_budget.max_decoded_bytes,
            });
        }
        if encoding != ContentEncoding::Identity && encoded_bytes > 0 {
            let ratio = (decoded_bytes / encoded_bytes) as u32;
            if ratio > self.decode_budget.max_expansion_ratio {
                return Err(EngineError::DecodeExpansionRatioExceeded {
                    encoding, ratio, max_ratio: self.decode_budget.max_expansion_ratio,
                });
            }
        }

        let cc = get_header_ci(headers, "cache-control")
            .map(CacheControlDirectives::parse)
            .unwrap_or_default();
        let effective_url_str = effective.to_url_string();

        let cache_status = if cc.no_store {
            self.http_cache.remove(&effective_url_str);
            CacheLookupStatus::BypassedNoStore
        } else if let Some(entry) = self.http_cache.get(&effective_url_str) {
            let age = now_secs.saturating_sub(entry.stored_at_secs);
            if !cc.no_cache && age <= entry.max_age_secs {
                CacheLookupStatus::Fresh
            } else if age <= entry.max_age_secs.saturating_add(entry.stale_while_revalidate_secs) {
                CacheLookupStatus::StaleWhileRevalidate
            } else {
                CacheLookupStatus::Miss
            }
        } else {
            CacheLookupStatus::Miss
        };

        if !cc.no_store && cache_status != CacheLookupStatus::Fresh {
            if let Some(max_age) = cc.max_age_secs {
                self.http_cache.insert(
                    effective_url_str.clone(),
                    HttpCacheEntry {
                        url: effective_url_str.clone(),
                        stored_at_secs: now_secs,
                        max_age_secs: max_age,
                        stale_while_revalidate_secs: cc.stale_while_revalidate_secs.unwrap_or(0),
                        etag: get_header_ci(headers, "etag").map(ToString::to_string),
                        body_len: decoded_bytes,
                    },
                );
            }
        }

        let duration_us = match cache_status {
            CacheLookupStatus::Fresh => 45,
            CacheLookupStatus::StaleWhileRevalidate => 95,
            CacheLookupStatus::Miss | CacheLookupStatus::BypassedNoStore => {
                let tls_cost = if !tls13_active { 120 }
                    else if caps.zero_rtt_enabled { 180 }
                    else if alpn == AlpnProtocol::H3 { 260 }
                    else { 340 };
                let decode_cost = match encoding {
                    ContentEncoding::Identity => 15,
                    ContentEncoding::Zstd => 35,
                    ContentEncoding::Brotli => 55,
                    ContentEncoding::Gzip => 45,
                };
                tls_cost + decode_cost + ((decoded_bytes / 16_384) as u32).min(400)
            }
        };

        Ok((effective, Stage1Report {
            requested_url: raw_url.to_string(),
            effective_url: effective_url_str,
            hsts_upgraded,
            tls13_active,
            alpn,
            cache_status,
            content_encoding: encoding,
            encoded_bytes,
            decoded_bytes,
            no_store: cc.no_store,
            duration_us,
        }))
    }
}

// --- Stage 2: Policy & Isolation Gate ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoopPolicy { UnsafeNone, SameOriginAllowPopups, SameOrigin }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoepPolicy { UnsafeNone, RequireCorp, Credentialless }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XFrameOptions { Allow, Deny, SameOrigin }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CspPolicy {
    pub raw: Option<String>,
    pub default_src: Vec<String>,
    pub script_src: Vec<String>,
    pub frame_ancestors: Vec<String>,
}

impl CspPolicy {
    pub fn parse(header: &str) -> Self {
        let mut policy = Self { raw: Some(header.to_string()), ..Self::default() };
        for directive in header.split(';') {
            let mut parts = directive.trim().split_whitespace();
            let Some(name) = parts.next() else { continue; };
            let values: Vec<String> = parts.map(ToString::to_string).collect();
            match name.to_ascii_lowercase().as_str() {
                "default-src" => policy.default_src = values,
                "script-src" => policy.script_src = values,
                "frame-ancestors" => policy.frame_ancestors = values,
                _ => {}
            }
        }
        policy
    }

    fn effective_script_src(&self) -> &[String] {
        if !self.script_src.is_empty() { &self.script_src } else { &self.default_src }
    }

    pub fn allows_inline_script(&self, nonce: Option<&str>) -> bool {
        let sources = self.effective_script_src();
        if sources.is_empty() { return true; }
        for src in sources {
            if src.eq_ignore_ascii_case("'unsafe-inline'") { return true; }
            if let Some(n) = nonce {
                if src == &format!("'nonce-{n}'") { return true; }
            }
        }
        false
    }

    pub fn allows_external_script(&self, doc_origin: &Origin, script_url: &str) -> bool {
        let sources = self.effective_script_src();
        if sources.is_empty() { return true; }
        let target_origin = if script_url.starts_with("http://") || script_url.starts_with("https://") {
            ParsedUrl::parse(script_url).ok().map(|u| u.origin())
        } else {
            Some(doc_origin.clone())
        };
        for src in sources {
            let lower = src.to_ascii_lowercase();
            if lower == "'none'" { return false; }
            if lower == "*" { return true; }
            if lower == "'self'" {
                if target_origin.as_ref() == Some(doc_origin) { return true; }
            } else if lower == "https:" {
                if target_origin.as_ref().map(|o| o.scheme.as_str()) == Some("https") { return true; }
            } else if let Some(ref orig) = target_origin {
                if orig.serialize().eq_ignore_ascii_case(&lower) || orig.host.eq_ignore_ascii_case(&lower) {
                    return true;
                }
            }
        }
        false
    }

    pub fn allows_wasm_eval(&self) -> bool {
        let sources = self.effective_script_src();
        if sources.is_empty() { return true; }
        sources.iter().any(|s| {
            let l = s.to_ascii_lowercase();
            l == "'wasm-unsafe-eval'" || l == "'unsafe-eval'"
        })
    }

    pub fn allows_frame_ancestor(&self, doc_origin: &Origin, parent_origin: &Origin) -> Option<bool> {
        if self.frame_ancestors.is_empty() { return None; }
        for src in &self.frame_ancestors {
            let lower = src.to_ascii_lowercase();
            if lower == "'none'" { return Some(false); }
            if lower == "*" { return Some(true); }
            if lower == "'self'" && doc_origin == parent_origin { return Some(true); }
            if parent_origin.serialize().eq_ignore_ascii_case(&lower) { return Some(true); }
        }
        Some(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CspViolation {
    pub directive: String,
    pub blocked_uri: String,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct SiteInstanceAllocator {
    site_to_instance: BTreeMap<String, (u64, u8)>,
    next_instance_id: u64,
    next_pku_key: u8,
}

impl Default for SiteInstanceAllocator {
    fn default() -> Self { Self::new() }
}

impl SiteInstanceAllocator {
    pub fn new() -> Self {
        Self { site_to_instance: BTreeMap::new(), next_instance_id: 1, next_pku_key: PKU_KEY_MIN }
    }

    pub fn allocate(&mut self, origin: &Origin, cross_origin_isolated: bool, exclude_pku_key: Option<u8>) -> (u64, u8) {
        let key_str = if cross_origin_isolated {
            format!("coi:{}", origin.serialize())
        } else {
            origin.site_key()
        };
        if let Some(&(inst_id, pku)) = self.site_to_instance.get(&key_str) {
            if exclude_pku_key != Some(pku) { return (inst_id, pku); }
        }
        let mut candidate = self.next_pku_key;
        if exclude_pku_key == Some(candidate) {
            candidate = if candidate >= PKU_KEY_MAX { PKU_KEY_MIN } else { candidate + 1 };
        }
        self.next_pku_key = if candidate >= PKU_KEY_MAX { PKU_KEY_MIN } else { candidate + 1 };
        let inst_id = self.next_instance_id;
        self.next_instance_id += 1;
        self.site_to_instance.insert(key_str, (inst_id, candidate));
        (inst_id, candidate)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage2Report {
    pub origin: Origin,
    pub coop: CoopPolicy,
    pub coep: CoepPolicy,
    pub cross_origin_isolated: bool,
    pub shared_array_buffer_unlocked: bool,
    pub x_frame_options: XFrameOptions,
    pub framing_allowed: bool,
    pub cors_allowed: bool,
    pub csp_policy: CspPolicy,
    pub site_instance_id: u64,
    pub pku_key: u8,
    pub duration_us: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Stage2Policy {
    pub allocator: SiteInstanceAllocator,
}

impl Stage2Policy {
    pub fn new() -> Self { Self { allocator: SiteInstanceAllocator::new() } }

    pub fn check_cors(
        request_origin: &Origin,
        resource_origin: &Origin,
        headers: &BTreeMap<String, String>,
        with_credentials: bool,
    ) -> bool {
        if request_origin == resource_origin { return true; }
        let Some(acao) = get_header_ci(headers, "access-control-allow-origin") else { return false; };
        let acao_trim = acao.trim();
        if acao_trim == "*" { return !with_credentials; }
        if !acao_trim.eq_ignore_ascii_case(&request_origin.serialize()) { return false; }
        if with_credentials {
            get_header_ci(headers, "access-control-allow-credentials")
                .map(|v| v.trim().eq_ignore_ascii_case("true"))
                .unwrap_or(false)
        } else {
            true
        }
    }

    pub fn execute(
        &mut self,
        origin: &Origin,
        headers: &BTreeMap<String, String>,
        parent_context: Option<(&Origin, u8)>,
    ) -> Result<Stage2Report, EngineError> {
        let coop = match get_header_ci(headers, "cross-origin-opener-policy")
            .map(|v| v.trim().to_ascii_lowercase()).as_deref()
        {
            Some("same-origin") => CoopPolicy::SameOrigin,
            Some("same-origin-allow-popups") => CoopPolicy::SameOriginAllowPopups,
            _ => CoopPolicy::UnsafeNone,
        };
        let coep = match get_header_ci(headers, "cross-origin-embedder-policy")
            .map(|v| v.trim().to_ascii_lowercase()).as_deref()
        {
            Some("require-corp") => CoepPolicy::RequireCorp,
            Some("credentialless") => CoepPolicy::Credentialless,
            _ => CoepPolicy::UnsafeNone,
        };
        let cross_origin_isolated =
            coop == CoopPolicy::SameOrigin && matches!(coep, CoepPolicy::RequireCorp | CoepPolicy::Credentialless);
        let shared_array_buffer_unlocked = cross_origin_isolated;

        let csp_policy = get_header_ci(headers, "content-security-policy")
            .map(CspPolicy::parse)
            .unwrap_or_default();
        let x_frame_options = match get_header_ci(headers, "x-frame-options")
            .map(|v| v.trim().to_ascii_lowercase()).as_deref()
        {
            Some("deny") => XFrameOptions::Deny,
            Some("sameorigin") => XFrameOptions::SameOrigin,
            _ => XFrameOptions::Allow,
        };

        let framing_allowed = if let Some((parent_origin, _)) = parent_context {
            if let Some(allowed) = csp_policy.allows_frame_ancestor(origin, parent_origin) {
                allowed
            } else {
                match x_frame_options {
                    XFrameOptions::Allow => true,
                    XFrameOptions::Deny => false,
                    XFrameOptions::SameOrigin => parent_origin == origin,
                }
            }
        } else {
            true
        };
        if !framing_allowed {
            return Err(EngineError::FramingBlocked {
                reason: format!("origin {} refused framing", origin.serialize()),
            });
        }

        let cors_allowed = parent_context
            .map(|(p, _)| Self::check_cors(p, origin, headers, false))
            .unwrap_or(true);
        let exclude_pku = parent_context.and_then(|(p_orig, p_pku)| {
            if p_orig != origin { Some(p_pku) } else { None }
        });
        let (site_instance_id, pku_key) = self.allocator.allocate(origin, cross_origin_isolated, exclude_pku);

        Ok(Stage2Report {
            origin: origin.clone(),
            coop,
            coep,
            cross_origin_isolated,
            shared_array_buffer_unlocked,
            x_frame_options,
            framing_allowed,
            cors_allowed,
            csp_policy,
            site_instance_id,
            pku_key,
            duration_us: 65,
        })
    }
}

// --- Stage 3: HTML5 Parse & Preload ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HtmlNamespace { Html, Svg, MathMl }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreloadKind { Script, Stylesheet, ImageEager, PreloadHint }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreloadResource { pub kind: PreloadKind, pub href: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedScript {
    pub src: Option<String>,
    pub inline_code: String,
    pub is_module: bool,
    pub nonce: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomNode {
    pub id: usize,
    pub tag: String,
    pub namespace: HtmlNamespace,
    pub in_template: bool,
    pub attrs: BTreeMap<String, String>,
    pub text: String,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DomDocument { pub nodes: Vec<DomNode>, pub title: String }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage3Report {
    pub document: DomDocument,
    pub preloads: Vec<PreloadResource>,
    pub scripts: Vec<ParsedScript>,
    pub style_blocks: Vec<String>,
    pub iframe_srcs: Vec<String>,
    pub svg_node_count: usize,
    pub template_count: usize,
    pub canvas_count: usize,
    pub video_count: usize,
    pub duration_us: u32,
}

pub struct Stage3Html5;

impl Stage3Html5 {
    pub fn execute(html: &str) -> Stage3Report {
        let mut doc = DomDocument::default();
        doc.nodes.push(DomNode {
            id: 0,
            tag: "#document".to_string(),
            namespace: HtmlNamespace::Html,
            in_template: false,
            attrs: BTreeMap::new(),
            text: String::new(),
            parent: None,
            children: Vec::new(),
        });

        let (mut preloads, mut scripts, mut style_blocks, mut iframe_srcs) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut svg_node_count, mut template_count, mut canvas_count, mut video_count) = (0, 0, 0, 0);
        let mut stack: Vec<(usize, String, HtmlNamespace, bool)> =
            vec![(0, "#document".to_string(), HtmlNamespace::Html, false)];

        let bytes = html.as_bytes();
        let len = bytes.len();
        let mut pos = 0usize;

        while pos < len {
            if bytes[pos] == b'<' {
                if html[pos..].starts_with("<!--") {
                    if let Some(end) = html[pos + 4..].find("-->") { pos += 4 + end + 3; continue; }
                    break;
                }
                if html[pos..].starts_with("<!") || html[pos..].starts_with("<?") {
                    if let Some(end) = html[pos..].find('>') { pos += end + 1; continue; }
                    break;
                }
                let Some(close_rel) = html[pos..].find('>') else { break; };
                let tag_inner = html[pos + 1..pos + close_rel].trim();
                pos += close_rel + 1;
                if tag_inner.is_empty() { continue; }

                if let Some(close_name) = tag_inner.strip_prefix('/') {
                    let close_lower = close_name.trim().to_ascii_lowercase();
                    if let Some(idx) = stack.iter().rposition(|(_, t, _, _)| t == &close_lower) {
                        if idx > 0 { stack.truncate(idx); }
                    }
                    continue;
                }

                let self_closing = tag_inner.ends_with('/');
                let clean_inner = tag_inner.trim_end_matches('/').trim();
                let (raw_tag, attr_str) = match clean_inner.find(|c: char| c.is_ascii_whitespace()) {
                    Some(i) => (&clean_inner[..i], &clean_inner[i..]),
                    None => (clean_inner, ""),
                };
                let tag = raw_tag.to_ascii_lowercase();
                let attrs = parse_html_attrs(attr_str);
                let (parent_id, _, parent_ns, parent_in_template) =
                    stack.last().cloned().unwrap_or((0, String::new(), HtmlNamespace::Html, false));

                let ns = if tag == "svg" { HtmlNamespace::Svg }
                    else if tag == "math" { HtmlNamespace::MathMl }
                    else { parent_ns };
                let in_template = parent_in_template || tag == "template";
                if ns == HtmlNamespace::Svg { svg_node_count += 1; }
                if tag == "template" { template_count += 1; }
                if tag == "canvas" && !in_template { canvas_count += 1; }
                if tag == "video" && !in_template { video_count += 1; }

                let node_id = doc.nodes.len();
                doc.nodes.push(DomNode {
                    id: node_id, tag: tag.clone(), namespace: ns, in_template,
                    attrs: attrs.clone(), text: String::new(), parent: Some(parent_id), children: Vec::new(),
                });
                doc.nodes[parent_id].children.push(node_id);

                if (tag == "script" || tag == "style" || tag == "title") && !self_closing {
                    let end_marker = format!("</{tag}>");
                    let raw_body = if let Some(rel_end) = find_ascii_ci(&html[pos..], &end_marker) {
                        let body = html[pos..pos + rel_end].to_string();
                        pos += rel_end + end_marker.len();
                        body
                    } else {
                        String::new()
                    };
                    doc.nodes[node_id].text = raw_body.clone();
                    if !in_template {
                        if tag == "title" && doc.title.is_empty() {
                            doc.title = raw_body.trim().to_string();
                        } else if tag == "style" {
                            style_blocks.push(raw_body);
                        } else if tag == "script" {
                            let src = attrs.get("src").cloned();
                            if let Some(ref s) = src {
                                preloads.push(PreloadResource { kind: PreloadKind::Script, href: s.clone() });
                            }
                            scripts.push(ParsedScript {
                                src,
                                inline_code: raw_body,
                                is_module: attrs.get("type").map(|v| v.eq_ignore_ascii_case("module")).unwrap_or(false),
                                nonce: attrs.get("nonce").cloned(),
                            });
                        }
                    }
                    continue;
                }

                if !in_template {
                    if tag == "link" {
                        let rel = attrs.get("rel").map(|s| s.to_ascii_lowercase());
                        if let Some(href) = attrs.get("href") {
                            match rel.as_deref() {
                                Some("stylesheet") => preloads.push(PreloadResource { kind: PreloadKind::Stylesheet, href: href.clone() }),
                                Some("preload") => preloads.push(PreloadResource { kind: PreloadKind::PreloadHint, href: href.clone() }),
                                _ => {}
                            }
                        }
                    } else if tag == "img" {
                        let loading = attrs.get("loading").map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "eager".to_string());
                        if loading != "lazy" {
                            if let Some(src) = attrs.get("src") {
                                preloads.push(PreloadResource { kind: PreloadKind::ImageEager, href: src.clone() });
                            }
                        }
                    } else if tag == "iframe" {
                        if let Some(src) = attrs.get("src") { iframe_srcs.push(src.clone()); }
                    }
                }

                let is_void = matches!(
                    tag.as_str(),
                    "area" | "base" | "br" | "col" | "embed" | "hr" | "img"
                    | "input" | "link" | "meta" | "param" | "source" | "track" | "wbr"
                );
                if !self_closing && !is_void { stack.push((node_id, tag, ns, in_template)); }
            } else {
                let next_lt = html[pos..].find('<').map(|i| pos + i).unwrap_or(len);
                let txt = html[pos..next_lt].trim();
                if !txt.is_empty() {
                    if let Some(&(parent_id, _, _, _)) = stack.last() {
                        if !doc.nodes[parent_id].text.is_empty() { doc.nodes[parent_id].text.push(' '); }
                        doc.nodes[parent_id].text.push_str(txt);
                    }
                }
                pos = next_lt;
            }
        }

        let duration_us = 90 + (doc.nodes.len() as u32) * 8;
        Stage3Report {
            document: doc, preloads, scripts, style_blocks, iframe_srcs,
            svg_node_count, template_count, canvas_count, video_count, duration_us,
        }
    }
}

fn parse_html_attrs(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let (bytes, len) = (input.as_bytes(), input.len());
    let mut i = 0usize;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() { i += 1; }
        if i >= len { break; }
        let start = i;
        while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' { i += 1; }
        let name = input[start..i].to_ascii_lowercase();
        if name.is_empty() { i += 1; continue; }
        while i < len && bytes[i].is_ascii_whitespace() { i += 1; }
        if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() { i += 1; }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                while i < len && bytes[i] != q { i += 1; }
                map.insert(name, input[vs..i].to_string());
                if i < len { i += 1; }
            } else {
                let vs = i;
                while i < len && !bytes[i].is_ascii_whitespace() { i += 1; }
                map.insert(name, input[vs..i].to_string());
            }
        } else {
            map.insert(name, String::new());
        }
    }
    map
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() || n.len() > h.len() { return None; }
    (0..=(h.len() - n.len())).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

// --- Stage 4: Style, Layout & Observers ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayMode { Block, Flex, Grid, Inline, None }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionMode { Static, Relative, Absolute, Fixed, Sticky }

#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    pub display: DisplayMode,
    pub position: PositionMode,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub top: Option<f32>,
    pub gap: f32,
    pub grid_columns: u32,
    pub z_index: i32,
    pub opacity: f32,
    pub overflow_scroll: bool,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            display: DisplayMode::Block, position: PositionMode::Static,
            width: None, height: None, top: None, gap: 0.0,
            grid_columns: 1, z_index: 0, opacity: 1.0, overflow_scroll: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutBox {
    pub node_id: usize,
    pub tag: String,
    pub id_attr: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub display: DisplayMode,
    pub position: PositionMode,
    pub z_index: i32,
    pub creates_stacking_context: bool,
    pub sticky_clamped: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntersectionEntry { pub target_id: String, pub is_intersecting: bool, pub intersection_ratio: f32 }

#[derive(Clone, Debug, PartialEq)]
pub struct ResizeEntry { pub target_id: String, pub width: f32, pub height: f32 }

#[derive(Clone, Debug)]
struct CssRule {
    selector: String,
    specificity: (u32, u32, u32),
    declarations: Vec<(String, String, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stage4Report {
    pub styled_node_count: usize,
    pub layout_boxes: Vec<LayoutBox>,
    pub stacking_context_count: usize,
    pub sticky_clamped_count: usize,
    pub clamped_scroll_y: f32,
    pub intersection_entries: Vec<IntersectionEntry>,
    pub resize_entries: Vec<ResizeEntry>,
    pub duration_us: u32,
}

pub struct Stage4Layout;

impl Stage4Layout {
    #[allow(clippy::too_many_arguments)]
    pub fn execute(
        doc: &DomDocument,
        style_blocks: &[String],
        viewport_w: f32,
        viewport_h: f32,
        scroll_y: f32,
        observed_intersections: &[String],
        observed_resizes: &[String],
        prev_resize_sizes: &mut BTreeMap<String, (f32, f32)>,
    ) -> Stage4Report {
        let mut rules = Vec::new();
        for block in style_blocks { parse_css_rules(block, &mut rules); }

        let mut styles: BTreeMap<usize, ComputedStyle> = BTreeMap::new();
        for node in &doc.nodes {
            if node.tag == "#document" || node.in_template { continue; }
            if matches!(node.tag.as_str(), "head" | "meta" | "title" | "link" | "style" | "script" | "template") {
                continue;
            }
            styles.insert(node.id, compute_node_style(node, &rules));
        }

        let mut boxes = Vec::new();
        let (mut cursor_y, mut flex_x) = (0.0f32, 0.0f32);
        let mut in_flex_parent: Option<(usize, f32)> = None;
        let mut in_grid_parent: Option<(usize, u32, f32, u32)> = None;
        let mut stacking_context_count = 0usize;

        for node in &doc.nodes {
            let Some(st) = styles.get(&node.id) else { continue; };
            if st.display == DisplayMode::None { continue; }

            let (mut x, mut y) = (0.0f32, cursor_y);
            let default_w = match node.tag.as_str() { "canvas" | "video" => 640.0, _ => viewport_w };
            let default_h = match node.tag.as_str() { "canvas" | "video" => 360.0, "header" | "nav" => 64.0, _ => 48.0 };
            let mut width = st.width.unwrap_or(default_w).min(viewport_w);
            let height = st.height.unwrap_or(default_h);

            if let Some((pid, gap)) = in_flex_parent {
                if node.parent == Some(pid) { x = flex_x; flex_x += width + gap; } else { in_flex_parent = None; }
            }
            if let Some((pid, cols, gap, ref mut item_idx)) = in_grid_parent {
                if node.parent == Some(pid) {
                    let (col, row) = (*item_idx % cols.max(1), *item_idx / cols.max(1));
                    let col_w = ((viewport_w - gap * (cols.saturating_sub(1) as f32)) / (cols.max(1) as f32)).max(1.0);
                    width = st.width.unwrap_or(col_w);
                    x = (col as f32) * (col_w + gap);
                    y = cursor_y + (row as f32) * (height + gap);
                    *item_idx += 1;
                } else {
                    in_grid_parent = None;
                }
            }

            if st.display == DisplayMode::Flex {
                in_flex_parent = Some((node.id, st.gap));
                flex_x = 0.0;
            } else if st.display == DisplayMode::Grid {
                in_grid_parent = Some((node.id, st.grid_columns.max(1), st.gap, 0));
            }

            let creates_stacking_context = st.z_index != 0
                || st.opacity < 1.0
                || matches!(st.position, PositionMode::Fixed | PositionMode::Sticky);
            if creates_stacking_context { stacking_context_count += 1; }

            boxes.push(LayoutBox {
                node_id: node.id, tag: node.tag.clone(), id_attr: node.attrs.get("id").cloned(),
                x, y, width, height, display: st.display, position: st.position,
                z_index: st.z_index, creates_stacking_context, sticky_clamped: false,
            });
            if in_flex_parent.map(|(p, _)| p) != node.parent && in_grid_parent.map(|(p, _, _, _)| p) != node.parent {
                cursor_y += height;
            }
        }

        let content_height = boxes.iter().map(|b| b.y + b.height).fold(0.0f32, f32::max);
        let clamped_scroll_y = scroll_y.clamp(0.0, (content_height - viewport_h).max(0.0));

        let mut sticky_clamped_count = 0usize;
        for b in &mut boxes {
            if b.position == PositionMode::Sticky {
                let min_sticky_y = clamped_scroll_y + styles.get(&b.node_id).and_then(|s| s.top).unwrap_or(0.0);
                if b.y < min_sticky_y {
                    b.y = min_sticky_y;
                    b.sticky_clamped = true;
                    sticky_clamped_count += 1;
                }
            }
        }

        let mut intersection_entries = Vec::new();
        for target in observed_intersections {
            if let Some(b) = boxes.iter().find(|b| b.id_attr.as_deref() == Some(target.as_str())) {
                let vis_h = ((b.y + b.height).min(clamped_scroll_y + viewport_h) - b.y.max(clamped_scroll_y)).max(0.0);
                let ratio = if b.height > 0.0 { (vis_h / b.height).clamp(0.0, 1.0) } else { 0.0 };
                intersection_entries.push(IntersectionEntry {
                    target_id: target.clone(), is_intersecting: ratio > 0.0, intersection_ratio: ratio,
                });
            }
        }

        let mut resize_entries = Vec::new();
        for target in observed_resizes {
            if let Some(b) = boxes.iter().find(|b| b.id_attr.as_deref() == Some(target.as_str())) {
                if prev_resize_sizes.get(target).copied() != Some((b.width, b.height)) {
                    prev_resize_sizes.insert(target.clone(), (b.width, b.height));
                    resize_entries.push(ResizeEntry { target_id: target.clone(), width: b.width, height: b.height });
                }
            }
        }

        let duration_us = 110 + (boxes.len() as u32) * 14;
        Stage4Report {
            styled_node_count: styles.len(), layout_boxes: boxes, stacking_context_count,
            sticky_clamped_count, clamped_scroll_y, intersection_entries, resize_entries, duration_us,
        }
    }
}

fn parse_css_rules(css: &str, out: &mut Vec<CssRule>) {
    let mut rest = css;
    while let Some(open) = rest.find('{') {
        let selector_part = rest[..open].trim();
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find('}') else { break; };
        let decls = parse_css_declarations(&after_open[..close]);
        rest = &after_open[close + 1..];
        for sel in selector_part.split(',') {
            let s = sel.trim();
            if !s.is_empty() {
                out.push(CssRule { selector: s.to_string(), specificity: css_specificity(s), declarations: decls.clone() });
            }
        }
    }
}

fn parse_css_declarations(decls: &str) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for item in decls.split(';') {
        let Some((prop, val)) = item.split_once(':') else { continue; };
        let p = prop.trim().to_ascii_lowercase();
        let v_raw = val.trim();
        let (v, imp) = match v_raw.strip_suffix("!important") {
            Some(s) => (s.trim().to_string(), true),
            None => (v_raw.to_string(), false),
        };
        if !p.is_empty() && !v.is_empty() { out.push((p, v, imp)); }
    }
    out
}

fn css_specificity(selector: &str) -> (u32, u32, u32) {
    let (mut ids, mut classes, mut tags) = (0, 0, 0);
    for part in selector.split_whitespace() {
        if part.starts_with('#') { ids += 1; }
        else if part.starts_with('.') || part.starts_with('[') { classes += 1; }
        else if part != "*" { tags += 1; }
    }
    (ids, classes, tags)
}

fn selector_matches_node(selector: &str, node: &DomNode) -> bool {
    let last = selector.split_whitespace().last().unwrap_or("");
    if last == "*" { return true; }
    if let Some(id_name) = last.strip_prefix('#') {
        return node.attrs.get("id").map(|s| s.as_str()) == Some(id_name);
    }
    if let Some(cls_name) = last.strip_prefix('.') {
        return node.attrs.get("class").map(|c| c.split_whitespace().any(|w| w == cls_name)).unwrap_or(false);
    }
    node.tag.eq_ignore_ascii_case(last)
}

fn compute_node_style(node: &DomNode, rules: &[CssRule]) -> ComputedStyle {
    let mut winning: BTreeMap<String, (bool, (u32, u32, u32), usize, String)> = BTreeMap::new();
    for (idx, rule) in rules.iter().enumerate() {
        if !selector_matches_node(&rule.selector, node) { continue; }
        for (prop, val, important) in &rule.declarations {
            let key = (*important, rule.specificity, idx);
            if winning.get(prop).map(|&(i, s, o, _)| key >= (i, s, o)).unwrap_or(true) {
                winning.insert(prop.clone(), (*important, rule.specificity, idx, val.clone()));
            }
        }
    }
    if let Some(inline) = node.attrs.get("style") {
        for (prop, val, important) in parse_css_declarations(inline) {
            let key = (important, (1000, 0, 0), usize::MAX);
            if winning.get(&prop).map(|&(i, s, o, _)| key >= (i, s, o)).unwrap_or(true) {
                winning.insert(prop, (important, (1000, 0, 0), usize::MAX, val));
            }
        }
    }

    let mut st = ComputedStyle::default();
    for (prop, (_, _, _, val)) in winning {
        match prop.as_str() {
            "display" => st.display = match val.to_ascii_lowercase().as_str() {
                "flex" => DisplayMode::Flex, "grid" => DisplayMode::Grid,
                "inline" => DisplayMode::Inline, "none" => DisplayMode::None, _ => DisplayMode::Block,
            },
            "position" => st.position = match val.to_ascii_lowercase().as_str() {
                "relative" => PositionMode::Relative, "absolute" => PositionMode::Absolute,
                "fixed" => PositionMode::Fixed, "sticky" => PositionMode::Sticky, _ => PositionMode::Static,
            },
            "width" => st.width = parse_px(&val),
            "height" => st.height = parse_px(&val),
            "top" => st.top = parse_px(&val),
            "gap" => if let Some(px) = parse_px(&val) { st.gap = px; },
            "grid-template-columns" => st.grid_columns = (val.split_whitespace().count() as u32).max(1),
            "z-index" => if let Ok(z) = val.parse::<i32>() { st.z_index = z; },
            "opacity" => if let Ok(o) = val.parse::<f32>() { st.opacity = o.clamp(0.0, 1.0); },
            "overflow" | "overflow-y" => {
                let l = val.to_ascii_lowercase();
                st.overflow_scroll = l == "scroll" || l == "auto";
            }
            _ => {}
        }
    }
    st
}

fn parse_px(val: &str) -> Option<f32> { val.trim().trim_end_matches("px").parse::<f32>().ok() }

// --- Stage 5: JS/Wasm Execution & Event Loop ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitTier { Interpreter, Baseline, Tier2Ssa }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotLoopProfile { pub label: String, pub iterations: u32, pub tier: JitTier }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WasmModuleRequest {
    pub name: String,
    pub byte_len: usize,
    pub requires_shared_memory: bool,
    pub uses_simd: bool,
    pub uses_threads: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmInstantiationOutcome {
    Instantiated { name: String, shared_memory_enabled: bool },
    BlockedByCsp { name: String },
    BlockedMissingCrossOriginIsolation { name: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Macrotask { pub label: String, pub enqueued_microtasks: Vec<String> }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage5Report {
    pub executed_classic_scripts: usize,
    pub executed_es2024_modules: usize,
    pub csp_blocked_scripts: usize,
    pub csp_violations: Vec<CspViolation>,
    pub hot_loops: Vec<HotLoopProfile>,
    pub tier2_ssa_promotions: usize,
    pub wasm_outcomes: Vec<WasmInstantiationOutcome>,
    pub macrotasks_drained: usize,
    pub microtasks_drained: usize,
    pub execution_trace: Vec<String>,
    pub duration_us: u32,
}

pub struct Stage5Runtime;

impl Stage5Runtime {
    pub fn execute(
        doc_origin: &Origin,
        policy: &Stage2Report,
        scripts: &[ParsedScript],
        hot_loop_hints: &[(String, u32)],
        wasm_requests: &[WasmModuleRequest],
        initial_macrotasks: &[Macrotask],
    ) -> Stage5Report {
        let (mut executed_classic, mut executed_modules, mut csp_blocked) = (0, 0, 0);
        let (mut csp_violations, mut execution_trace) = (Vec::new(), Vec::new());

        for (idx, script) in scripts.iter().enumerate() {
            let allowed = if let Some(ref src) = script.src {
                policy.csp_policy.allows_external_script(doc_origin, src)
            } else {
                policy.csp_policy.allows_inline_script(script.nonce.as_deref())
            };
            if !allowed {
                csp_blocked += 1;
                csp_violations.push(CspViolation {
                    directive: "script-src".to_string(),
                    blocked_uri: script.src.clone().unwrap_or_else(|| format!("inline-script#{idx}")),
                    reason: "blocked by CSP3 script-src".to_string(),
                });
                continue;
            }
            if script.is_module {
                executed_modules += 1;
                execution_trace.push(format!("module#{idx}"));
            } else {
                executed_classic += 1;
                execution_trace.push(format!("script#{idx}"));
            }
        }

        let mut hot_loops = Vec::new();
        let mut tier2_ssa_promotions = 0usize;
        for (label, iterations) in hot_loop_hints {
            let tier = if *iterations >= TIER2_SSA_PROMOTION_THRESHOLD {
                tier2_ssa_promotions += 1;
                JitTier::Tier2Ssa
            } else if *iterations >= 100 {
                JitTier::Baseline
            } else {
                JitTier::Interpreter
            };
            hot_loops.push(HotLoopProfile { label: label.clone(), iterations: *iterations, tier });
        }

        let mut wasm_outcomes = Vec::new();
        for req in wasm_requests {
            if !policy.csp_policy.allows_wasm_eval() {
                csp_violations.push(CspViolation {
                    directive: "script-src".to_string(),
                    blocked_uri: format!("wasm:{}", req.name),
                    reason: "CSP blocks wasm-unsafe-eval".to_string(),
                });
                wasm_outcomes.push(WasmInstantiationOutcome::BlockedByCsp { name: req.name.clone() });
                continue;
            }
            if (req.requires_shared_memory || req.uses_threads) && !policy.shared_array_buffer_unlocked {
                wasm_outcomes.push(WasmInstantiationOutcome::BlockedMissingCrossOriginIsolation {
                    name: req.name.clone(),
                });
                continue;
            }
            wasm_outcomes.push(WasmInstantiationOutcome::Instantiated {
                name: req.name.clone(),
                shared_memory_enabled: req.requires_shared_memory && policy.shared_array_buffer_unlocked,
            });
        }

        let mut macro_queue: VecDeque<Macrotask> = initial_macrotasks.iter().cloned().collect();
        let mut micro_queue: VecDeque<String> = VecDeque::new();
        let (mut macrotasks_drained, mut microtasks_drained) = (0usize, 0usize);

        while let Some(task) = macro_queue.pop_front() {
            macrotasks_drained += 1;
            execution_trace.push(format!("macro:{}", task.label));
            for m in task.enqueued_microtasks { micro_queue.push_back(m); }
            let mut drained = 0usize;
            while let Some(micro) = micro_queue.pop_front() {
                microtasks_drained += 1;
                drained += 1;
                execution_trace.push(format!("micro:{micro}"));
                if drained >= MAX_MICROTASKS_PER_CHECKPOINT { break; }
            }
        }

        let duration_us = 80
            + (executed_classic as u32) * 35
            + (executed_modules as u32) * 45
            + (wasm_outcomes.len() as u32) * 140
            + (macrotasks_drained as u32) * 12;

        Stage5Report {
            executed_classic_scripts: executed_classic,
            executed_es2024_modules: executed_modules,
            csp_blocked_scripts: csp_blocked,
            csp_violations,
            hot_loops,
            tier2_ssa_promotions,
            wasm_outcomes,
            macrotasks_drained,
            microtasks_drained,
            execution_trace,
            duration_us,
        }
    }
}

// --- Stage 6: 3D, Canvas2D & 4K60 Media ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuApi { WebGpu, WebGl2 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuDrawBatch {
    pub api: GpuApi,
    pub pipeline_label: String,
    pub vertex_count: u32,
    pub instance_count: u32,
    pub compute_dispatches: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Canvas2dCommand {
    ClearRect { w: u32, h: u32 },
    FillRect { x: i32, y: i32, w: u32, h: u32 },
    StrokePath { segments: u32 },
    DrawSvgNode { node_count: u32 },
    FillText { chars: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCodec { Av1, Vp9, H264 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrmScheme { None, ClearKey }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaStreamRequest {
    pub stream_url: String,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
    pub codec: MediaCodec,
    pub bandwidth_kbps: u32,
    pub drm_scheme: DrmScheme,
    pub clear_key_valid: bool,
    pub cinema_offload_requested: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbrSelectedRung { pub width: u32, pub height: u32, pub fps: u32, pub bitrate_kbps: u32 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxchCinemaOffload {
    pub magic: [u8; 4],
    pub version: u16,
    pub stream_url: String,
    pub codec: MediaCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub dmabuf_handle: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage6Report {
    pub webgpu_draws: usize,
    pub webgl2_draws: usize,
    pub total_vertices_submitted: u64,
    pub canvas2d_command_count: usize,
    pub svg2_accelerated_nodes: u32,
    pub abr_selected: Option<AbrSelectedRung>,
    pub eme_clearkey_unlocked: bool,
    pub sxch_cinema_offload: Option<SxchCinemaOffload>,
    pub duration_us: u32,
}

pub struct Stage6Media3d;

impl Stage6Media3d {
    pub fn execute(
        gpu_batches: &[GpuDrawBatch],
        canvas_cmds: &[Canvas2dCommand],
        svg_nodes: usize,
        media_stream: Option<&MediaStreamRequest>,
        dmabuf_seed: u64,
    ) -> Stage6Report {
        let (mut webgpu_draws, mut webgl2_draws, mut total_vertices) = (0usize, 0usize, 0u64);
        for batch in gpu_batches {
            match batch.api { GpuApi::WebGpu => webgpu_draws += 1, GpuApi::WebGl2 => webgl2_draws += 1 }
            total_vertices = total_vertices
                .saturating_add((batch.vertex_count as u64) * (batch.instance_count.max(1) as u64));
        }

        let mut svg2_accelerated_nodes = svg_nodes as u32;
        for cmd in canvas_cmds {
            if let Canvas2dCommand::DrawSvgNode { node_count } = cmd {
                svg2_accelerated_nodes = svg2_accelerated_nodes.saturating_add(*node_count);
            }
        }

        let (mut abr_selected, mut eme_clearkey_unlocked, mut sxch_cinema_offload) = (None, false, None);
        if let Some(req) = media_stream {
            eme_clearkey_unlocked = match req.drm_scheme {
                DrmScheme::None => true,
                DrmScheme::ClearKey => req.clear_key_valid,
            };
            if eme_clearkey_unlocked {
                let ladder = [
                    AbrSelectedRung { width: 3840, height: 2160, fps: 60, bitrate_kbps: 24_000 },
                    AbrSelectedRung { width: 2560, height: 1440, fps: 60, bitrate_kbps: 14_000 },
                    AbrSelectedRung { width: 1920, height: 1080, fps: 60, bitrate_kbps: 8_000 },
                    AbrSelectedRung { width: 1280, height: 720, fps: 30, bitrate_kbps: 3_000 },
                ];
                let chosen = ladder.iter().copied().find(|r| {
                    r.width <= req.max_width && r.height <= req.max_height
                        && r.fps <= req.max_fps && r.bitrate_kbps <= req.bandwidth_kbps
                }).unwrap_or(ladder[ladder.len() - 1]);
                abr_selected = Some(chosen);

                if req.cinema_offload_requested || (chosen.width >= 3840 && chosen.fps >= 60) {
                    sxch_cinema_offload = Some(SxchCinemaOffload {
                        magic: SXCH_OFFLOAD_MAGIC,
                        version: SXCH_OFFLOAD_VERSION,
                        stream_url: req.stream_url.clone(),
                        codec: req.codec,
                        width: chosen.width,
                        height: chosen.height,
                        fps: chosen.fps,
                        bitrate_kbps: chosen.bitrate_kbps,
                        dmabuf_handle: 0x5843_0000_0000_0000 | (dmabuf_seed & 0xFFFF_FFFF),
                    });
                }
            }
        }

        let duration_us = 40
            + (gpu_batches.len() as u32) * 160
            + (canvas_cmds.len() as u32) * 18
            + if sxch_cinema_offload.is_some() { 75 } else if abr_selected.is_some() { 220 } else { 0 };

        Stage6Report {
            webgpu_draws, webgl2_draws, total_vertices_submitted: total_vertices,
            canvas2d_command_count: canvas_cmds.len(), svg2_accelerated_nodes,
            abr_selected, eme_clearkey_unlocked, sxch_cinema_offload, duration_us,
        }
    }
}

// --- Stage 7: 240 Hz Compositor Present & Telemetry ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DamageRect { pub x: u32, pub y: u32, pub width: u32, pub height: u32 }

impl DamageRect {
    pub fn area(self) -> u64 { (self.width as u64) * (self.height as u64) }
    pub fn right(self) -> u32 { self.x.saturating_add(self.width) }
    pub fn bottom(self) -> u32 { self.y.saturating_add(self.height) }

    pub fn overlaps_or_touches(self, other: Self) -> bool {
        self.x <= other.right() && other.x <= self.right()
            && self.y <= other.bottom() && other.y <= self.bottom()
    }

    pub fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x, y,
            width: self.right().max(other.right()).saturating_sub(x),
            height: self.bottom().max(other.bottom()).saturating_sub(y),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SexDisplayFrameSubmission {
    pub frame_seq: u64,
    pub tab_id: u64,
    pub pku_key: u8,
    pub vsync_hz: u32,
    pub raf_callbacks_batched: usize,
    pub damage_rects: Vec<DamageRect>,
    pub total_damage_area: u64,
    pub zero_copy_dmabuf: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationTimingReport {
    pub stage_us: [u32; 7],
    pub ttfb_us: u32,
    pub fcp_us: u32,
    pub lcp_us: u32,
    pub tti_us: u32,
    pub total_us: u32,
    pub compositor_frame_us: u32,
    pub frame_budget_us: u32,
    pub frame_budget_bps: u32,
    pub within_240hz_budget: bool,
    pub bfcache_hit: bool,
}

impl NavigationTimingReport {
    pub fn frame_budget_pct(&self) -> f32 { (self.frame_budget_bps as f32) / 100.0 }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stage7Report {
    pub submission: SexDisplayFrameSubmission,
    pub timing: NavigationTimingReport,
}

pub struct Stage7Present;

impl Stage7Present {
    pub fn coalesce_damage_rects(input: &[DamageRect]) -> Vec<DamageRect> {
        let mut rects: Vec<DamageRect> = input.iter().copied().filter(|r| r.width > 0 && r.height > 0).collect();
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..rects.len() {
                for j in (i + 1)..rects.len() {
                    if rects[i].overlaps_or_touches(rects[j]) {
                        rects[i] = rects[i].union(rects[j]);
                        rects.remove(j);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        rects
    }

    pub fn execute(
        frame_seq: u64,
        tab_id: u64,
        pku_key: u8,
        raf_callbacks_batched: usize,
        raw_damage: &[DamageRect],
        s: [u32; 6],
        zero_copy_dmabuf: bool,
    ) -> Stage7Report {
        let damage_rects = Self::coalesce_damage_rects(raw_damage);
        let total_damage_area: u64 = damage_rects.iter().map(|r| r.area()).sum();
        let present_us = 55 + (raf_callbacks_batched as u32) * 15 + (damage_rects.len() as u32) * 10;
        let stage_us = [s[0], s[1], s[2], s[3], s[4], s[5], present_us];

        let ttfb_us = stage_us[0].saturating_add(stage_us[1]);
        let fcp_us = ttfb_us.saturating_add(stage_us[2]).saturating_add(stage_us[3]);
        let tti_us = fcp_us.saturating_add(stage_us[4]);
        let lcp_us = tti_us.saturating_add(stage_us[5]);
        let total_us = lcp_us.saturating_add(stage_us[6]);
        let compositor_frame_us = stage_us[3].saturating_add(stage_us[5]).saturating_add(stage_us[6]);
        let frame_budget_bps = ((compositor_frame_us as u64) * 10_000 / (FRAME_BUDGET_240HZ_US as u64)) as u32;

        Stage7Report {
            submission: SexDisplayFrameSubmission {
                frame_seq, tab_id, pku_key, vsync_hz: COMPOSITOR_VSYNC_HZ,
                raf_callbacks_batched, damage_rects, total_damage_area, zero_copy_dmabuf,
            },
            timing: NavigationTimingReport {
                stage_us, ttfb_us, fcp_us, lcp_us, tti_us, total_us, compositor_frame_us,
                frame_budget_us: FRAME_BUDGET_240HZ_US, frame_budget_bps,
                within_240hz_budget: compositor_frame_us <= FRAME_BUDGET_240HZ_US,
                bfcache_hit: false,
            },
        }
    }
}

// --- Stage 8: Unified Engine, SPA Soft Navigation & BFCache ---

#[derive(Clone, Debug)]
pub struct NavigationRequest {
    pub url: String,
    pub now_secs: u64,
    pub transport_caps: TransportCapabilities,
    pub response_headers: BTreeMap<String, String>,
    pub content_encoding: ContentEncoding,
    pub encoded_bytes: usize,
    pub decoded_bytes_override: Option<usize>,
    pub html_body: String,
    pub viewport_width: f32,
    pub viewport_height: f32,
    pub scroll_y: f32,
    pub observed_intersections: Vec<String>,
    pub observed_resizes: Vec<String>,
    pub hot_loop_hints: Vec<(String, u32)>,
    pub wasm_requests: Vec<WasmModuleRequest>,
    pub macrotasks: Vec<Macrotask>,
    pub gpu_batches: Vec<GpuDrawBatch>,
    pub canvas_commands: Vec<Canvas2dCommand>,
    pub media_stream: Option<MediaStreamRequest>,
    pub raf_callbacks: usize,
    pub damage_rects: Vec<DamageRect>,
    pub parent_frame: Option<(Origin, u8)>,
}

impl NavigationRequest {
    pub fn simple(url: &str, html_body: &str) -> Self {
        Self {
            url: url.to_string(),
            now_secs: 1_700_000_000,
            transport_caps: TransportCapabilities::default(),
            response_headers: BTreeMap::new(),
            content_encoding: ContentEncoding::Brotli,
            encoded_bytes: (html_body.len() / 2).max(1),
            decoded_bytes_override: None,
            html_body: html_body.to_string(),
            viewport_width: 1920.0,
            viewport_height: 1080.0,
            scroll_y: 0.0,
            observed_intersections: Vec::new(),
            observed_resizes: Vec::new(),
            hot_loop_hints: Vec::new(),
            wasm_requests: Vec::new(),
            macrotasks: Vec::new(),
            gpu_batches: Vec::new(),
            canvas_commands: Vec::new(),
            media_stream: None,
            raf_callbacks: 1,
            damage_rects: vec![DamageRect { x: 0, y: 0, width: 1920, height: 1080 }],
            parent_frame: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NavigationOutcome {
    pub tab_id: u64,
    pub stage1: Stage1Report,
    pub stage2: Stage2Report,
    pub stage3: Stage3Report,
    pub stage4: Stage4Report,
    pub stage5: Stage5Report,
    pub stage6: Stage6Report,
    pub stage7: Stage7Report,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaNavigationOutcome {
    pub tab_id: u64,
    pub previous_url: String,
    pub current_url: String,
    pub state_title: String,
    pub pku_key: u8,
    pub history_len: usize,
    pub submission: SexDisplayFrameSubmission,
    pub timing: NavigationTimingReport,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BfCacheRestoreOutcome {
    pub tab_id: u64,
    pub restored_url: String,
    pub pku_key: u8,
    pub cross_origin_isolated: bool,
    pub restored_scroll_y: f32,
    pub pageshow_persisted: bool,
    pub timing: NavigationTimingReport,
}

#[derive(Clone, Debug)]
struct BfCacheEntry {
    url: String,
    pku_key: u8,
    cross_origin_isolated: bool,
    scroll_y: f32,
    eligible: bool,
    ineligible_reason: Option<String>,
}

#[derive(Clone, Debug)]
struct TabState {
    tab_id: u64,
    current_url: Option<ParsedUrl>,
    current_pku_key: u8,
    current_coi: bool,
    current_scroll_y: f32,
    current_no_store: bool,
    history: Vec<String>,
    bfcache_stack: Vec<BfCacheEntry>,
    prev_resize_sizes: BTreeMap<String, (f32, f32)>,
}

/// Kaleidoscope's Unified End-to-End Real-Web Page Engine (`KaleidoscopeEngine`).
pub struct KaleidoscopeEngine {
    pub stage1: Stage1Transport,
    pub stage2: Stage2Policy,
    tabs: BTreeMap<u64, TabState>,
    next_tab_id: u64,
    frame_seq: u64,
}

impl Default for KaleidoscopeEngine {
    fn default() -> Self { Self::new() }
}

impl KaleidoscopeEngine {
    pub fn new() -> Self {
        Self {
            stage1: Stage1Transport::new(),
            stage2: Stage2Policy::new(),
            tabs: BTreeMap::new(),
            next_tab_id: 1,
            frame_seq: 0,
        }
    }

    pub fn open_tab(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.insert(id, TabState {
            tab_id: id, current_url: None, current_pku_key: 0, current_coi: false,
            current_scroll_y: 0.0, current_no_store: false, history: Vec::new(),
            bfcache_stack: Vec::new(), prev_resize_sizes: BTreeMap::new(),
        });
        id
    }

    pub fn navigate(&mut self, tab_id: u64, req: &NavigationRequest) -> Result<NavigationOutcome, EngineError> {
        if !self.tabs.contains_key(&tab_id) { return Err(EngineError::TabNotFound(tab_id)); }

        let decoded_bytes = req.decoded_bytes_override.unwrap_or(req.html_body.len());
        let (effective_url, stage1) = self.stage1.execute(
            &req.url, req.now_secs, req.transport_caps, &req.response_headers,
            req.content_encoding, req.encoded_bytes, decoded_bytes,
        )?;
        let origin = effective_url.origin();
        let parent_ref = req.parent_frame.as_ref().map(|(o, k)| (o, *k));
        let stage2 = self.stage2.execute(&origin, &req.response_headers, parent_ref)?;
        let stage3 = Stage3Html5::execute(&req.html_body);

        let tab = self.tabs.get_mut(&tab_id).ok_or(EngineError::TabNotFound(tab_id))?;
        if let Some(prev_url) = tab.current_url.take() {
            let eligible = !tab.current_no_store;
            tab.bfcache_stack.push(BfCacheEntry {
                url: prev_url.to_url_string(),
                pku_key: tab.current_pku_key,
                cross_origin_isolated: tab.current_coi,
                scroll_y: tab.current_scroll_y,
                eligible,
                ineligible_reason: if eligible { None } else { Some("Cache-Control: no-store".to_string()) },
            });
        }

        let stage4 = Stage4Layout::execute(
            &stage3.document, &stage3.style_blocks, req.viewport_width, req.viewport_height,
            req.scroll_y, &req.observed_intersections, &req.observed_resizes, &mut tab.prev_resize_sizes,
        );
        let stage5 = Stage5Runtime::execute(
            &origin, &stage2, &stage3.scripts, &req.hot_loop_hints, &req.wasm_requests, &req.macrotasks,
        );
        let dmabuf_seed = (tab_id << 16) ^ self.frame_seq.wrapping_add(1);
        let stage6 = Stage6Media3d::execute(
            &req.gpu_batches, &req.canvas_commands, stage3.svg_node_count, req.media_stream.as_ref(), dmabuf_seed,
        );

        self.frame_seq += 1;
        let zero_copy = stage6.sxch_cinema_offload.is_some() || stage6.webgpu_draws > 0 || stage6.webgl2_draws > 0;
        let stage7 = Stage7Present::execute(
            self.frame_seq, tab_id, stage2.pku_key, req.raf_callbacks, &req.damage_rects,
            [stage1.duration_us, stage2.duration_us, stage3.duration_us,
             stage4.duration_us, stage5.duration_us, stage6.duration_us],
            zero_copy,
        );

        tab.current_url = Some(effective_url);
        tab.current_pku_key = stage2.pku_key;
        tab.current_coi = stage2.cross_origin_isolated;
        tab.current_scroll_y = stage4.clamped_scroll_y;
        tab.current_no_store = stage1.no_store;
        tab.history.push(stage1.effective_url.clone());

        Ok(NavigationOutcome { tab_id, stage1, stage2, stage3, stage4, stage5, stage6, stage7 })
    }

    pub fn navigate_spa(
        &mut self,
        tab_id: u64,
        target_url: &str,
        state_title: &str,
        incremental_damage: &[DamageRect],
    ) -> Result<SpaNavigationOutcome, EngineError> {
        let tab = self.tabs.get_mut(&tab_id).ok_or(EngineError::TabNotFound(tab_id))?;
        let current = tab.current_url.clone().ok_or(EngineError::NoHistoryToGoBack(tab_id))?;

        let resolved = if target_url.starts_with('/') {
            let mut next = current.clone();
            match target_url.split_once('?') {
                Some((p, q)) => { next.path = p.to_string(); next.query = Some(q.to_string()); }
                None => { next.path = target_url.to_string(); next.query = None; }
            }
            next.fragment = None;
            next
        } else {
            ParsedUrl::parse(target_url)?
        };
        if resolved.origin() != current.origin() {
            return Err(EngineError::CrossOriginPushState {
                current_origin: current.origin().serialize(),
                target_origin: resolved.origin().serialize(),
            });
        }

        let previous_url = current.to_url_string();
        let current_url = resolved.to_url_string();
        tab.current_url = Some(resolved);
        tab.history.push(current_url.clone());

        self.frame_seq += 1;
        let stage7 = Stage7Present::execute(
            self.frame_seq, tab_id, tab.current_pku_key, 1, incremental_damage, [0, 0, 0, 45, 30, 0], false,
        );
        Ok(SpaNavigationOutcome {
            tab_id, previous_url, current_url, state_title: state_title.to_string(),
            pku_key: tab.current_pku_key, history_len: tab.history.len(),
            submission: stage7.submission, timing: stage7.timing,
        })
    }

    pub fn go_back_bfcache(&mut self, tab_id: u64) -> Result<BfCacheRestoreOutcome, EngineError> {
        let tab = self.tabs.get_mut(&tab_id).ok_or(EngineError::TabNotFound(tab_id))?;
        let entry = tab.bfcache_stack.pop().ok_or(EngineError::NoHistoryToGoBack(tab_id))?;
        if !entry.eligible {
            return Err(EngineError::BfCacheUnavailable(
                entry.ineligible_reason.unwrap_or_else(|| "ineligible for BFCache".to_string()),
            ));
        }

        tab.current_url = Some(ParsedUrl::parse(&entry.url)?);
        tab.current_pku_key = entry.pku_key;
        tab.current_coi = entry.cross_origin_isolated;
        tab.current_scroll_y = entry.scroll_y;
        tab.current_no_store = false;

        Ok(BfCacheRestoreOutcome {
            tab_id: tab.tab_id,
            restored_url: entry.url,
            pku_key: entry.pku_key,
            cross_origin_isolated: entry.cross_origin_isolated,
            restored_scroll_y: entry.scroll_y,
            pageshow_persisted: true,
            timing: NavigationTimingReport {
                stage_us: [0; 7], ttfb_us: 0, fcp_us: 0, lcp_us: 0, tti_us: 0, total_us: 0,
                compositor_frame_us: 0, frame_budget_us: FRAME_BUDGET_240HZ_US,
                frame_budget_bps: 0, within_240hz_budget: true, bfcache_hit: true,
            },
        })
    }
}

fn get_header_ci<'a>(headers: &'a BTreeMap<String, String>, name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

// --- Unit Tests (12 end-to-end tests) ---

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_string(), (*v).to_string())).collect()
    }

    #[test]
    fn test_01_hsts_http_to_https_upgrade_and_tls13_alpn() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple(
            "http://www.youtube.com/watch?v=kaleidoscope",
            "<html><head><title>YouTube</title></head><body><h1>Watch</h1></body></html>",
        );
        req.response_headers = headers(&[("Cache-Control", "max-age=120")]);

        let out = engine.navigate(tab, &req).expect("HSTS navigation should succeed");
        assert!(out.stage1.hsts_upgraded);
        assert_eq!(out.stage1.effective_url, "https://www.youtube.com/watch?v=kaleidoscope");
        assert!(out.stage1.tls13_active);
        assert_eq!(out.stage1.alpn, AlpnProtocol::H3);
        assert_eq!(out.stage1.cache_status, CacheLookupStatus::Miss);
        assert!((PKU_KEY_MIN..=PKU_KEY_MAX).contains(&out.stage2.pku_key));

        req.now_secs += 30;
        let out2 = engine.navigate(tab, &req).expect("cached navigation should succeed");
        assert_eq!(out2.stage1.cache_status, CacheLookupStatus::Fresh);
        assert!(out2.stage1.duration_us < out.stage1.duration_us);
    }

    #[test]
    fn test_02_rfc9111_cache_swr_and_decode_budget_bomb_rejection() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple("https://docs.example.org/spec", "<html><body><p>Spec</p></body></html>");
        req.response_headers = headers(&[("Cache-Control", "max-age=60, stale-while-revalidate=120")]);
        req.now_secs = 1_000;

        assert_eq!(engine.navigate(tab, &req).unwrap().stage1.cache_status, CacheLookupStatus::Miss);
        req.now_secs = 1_050;
        assert_eq!(engine.navigate(tab, &req).unwrap().stage1.cache_status, CacheLookupStatus::Fresh);
        req.now_secs = 1_100;
        assert_eq!(engine.navigate(tab, &req).unwrap().stage1.cache_status, CacheLookupStatus::StaleWhileRevalidate);

        let mut bomb = NavigationRequest::simple("https://evil.example/bomb", "<html><body>boom</body></html>");
        bomb.content_encoding = ContentEncoding::Brotli;
        bomb.encoded_bytes = 100;
        bomb.decoded_bytes_override = Some(500_000);
        assert!(matches!(
            engine.navigate(tab, &bomb).unwrap_err(),
            EngineError::DecodeExpansionRatioExceeded { encoding: ContentEncoding::Brotli, .. }
        ));
    }

    #[test]
    fn test_03_coop_coep_unlocks_shared_array_buffer_for_figma_wasm_app() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple(
            "https://www.figma.com/file/design-system",
            "<html><head><title>Figma</title></head><body><canvas id='viewport'></canvas></body></html>",
        );
        req.response_headers = headers(&[
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Embedder-Policy", "require-corp"),
            ("Content-Security-Policy", "script-src 'self' 'wasm-unsafe-eval'"),
        ]);
        req.wasm_requests = vec![WasmModuleRequest {
            name: "figma_renderer.wasm".to_string(), byte_len: 4_200_000,
            requires_shared_memory: true, uses_simd: true, uses_threads: true,
        }];
        req.gpu_batches = vec![GpuDrawBatch {
            api: GpuApi::WebGpu, pipeline_label: "vector_tessellation_msaa4".to_string(),
            vertex_count: 120_000, instance_count: 4, compute_dispatches: 8,
        }];

        let out = engine.navigate(tab, &req).unwrap();
        assert!(out.stage2.cross_origin_isolated && out.stage2.shared_array_buffer_unlocked);
        assert_eq!(out.stage5.wasm_outcomes, vec![WasmInstantiationOutcome::Instantiated {
            name: "figma_renderer.wasm".to_string(), shared_memory_enabled: true,
        }]);
        assert_eq!(out.stage6.webgpu_draws, 1);
        assert_eq!(out.stage6.total_vertices_submitted, 480_000);
        assert!(out.stage7.submission.zero_copy_dmabuf);

        let mut no_coep = req.clone();
        no_coep.response_headers = headers(&[
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Content-Security-Policy", "script-src 'self' 'wasm-unsafe-eval'"),
        ]);
        let blocked = engine.navigate(tab, &no_coep).unwrap();
        assert!(!blocked.stage2.cross_origin_isolated && !blocked.stage2.shared_array_buffer_unlocked);
        assert_eq!(blocked.stage5.wasm_outcomes, vec![
            WasmInstantiationOutcome::BlockedMissingCrossOriginIsolation { name: "figma_renderer.wasm".to_string() }
        ]);
    }

    #[test]
    fn test_04_csp3_blocks_inline_script_and_allows_nonce_and_tier2_ssa() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let html = r#"<html><head>
            <script>alert('xss')</script>
            <script nonce="kaleido-77" type="module">import { boot } from '/app.js';</script>
            <script src="https://app.example.com/bundle.js"></script>
            <script src="https://evil.tracker.net/inject.js"></script>
        </head><body><div id="root"></div></body></html>"#;
        let mut req = NavigationRequest::simple("https://app.example.com/", html);
        req.response_headers = headers(&[("Content-Security-Policy", "script-src 'self' 'nonce-kaleido-77'")]);
        req.hot_loop_hints = vec![("virtual_dom_diff".to_string(), 2_500), ("init_once".to_string(), 10)];

        let out = engine.navigate(tab, &req).unwrap();
        assert_eq!(out.stage5.executed_es2024_modules, 1);
        assert_eq!(out.stage5.executed_classic_scripts, 1);
        assert_eq!(out.stage5.csp_blocked_scripts, 2);
        assert_eq!(out.stage5.csp_violations.len(), 2);
        assert_eq!(out.stage5.tier2_ssa_promotions, 1);
        assert_eq!(out.stage5.hot_loops[0].tier, JitTier::Tier2Ssa);
        assert_eq!(out.stage5.hot_loops[1].tier, JitTier::Interpreter);
    }

    #[test]
    fn test_05_cross_origin_iframe_distinct_pku_key_and_framing_policy() {
        let mut engine = KaleidoscopeEngine::new();
        let (parent_tab, iframe_tab) = (engine.open_tab(), engine.open_tab());

        let parent_out = engine.navigate(parent_tab, &NavigationRequest::simple(
            "https://news.example.com/article",
            "<html><body><iframe src='https://embed.partner.org/widget'></iframe></body></html>",
        )).unwrap();
        assert_eq!(parent_out.stage3.iframe_srcs, vec!["https://embed.partner.org/widget".to_string()]);

        let mut child_req = NavigationRequest::simple("https://embed.partner.org/widget", "<html><body><p>Widget</p></body></html>");
        child_req.parent_frame = Some((parent_out.stage2.origin.clone(), parent_out.stage2.pku_key));
        child_req.response_headers = headers(&[("Content-Security-Policy", "frame-ancestors https://news.example.com")]);
        let child_out = engine.navigate(iframe_tab, &child_req).unwrap();
        assert!(child_out.stage2.framing_allowed);
        assert_ne!(child_out.stage2.pku_key, parent_out.stage2.pku_key);
        assert!((PKU_KEY_MIN..=PKU_KEY_MAX).contains(&child_out.stage2.pku_key));

        let mut bank_req = NavigationRequest::simple("https://bank.example.org/transfer", "<html><body>Bank</body></html>");
        bank_req.parent_frame = Some((parent_out.stage2.origin.clone(), parent_out.stage2.pku_key));
        bank_req.response_headers = headers(&[("X-Frame-Options", "DENY")]);
        assert!(matches!(engine.navigate(iframe_tab, &bank_req).unwrap_err(), EngineError::FramingBlocked { .. }));
    }

    #[test]
    fn test_06_html5_parse_preloads_svg_and_template_namespaces() {
        let html = r#"<!DOCTYPE html><html><head>
            <title>SVG & Template Test</title>
            <link rel="stylesheet" href="/theme.css" />
            <link rel="preload" href="/hero.woff2" />
            <script src="/main.js"></script>
        </head><body>
            <img src="/hero.webp" loading="eager" />
            <img src="/below-fold.webp" loading="lazy" />
            <svg viewBox="0 0 100 100"><circle cx="50" cy="50" r="40" /><path d="M0 0L10 10" /></svg>
            <template id="card-tpl"><script>ignored()</script><img src="/inert.png" /></template>
        </body></html>"#;

        let report = Stage3Html5::execute(html);
        assert_eq!(report.document.title, "SVG & Template Test");
        assert_eq!(report.svg_node_count, 3);
        assert_eq!(report.template_count, 1);
        assert_eq!(report.scripts.len(), 1);
        assert_eq!(report.preloads.len(), 4);
        assert!(report.preloads.iter().any(|p| p.kind == PreloadKind::Stylesheet && p.href == "/theme.css"));
        assert!(report.preloads.iter().any(|p| p.kind == PreloadKind::ImageEager && p.href == "/hero.webp"));
        assert!(!report.preloads.iter().any(|p| p.href == "/below-fold.webp" || p.href == "/inert.png"));
    }

    #[test]
    fn test_07_css4_cascade_flex_grid_sticky_clamping_and_observers() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let html = r#"<html><head><style>
            header { position: sticky; top: 10px; height: 60px; z-index: 10; }
            .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
            #hero { height: 400px; }
            div { height: 200px; }
            #footer { height: 900px; }
        </style></head><body>
            <header id="topbar">Nav</header>
            <section class="grid"><div id="hero">Hero</div><div id="sidebar">Side</div></section>
            <div id="footer">Footer</div>
        </body></html>"#;

        let mut req = NavigationRequest::simple("https://layout.example.com/", html);
        req.viewport_width = 1280.0;
        req.viewport_height = 720.0;
        req.scroll_y = 250.0;
        req.observed_intersections = vec!["topbar".to_string(), "hero".to_string()];
        req.observed_resizes = vec!["hero".to_string()];

        let out = engine.navigate(tab, &req).unwrap();
        let topbar = out.stage4.layout_boxes.iter().find(|b| b.id_attr.as_deref() == Some("topbar")).unwrap();
        assert!(topbar.sticky_clamped && topbar.creates_stacking_context && topbar.y == 260.0);
        assert_eq!(out.stage4.sticky_clamped_count, 1);

        let hero = out.stage4.layout_boxes.iter().find(|b| b.id_attr.as_deref() == Some("hero")).unwrap();
        assert_eq!(hero.height, 400.0);
        assert_eq!(out.stage4.intersection_entries.len(), 2);
        assert!(out.stage4.intersection_entries[0].is_intersecting);
        assert_eq!(out.stage4.resize_entries.len(), 1);
        assert_eq!(out.stage4.resize_entries[0].height, 400.0);
    }

    #[test]
    fn test_08_youtube_4k60_abr_eme_and_sxch_cinema_offload() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple(
            "https://www.youtube.com/watch?v=4k60hdr",
            "<html><head><title>4K60 HDR</title></head><body><video id='player'></video></body></html>",
        );
        req.media_stream = Some(MediaStreamRequest {
            stream_url: "https://rr1.googlevideo.com/videoplayback?itag=399".to_string(),
            max_width: 3840, max_height: 2160, max_fps: 60, codec: MediaCodec::Av1,
            bandwidth_kbps: 45_000, drm_scheme: DrmScheme::ClearKey, clear_key_valid: true,
            cinema_offload_requested: true,
        });

        let out = engine.navigate(tab, &req).unwrap();
        assert_eq!(out.stage3.video_count, 1);
        assert!(out.stage6.eme_clearkey_unlocked);
        let abr = out.stage6.abr_selected.expect("ABR rung selected");
        assert_eq!((abr.width, abr.height, abr.fps), (3840, 2160, 60));

        let sxch = out.stage6.sxch_cinema_offload.expect("SXCH Qupid Cinema offload should trigger");
        assert_eq!(sxch.magic, *b"SXCH");
        assert_eq!(sxch.version, SXCH_OFFLOAD_VERSION);
        assert_eq!(sxch.codec, MediaCodec::Av1);
        assert_ne!(sxch.dmabuf_handle, 0);
        assert!(out.stage7.submission.zero_copy_dmabuf);
    }

    #[test]
    fn test_09_spa_soft_navigation_and_0ms_bfcache_back_navigation() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();

        let mut page1 = NavigationRequest::simple(
            "https://app.kaleidoscope.dev/feed",
            "<html><body><div style='height:2000px'>Feed</div></body></html>",
        );
        page1.scroll_y = 120.0;
        page1.response_headers = headers(&[
            ("Cross-Origin-Opener-Policy", "same-origin"),
            ("Cross-Origin-Embedder-Policy", "require-corp"),
        ]);
        let pku1 = engine.navigate(tab, &page1).unwrap().stage2.pku_key;

        let spa = engine.navigate_spa(
            tab, "/feed/post/42?sort=top", "Post 42",
            &[DamageRect { x: 0, y: 64, width: 1920, height: 900 }],
        ).unwrap();
        assert_eq!(spa.current_url, "https://app.kaleidoscope.dev/feed/post/42?sort=top");
        assert_eq!(spa.pku_key, pku1);
        assert!(spa.timing.within_240hz_budget);

        assert!(matches!(
            engine.navigate_spa(tab, "https://other.origin.net/hijack", "Bad", &[]).unwrap_err(),
            EngineError::CrossOriginPushState { .. }
        ));

        let page2 = NavigationRequest::simple("https://docs.kaleidoscope.dev/guide", "<html><body><p>Guide</p></body></html>");
        let _ = engine.navigate(tab, &page2).unwrap();

        let restored = engine.go_back_bfcache(tab).unwrap();
        assert!(restored.pageshow_persisted && restored.timing.bfcache_hit);
        assert_eq!(restored.timing.total_us, 0);
        assert_eq!(restored.restored_scroll_y, 120.0);
        assert!(restored.cross_origin_isolated && restored.pku_key == pku1);

        let mut nostore = NavigationRequest::simple("https://vault.example.com/secrets", "<html><body>Secret</body></html>");
        nostore.response_headers = headers(&[("Cache-Control", "no-store")]);
        let _ = engine.navigate(tab, &nostore).unwrap();
        let _ = engine.navigate(tab, &page2).unwrap();
        assert!(matches!(engine.go_back_bfcache(tab).unwrap_err(), EngineError::BfCacheUnavailable(_)));
    }

    #[test]
    fn test_10_240hz_compositor_damage_coalescing_and_frame_budget_telemetry() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple("https://perf.example.com/dashboard", "<html><body><canvas id='chart'></canvas></body></html>");
        req.raf_callbacks = 4;
        req.canvas_commands = vec![
            Canvas2dCommand::ClearRect { w: 800, h: 600 },
            Canvas2dCommand::StrokePath { segments: 128 },
            Canvas2dCommand::FillText { chars: 24 },
        ];
        req.damage_rects = vec![
            DamageRect { x: 0, y: 0, width: 200, height: 200 },
            DamageRect { x: 150, y: 100, width: 200, height: 200 },
            DamageRect { x: 1000, y: 800, width: 100, height: 50 },
        ];

        let out = engine.navigate(tab, &req).unwrap();
        let (sub, t) = (&out.stage7.submission, &out.stage7.timing);
        assert_eq!(sub.vsync_hz, 240);
        assert_eq!(sub.raf_callbacks_batched, 4);
        assert_eq!(sub.damage_rects.len(), 2);
        assert_eq!(sub.total_damage_area, 110_000);
        assert!(t.ttfb_us <= t.fcp_us && t.fcp_us <= t.tti_us && t.tti_us <= t.lcp_us && t.lcp_us <= t.total_us);
        assert_eq!(t.frame_budget_us, FRAME_BUDGET_240HZ_US);
        assert!(t.within_240hz_budget && t.frame_budget_pct() > 0.0 && t.frame_budget_pct() < 100.0);
    }

    #[test]
    fn test_11_event_loop_macrotask_and_microtask_checkpoint_draining() {
        let mut engine = KaleidoscopeEngine::new();
        let tab = engine.open_tab();
        let mut req = NavigationRequest::simple("https://events.example.com/", "<html><body><script>init()</script></body></html>");
        req.macrotasks = vec![
            Macrotask { label: "setTimeout_1".to_string(), enqueued_microtasks: vec!["promise_1a".to_string(), "promise_1b".to_string()] },
            Macrotask { label: "click_handler".to_string(), enqueued_microtasks: vec!["queueMicrotask_2a".to_string()] },
        ];

        let out = engine.navigate(tab, &req).unwrap();
        assert_eq!((out.stage5.macrotasks_drained, out.stage5.microtasks_drained), (2, 3));
        assert_eq!(out.stage5.execution_trace, vec![
            "script#0", "macro:setTimeout_1", "micro:promise_1a", "micro:promise_1b",
            "macro:click_handler", "micro:queueMicrotask_2a",
        ]);
    }

    #[test]
    fn test_12_cors_policy_and_multi_tab_pku_isolation() {
        let req_origin = ParsedUrl::parse("https://app.example.com").unwrap().origin();
        let api_origin = ParsedUrl::parse("https://api.example.org").unwrap().origin();
        let open_headers = headers(&[("Access-Control-Allow-Origin", "*")]);
        assert!(Stage2Policy::check_cors(&req_origin, &api_origin, &open_headers, false));
        assert!(!Stage2Policy::check_cors(&req_origin, &api_origin, &open_headers, true));

        let cred_headers = headers(&[
            ("Access-Control-Allow-Origin", "https://app.example.com"),
            ("Access-Control-Allow-Credentials", "true"),
        ]);
        assert!(Stage2Policy::check_cors(&req_origin, &api_origin, &cred_headers, true));

        let mut engine = KaleidoscopeEngine::new();
        let (t1, t2) = (engine.open_tab(), engine.open_tab());
        let o1 = engine.navigate(t1, &NavigationRequest::simple("https://alpha.example/", "<html><body>A</body></html>")).unwrap();
        let o2 = engine.navigate(t2, &NavigationRequest::simple("https://beta.example/", "<html><body>B</body></html>")).unwrap();
        assert_ne!(o1.stage2.site_instance_id, o2.stage2.site_instance_id);
        assert_ne!(o1.stage2.pku_key, o2.stage2.pku_key);
    }
}
