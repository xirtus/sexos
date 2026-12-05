// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite Capability-Scoped Addon Sandbox & Multi-Addon Fan-Out Router.
//!
//! Pure `#![no_std]` + `alloc` module: compiles into Brootlite (`x86_64-sex-app.json`)
//! and is directly host-testable via `rustc --test --edition 2021 apps/brootlite/src/addon_sandbox.rs`.
//!
//! Features:
//! - Capability-scoped addon manifest parser (`parse_manifest_json`) declaring allowed domains,
//!   resource kinds (`catalog`, `meta`, `stream`, `subtitles`), `max_timeout_ms`, and
//!   `max_response_bytes`.
//! - Strict permission gate (`SandboxGate`) rejecting undeclared hosts, disallowed schemes,
//!   URL credentials, path traversal (raw and percent-encoded), undeclared resources,
//!   excessive timeouts, and oversized payloads.
//! - Multi-addon fan-out router (`AddonRouter`) with per-addon circuit breakers
//!   (`Closed` / `Open` / `HalfOpen`) and EWMA latency ranking.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Hard sandbox ceiling for per-request timeout (15 seconds).
pub const SANDBOX_MAX_TIMEOUT_MS: u32 = 15_000;

/// Default per-request timeout if not specified in manifest (5 seconds).
pub const DEFAULT_ADDON_TIMEOUT_MS: u32 = 5_000;

/// Hard sandbox ceiling for response payload size (4 MiB).
pub const SANDBOX_MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Default response payload limit if not specified in manifest (1 MiB).
pub const DEFAULT_ADDON_RESPONSE_BYTES: usize = 1024 * 1024;

/// Default consecutive failures required to trip an addon's circuit breaker.
pub const DEFAULT_CIRCUIT_FAILURE_THRESHOLD: u32 = 3;

/// Default cooldown window (ms) before an open circuit allows a half-open probe (30 seconds).
pub const DEFAULT_CIRCUIT_COOLDOWN_MS: u64 = 30_000;

/// Default EWMA alpha in permille (`300` = 0.30 weight on newest latency sample).
pub const DEFAULT_LATENCY_EWMA_ALPHA_PERMILLE: u32 = 300;

/// Stremio / Brootlite addon resource kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResourceKind {
    Catalog,
    Meta,
    Stream,
    Subtitles,
}

impl ResourceKind {
    /// Parses a canonical resource kind name (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        if s.eq_ignore_ascii_case("catalog") {
            Some(Self::Catalog)
        } else if s.eq_ignore_ascii_case("meta") {
            Some(Self::Meta)
        } else if s.eq_ignore_ascii_case("stream") {
            Some(Self::Stream)
        } else if s.eq_ignore_ascii_case("subtitles") {
            Some(Self::Subtitles)
        } else {
            None
        }
    }

    /// Canonical lowercase wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Meta => "meta",
            Self::Stream => "stream",
            Self::Subtitles => "subtitles",
        }
    }
}

/// Errors returned while parsing or validating an addon manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    MissingField(&'static str),
    InvalidDomain(String),
    UnknownResource(String),
    EmptyResources,
    EmptyDomains,
    InvalidLimit(&'static str),
    MalformedJson,
}

/// Capability-scoped addon manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Optional base URL used by [`AddonRouter`] to build fan-out request URLs.
    pub base_url: Option<String>,
    /// Lowercase exact hosts (`"v3-cinemeta.strem.io"`) or single-prefix wildcard domains (`"*.strem.io"`).
    pub allowed_domains: Vec<String>,
    pub resources: Vec<ResourceKind>,
    pub max_timeout_ms: u32,
    pub max_response_bytes: usize,
    pub allow_http: bool,
}

impl AddonManifest {
    /// Returns true if `resource` is declared in this addon's capability manifest.
    pub fn supports_resource(&self, resource: ResourceKind) -> bool {
        self.resources.contains(&resource)
    }

    /// Returns true if `host` (case-insensitive, without port) is permitted by `allowed_domains`.
    pub fn allows_host(&self, host: &str) -> bool {
        let lower = to_ascii_lower(host);
        if lower.is_empty() {
            return false;
        }
        for pattern in &self.allowed_domains {
            if let Some(suffix) = pattern.strip_prefix("*.") {
                // Must be a strict subdomain (`a.suffix`), not `evil-suffix` and not bare `suffix`.
                if lower.len() > suffix.len() + 1 && lower.ends_with(suffix) {
                    let dot_idx = lower.len() - suffix.len() - 1;
                    if lower.as_bytes()[dot_idx] == b'.' {
                        return true;
                    }
                }
            } else if lower == *pattern {
                return true;
            }
        }
        false
    }
}

/// Errors returned by [`SandboxGate`] when enforcing addon permissions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GateError {
    UnknownAddon,
    UndeclaredResource(ResourceKind),
    InvalidUrl,
    DisallowedScheme,
    CredentialsInUrl,
    UndeclaredHost(String),
    PathTraversal,
    TimeoutExceeded { requested_ms: u32, max_ms: u32 },
    PayloadTooLarge { bytes: usize, max_bytes: usize },
}

/// A request URL validated against an addon's capability manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedRequest {
    pub addon_id: String,
    pub resource: ResourceKind,
    pub url: String,
    pub host: String,
    pub timeout_ms: u32,
    pub max_response_bytes: usize,
}

/// Validates and normalizes a domain pattern from a manifest.
fn validate_domain_pattern(raw: &str) -> Result<String, ManifestError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "*" || trimmed == "*." {
        return Err(ManifestError::InvalidDomain(raw.to_string()));
    }
    let lower = to_ascii_lower(trimmed);
    let check_part = lower.strip_prefix("*.").unwrap_or(lower.as_str());
    // Must contain at least one dot (no bare TLD wildcards like `*.com`? Allow `a.b`, reject no-dot).
    if check_part.is_empty()
        || !check_part.contains('.')
        || check_part.starts_with('.')
        || check_part.ends_with('.')
        || check_part.contains("..")
        || check_part.contains('*')
    {
        return Err(ManifestError::InvalidDomain(raw.to_string()));
    }
    for b in check_part.bytes() {
        let ok = b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.';
        if !ok {
            return Err(ManifestError::InvalidDomain(raw.to_string()));
        }
    }
    Ok(lower)
}

/// Parses a capability-scoped JSON addon manifest without external JSON dependencies.
///
/// Expected JSON fields:
/// - `"id"`: string (required)
/// - `"name"`: string (required)
/// - `"version"`: string (optional, defaults to `"0.0.0"`)
/// - `"base_url"`: string (optional)
/// - `"allowed_domains"`: array of strings (required, non-empty)
/// - `"resources"`: array of strings from `catalog|meta|stream|subtitles` (required, non-empty)
/// - `"max_timeout_ms"`: integer (optional, clamped to `1..=SANDBOX_MAX_TIMEOUT_MS`)
/// - `"max_response_bytes"`: integer (optional, clamped to `1..=SANDBOX_MAX_RESPONSE_BYTES`)
/// - `"allow_http"`: boolean (optional, defaults to `false`)
pub fn parse_manifest_json(json: &str) -> Result<AddonManifest, ManifestError> {
    let trimmed = json.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(ManifestError::MalformedJson);
    }

    let id = extract_json_string(trimmed, "id")
        .filter(|s| !s.is_empty())
        .ok_or(ManifestError::MissingField("id"))?;
    let name = extract_json_string(trimmed, "name")
        .filter(|s| !s.is_empty())
        .ok_or(ManifestError::MissingField("name"))?;
    let version = extract_json_string(trimmed, "version").unwrap_or_else(|| "0.0.0".to_string());
    let base_url = extract_json_string(trimmed, "base_url").filter(|s| !s.is_empty());

    let raw_domains = extract_json_string_array(trimmed, "allowed_domains")
        .ok_or(ManifestError::MissingField("allowed_domains"))?;
    if raw_domains.is_empty() {
        return Err(ManifestError::EmptyDomains);
    }
    let mut allowed_domains = Vec::with_capacity(raw_domains.len());
    for d in raw_domains {
        allowed_domains.push(validate_domain_pattern(&d)?);
    }

    let raw_resources = extract_json_string_array(trimmed, "resources")
        .ok_or(ManifestError::MissingField("resources"))?;
    if raw_resources.is_empty() {
        return Err(ManifestError::EmptyResources);
    }
    let mut resources = Vec::with_capacity(raw_resources.len());
    for r in raw_resources {
        let kind = ResourceKind::parse(&r).ok_or_else(|| ManifestError::UnknownResource(r))?;
        if !resources.contains(&kind) {
            resources.push(kind);
        }
    }

    let max_timeout_ms = match extract_json_u64(trimmed, "max_timeout_ms") {
        Some(0) => return Err(ManifestError::InvalidLimit("max_timeout_ms")),
        Some(v) => (v.min(SANDBOX_MAX_TIMEOUT_MS as u64)) as u32,
        None => DEFAULT_ADDON_TIMEOUT_MS,
    };

    let max_response_bytes = match extract_json_u64(trimmed, "max_response_bytes") {
        Some(0) => return Err(ManifestError::InvalidLimit("max_response_bytes")),
        Some(v) => (v as usize).min(SANDBOX_MAX_RESPONSE_BYTES),
        None => DEFAULT_ADDON_RESPONSE_BYTES,
    };

    let allow_http = extract_json_bool(trimmed, "allow_http").unwrap_or(false);

    Ok(AddonManifest {
        id,
        name,
        version,
        base_url,
        allowed_domains,
        resources,
        max_timeout_ms,
        max_response_bytes,
        allow_http,
    })
}

/// Checks whether a URL path or query contains raw or percent-encoded path traversal sequences.
pub fn has_path_traversal(path_and_query: &str) -> bool {
    let lower = to_ascii_lower(path_and_query);
    if lower.contains('\\')
        || lower.contains("%5c")
        || lower.contains("%00")
        || lower.contains('\0')
        || lower.contains("..")
        || lower.contains("%2e%2e")
        || lower.contains("%2e.")
        || lower.contains(".%2e")
    {
        return true;
    }
    // Check decoded dot-segments between slashes.
    for seg in lower.split('/') {
        if seg == ".." || seg == "%2e%2e" || seg == "%2e." || seg == ".%2e" {
            return true;
        }
    }
    false
}

/// Parses `(scheme, host, path_and_query)` from a URL, rejecting credentials and control characters.
fn parse_url_parts(url: &str) -> Result<(&str, String, &str), GateError> {
    if url.is_empty() || url.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(GateError::InvalidUrl);
    }
    let (scheme, rest) = url.split_once("://").ok_or(GateError::InvalidUrl)?;
    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(GateError::InvalidUrl);
    }
    if authority.contains('@') {
        return Err(GateError::CredentialsInUrl);
    }
    // Strip optional `:port` (IPv6 literals not permitted in domain sandbox).
    if authority.contains('[') || authority.contains(']') {
        return Err(GateError::InvalidUrl);
    }
    let host_part = match authority.split_once(':') {
        Some((h, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return Err(GateError::InvalidUrl);
            }
            h
        }
        None => authority,
    };
    if host_part.is_empty() {
        return Err(GateError::InvalidUrl);
    }
    Ok((scheme, to_ascii_lower(host_part), path_and_query))
}

/// Capability permission gate enforcing addon manifest boundaries.
pub struct SandboxGate {
    manifests: Vec<AddonManifest>,
}

impl SandboxGate {
    pub fn new() -> Self {
        Self {
            manifests: Vec::new(),
        }
    }

    /// Registers or replaces an addon manifest.
    pub fn register(&mut self, manifest: AddonManifest) {
        if let Some(existing) = self.manifests.iter_mut().find(|m| m.id == manifest.id) {
            *existing = manifest;
        } else {
            self.manifests.push(manifest);
        }
    }

    /// Looks up a registered manifest by addon ID.
    pub fn manifest(&self, addon_id: &str) -> Option<&AddonManifest> {
        self.manifests.iter().find(|m| m.id == addon_id)
    }

    /// Validates an outbound addon request against its declared capabilities.
    pub fn check_request(
        &self,
        addon_id: &str,
        resource: ResourceKind,
        url: &str,
        requested_timeout_ms: u32,
    ) -> Result<ValidatedRequest, GateError> {
        let manifest = self.manifest(addon_id).ok_or(GateError::UnknownAddon)?;

        if !manifest.supports_resource(resource) {
            return Err(GateError::UndeclaredResource(resource));
        }

        if requested_timeout_ms == 0 || requested_timeout_ms > manifest.max_timeout_ms {
            return Err(GateError::TimeoutExceeded {
                requested_ms: requested_timeout_ms,
                max_ms: manifest.max_timeout_ms,
            });
        }

        let (scheme, host, path_and_query) = parse_url_parts(url)?;
        let scheme_ok = scheme.eq_ignore_ascii_case("https")
            || (manifest.allow_http && scheme.eq_ignore_ascii_case("http"));
        if !scheme_ok {
            return Err(GateError::DisallowedScheme);
        }

        if !manifest.allows_host(&host) {
            return Err(GateError::UndeclaredHost(host));
        }

        if has_path_traversal(path_and_query) {
            return Err(GateError::PathTraversal);
        }

        Ok(ValidatedRequest {
            addon_id: manifest.id.clone(),
            resource,
            url: url.to_string(),
            host,
            timeout_ms: requested_timeout_ms,
            max_response_bytes: manifest.max_response_bytes,
        })
    }

    /// Enforces the addon's declared `max_response_bytes` limit on an inbound payload.
    pub fn check_response_size(&self, addon_id: &str, payload_bytes: usize) -> Result<(), GateError> {
        let manifest = self.manifest(addon_id).ok_or(GateError::UnknownAddon)?;
        if payload_bytes > manifest.max_response_bytes {
            return Err(GateError::PayloadTooLarge {
                bytes: payload_bytes,
                max_bytes: manifest.max_response_bytes,
            });
        }
        Ok(())
    }
}

/// Circuit breaker state for a single addon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CircuitState {
    Closed,
    Open { opened_at_ms: u64 },
    HalfOpen,
}

/// Configuration for [`AddonRouter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouterConfig {
    pub failure_threshold: u32,
    pub cooldown_ms: u64,
    pub latency_ewma_alpha_permille: u32,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            failure_threshold: DEFAULT_CIRCUIT_FAILURE_THRESHOLD,
            cooldown_ms: DEFAULT_CIRCUIT_COOLDOWN_MS,
            latency_ewma_alpha_permille: DEFAULT_LATENCY_EWMA_ALPHA_PERMILLE,
        }
    }
}

#[derive(Clone, Debug)]
struct AddonHealth {
    addon_id: String,
    circuit: CircuitState,
    consecutive_failures: u32,
    ewma_latency_ms: u32,
    samples: u64,
    total_failures: u64,
}

/// A ranked, sandbox-validated fan-out target returned by [`AddonRouter::plan_fanout`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FanoutTarget {
    pub request: ValidatedRequest,
    pub ewma_latency_ms: u32,
    pub circuit_state: CircuitState,
}

/// Multi-addon fan-out router with per-addon circuit breakers and EWMA latency ranking.
pub struct AddonRouter {
    gate: SandboxGate,
    config: RouterConfig,
    health: Vec<AddonHealth>,
}

impl AddonRouter {
    pub fn new(config: RouterConfig) -> Self {
        Self {
            gate: SandboxGate::new(),
            config,
            health: Vec::new(),
        }
    }

    /// Registers an addon manifest into both the sandbox gate and the fan-out router.
    pub fn register_addon(&mut self, manifest: AddonManifest) {
        let id = manifest.id.clone();
        self.gate.register(manifest);
        if !self.health.iter().any(|h| h.addon_id == id) {
            self.health.push(AddonHealth {
                addon_id: id,
                circuit: CircuitState::Closed,
                consecutive_failures: 0,
                ewma_latency_ms: 250, // neutral cold-start prior
                samples: 0,
                total_failures: 0,
            });
        }
    }

    /// Borrows the underlying [`SandboxGate`].
    pub fn gate(&self) -> &SandboxGate {
        &self.gate
    }

    /// Returns the effective circuit state of `addon_id` at `now_ms`.
    pub fn effective_circuit_state(&self, addon_id: &str, now_ms: u64) -> Option<CircuitState> {
        let h = self.health.iter().find(|h| h.addon_id == addon_id)?;
        Some(match h.circuit {
            CircuitState::Open { opened_at_ms }
                if now_ms.saturating_sub(opened_at_ms) >= self.config.cooldown_ms =>
            {
                CircuitState::HalfOpen
            }
            other => other,
        })
    }

    /// Returns the EWMA latency (ms) tracked for `addon_id`.
    pub fn ewma_latency_ms(&self, addon_id: &str) -> Option<u32> {
        self.health
            .iter()
            .find(|h| h.addon_id == addon_id)
            .map(|h| h.ewma_latency_ms)
    }

    /// Records a successful addon response, updating EWMA latency and closing the circuit.
    pub fn record_success(&mut self, addon_id: &str, latency_ms: u32) {
        let alpha = self.config.latency_ewma_alpha_permille.clamp(1, 1000) as u64;
        if let Some(h) = self.health.iter_mut().find(|h| h.addon_id == addon_id) {
            h.consecutive_failures = 0;
            h.circuit = CircuitState::Closed;
            if h.samples == 0 {
                h.ewma_latency_ms = latency_ms;
            } else {
                let num = alpha * (latency_ms as u64)
                    + (1000 - alpha) * (h.ewma_latency_ms as u64)
                    + 500;
                h.ewma_latency_ms = (num / 1000) as u32;
            }
            h.samples = h.samples.saturating_add(1);
        }
    }

    /// Records a failed addon request, tripping the circuit breaker once `failure_threshold` is met
    /// (or immediately if a `HalfOpen` probe fails).
    pub fn record_failure(&mut self, addon_id: &str, now_ms: u64) {
        if let Some(h) = self.health.iter_mut().find(|h| h.addon_id == addon_id) {
            h.consecutive_failures = h.consecutive_failures.saturating_add(1);
            h.total_failures = h.total_failures.saturating_add(1);
            let is_half_open = matches!(h.circuit, CircuitState::HalfOpen)
                || matches!(
                    h.circuit,
                    CircuitState::Open { opened_at_ms }
                        if now_ms.saturating_sub(opened_at_ms) >= self.config.cooldown_ms
                );
            if is_half_open || h.consecutive_failures >= self.config.failure_threshold.max(1) {
                h.circuit = CircuitState::Open {
                    opened_at_ms: now_ms,
                };
            }
        }
    }

    /// Plans a latency-ranked, sandbox-validated multi-addon fan-out for `resource` and `path_suffix`.
    ///
    /// - Rejects `path_suffix` containing path traversal immediately with [`GateError::PathTraversal`].
    /// - Skips addons whose circuit is `Open` and still within cooldown.
    /// - Transitions `Open` addons past cooldown to `HalfOpen` for probing.
    /// - Ranks `Closed` addons ahead of `HalfOpen` probes, then by `ewma_latency_ms` ascending,
    ///   then deterministically by `addon_id`.
    pub fn plan_fanout(
        &mut self,
        resource: ResourceKind,
        path_suffix: &str,
        now_ms: u64,
        max_targets: usize,
    ) -> Result<Vec<FanoutTarget>, GateError> {
        if has_path_traversal(path_suffix) {
            return Err(GateError::PathTraversal);
        }
        if max_targets == 0 {
            return Ok(Vec::new());
        }

        let mut targets = Vec::new();
        for h in &mut self.health {
            let state = match h.circuit {
                CircuitState::Open { opened_at_ms } => {
                    if now_ms.saturating_sub(opened_at_ms) >= self.config.cooldown_ms {
                        h.circuit = CircuitState::HalfOpen;
                        CircuitState::HalfOpen
                    } else {
                        continue;
                    }
                }
                other => other,
            };

            let manifest = match self.gate.manifest(&h.addon_id) {
                Some(m) if m.supports_resource(resource) => m,
                _ => continue,
            };
            let base = match manifest.base_url.as_deref() {
                Some(b) => b.trim_end_matches('/'),
                None => continue,
            };
            let suffix = path_suffix.trim_start_matches('/');
            let full_url = format!("{}/{}", base, suffix);

            if let Ok(req) =
                self.gate
                    .check_request(&h.addon_id, resource, &full_url, manifest.max_timeout_ms)
            {
                targets.push(FanoutTarget {
                    request: req,
                    ewma_latency_ms: h.ewma_latency_ms,
                    circuit_state: state,
                });
            }
        }

        targets.sort_by(|a, b| {
            let a_probe = matches!(a.circuit_state, CircuitState::HalfOpen);
            let b_probe = matches!(b.circuit_state, CircuitState::HalfOpen);
            a_probe
                .cmp(&b_probe)
                .then_with(|| a.ewma_latency_ms.cmp(&b.ewma_latency_ms))
                .then_with(|| a.request.addon_id.cmp(&b.request.addon_id))
        });

        targets.truncate(max_targets);
        Ok(targets)
    }
}

// ---------------------------------------------------------------------------
// Minimal no_std JSON helpers for capability manifests
// ---------------------------------------------------------------------------

fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push((b.to_ascii_lowercase()) as char);
    }
    out
}

/// Finds the byte index immediately following `"<key>"` and `:`.
fn find_json_key_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", key);
    let bytes = json.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if !in_str && json[i..].starts_with(&needle) {
                let after_key = i + needle.len();
                let rest = json[after_key..].trim_start();
                if let Some(after_colon) = rest.strip_prefix(':') {
                    return Some(after_colon.trim_start());
                }
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if in_str && bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        i += 1;
    }
    None
}

fn parse_json_string_at(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, &rest[idx + 1..])),
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let val = find_json_key_value(json, key)?;
    let (s, _) = parse_json_string_at(val)?;
    Some(s)
}

fn extract_json_string_array(json: &str, key: &str) -> Option<Vec<String>> {
    let val = find_json_key_value(json, key)?;
    let mut rest = val.strip_prefix('[')?.trim_start();
    let mut items = Vec::new();
    if rest.starts_with(']') {
        return Some(items);
    }
    loop {
        let (item, after) = parse_json_string_at(rest)?;
        items.push(item);
        rest = after.trim_start();
        if let Some(r) = rest.strip_prefix(',') {
            rest = r.trim_start();
        } else if rest.starts_with(']') {
            return Some(items);
        } else {
            return None;
        }
    }
}

fn extract_json_u64(json: &str, key: &str) -> Option<u64> {
    let val = find_json_key_value(json, key)?;
    let end = val
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if end == 0 {
        return None;
    }
    val[..end].parse::<u64>().ok()
}

fn extract_json_bool(json: &str, key: &str) -> Option<bool> {
    let val = find_json_key_value(json, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"{
        "id": "org.stremio.cinemeta",
        "name": "Cinemeta",
        "version": "3.0.14",
        "base_url": "https://v3-cinemeta.strem.io",
        "allowed_domains": ["v3-cinemeta.strem.io", "*.strem.io"],
        "resources": ["catalog", "meta", "subtitles"],
        "max_timeout_ms": 4000,
        "max_response_bytes": 524288
    }"#;

    #[test]
    fn parse_manifest_and_enforce_sandbox_gate() {
        let manifest = parse_manifest_json(SAMPLE_MANIFEST).expect("valid manifest");
        assert_eq!(manifest.id, "org.stremio.cinemeta");
        assert_eq!(manifest.max_timeout_ms, 4000);
        assert_eq!(manifest.max_response_bytes, 524_288);
        assert!(manifest.allows_host("v3-cinemeta.strem.io"));
        assert!(manifest.allows_host("cdn.strem.io"));
        assert!(!manifest.allows_host("evil-strem.io"));
        assert!(!manifest.allows_host("strem.io"));

        let mut gate = SandboxGate::new();
        gate.register(manifest);

        // Allowed request passes.
        let ok = gate
            .check_request(
                "org.stremio.cinemeta",
                ResourceKind::Catalog,
                "https://v3-cinemeta.strem.io/catalog/movie/top.json",
                3000,
            )
            .expect("valid request");
        assert_eq!(ok.host, "v3-cinemeta.strem.io");

        // Undeclared resource rejected.
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Stream,
                "https://v3-cinemeta.strem.io/stream/movie/tt0111161.json",
                3000,
            ),
            Err(GateError::UndeclaredResource(ResourceKind::Stream))
        );

        // Undeclared host rejected.
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Catalog,
                "https://evil.example.com/catalog/movie/top.json",
                3000,
            ),
            Err(GateError::UndeclaredHost("evil.example.com".to_string()))
        );

        // Disallowed HTTP scheme rejected when allow_http=false.
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Catalog,
                "http://v3-cinemeta.strem.io/catalog/movie/top.json",
                3000,
            ),
            Err(GateError::DisallowedScheme)
        );

        // Path traversal (raw and percent-encoded) rejected.
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Meta,
                "https://v3-cinemeta.strem.io/meta/../../etc/passwd",
                2000,
            ),
            Err(GateError::PathTraversal)
        );
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Meta,
                "https://v3-cinemeta.strem.io/meta/%2e%2e/secret.json",
                2000,
            ),
            Err(GateError::PathTraversal)
        );

        // Timeout exceeded rejected.
        assert_eq!(
            gate.check_request(
                "org.stremio.cinemeta",
                ResourceKind::Catalog,
                "https://v3-cinemeta.strem.io/catalog/movie/top.json",
                9000,
            ),
            Err(GateError::TimeoutExceeded {
                requested_ms: 9000,
                max_ms: 4000,
            })
        );

        // Oversized payload rejected.
        assert!(gate.check_response_size("org.stremio.cinemeta", 524_288).is_ok());
        assert_eq!(
            gate.check_response_size("org.stremio.cinemeta", 524_289),
            Err(GateError::PayloadTooLarge {
                bytes: 524_289,
                max_bytes: 524_288,
            })
        );
    }

    #[test]
    fn manifest_rejects_wildcard_all_and_invalid_limits() {
        let bad_wildcard = r#"{
            "id": "bad",
            "name": "Bad",
            "allowed_domains": ["*"],
            "resources": ["stream"]
        }"#;
        assert!(matches!(
            parse_manifest_json(bad_wildcard),
            Err(ManifestError::InvalidDomain(_))
        ));

        let bad_limit = r#"{
            "id": "bad2",
            "name": "Bad2",
            "allowed_domains": ["ok.example.com"],
            "resources": ["stream"],
            "max_response_bytes": 0
        }"#;
        assert_eq!(
            parse_manifest_json(bad_limit),
            Err(ManifestError::InvalidLimit("max_response_bytes"))
        );
    }

    #[test]
    fn fanout_router_ranks_by_latency_and_trips_circuit_breaker() {
        let mut router = AddonRouter::new(RouterConfig {
            failure_threshold: 2,
            cooldown_ms: 30_000,
            latency_ewma_alpha_permille: 500,
        });

        let a1 = parse_manifest_json(
            r#"{
                "id": "addon-fast",
                "name": "Fast",
                "base_url": "https://fast.example.org",
                "allowed_domains": ["fast.example.org"],
                "resources": ["stream"],
                "max_timeout_ms": 5000
            }"#,
        )
        .unwrap();
        let a2 = parse_manifest_json(
            r#"{
                "id": "addon-slow",
                "name": "Slow",
                "base_url": "https://slow.example.org",
                "allowed_domains": ["slow.example.org"],
                "resources": ["stream"],
                "max_timeout_ms": 5000
            }"#,
        )
        .unwrap();
        let a3 = parse_manifest_json(
            r#"{
                "id": "addon-flaky",
                "name": "Flaky",
                "base_url": "https://flaky.example.org",
                "allowed_domains": ["flaky.example.org"],
                "resources": ["stream"],
                "max_timeout_ms": 5000
            }"#,
        )
        .unwrap();

        router.register_addon(a1);
        router.register_addon(a2);
        router.register_addon(a3);

        router.record_success("addon-fast", 40);
        router.record_success("addon-slow", 400);
        router.record_success("addon-flaky", 20);

        // Trip circuit breaker on addon-flaky (2 consecutive failures at t=1000, t=2000).
        router.record_failure("addon-flaky", 1_000);
        router.record_failure("addon-flaky", 2_000);
        assert_eq!(
            router.effective_circuit_state("addon-flaky", 10_000),
            Some(CircuitState::Open {
                opened_at_ms: 2_000
            })
        );

        // At t=10_000 (within cooldown), fan-out skips addon-flaky and ranks fast before slow.
        let plan = router
            .plan_fanout(ResourceKind::Stream, "stream/movie/tt0111161.json", 10_000, 4)
            .expect("fanout plan");
        let ids: Vec<&str> = plan.iter().map(|t| t.request.addon_id.as_str()).collect();
        assert_eq!(ids, alloc::vec!["addon-fast", "addon-slow"]);

        // At t=35_000 (cooldown elapsed), addon-flaky enters HalfOpen and is placed after Closed addons.
        let plan2 = router
            .plan_fanout(ResourceKind::Stream, "stream/movie/tt0111161.json", 35_000, 4)
            .expect("fanout with half-open probe");
        let ids2: Vec<&str> = plan2.iter().map(|t| t.request.addon_id.as_str()).collect();
        assert_eq!(ids2, alloc::vec!["addon-fast", "addon-slow", "addon-flaky"]);
        assert_eq!(plan2[2].circuit_state, CircuitState::HalfOpen);

        // Probe succeeds -> circuit closes and addon-flaky is ranked #1 again (lowest latency).
        router.record_success("addon-flaky", 20);
        let plan3 = router
            .plan_fanout(ResourceKind::Stream, "stream/movie/tt0111161.json", 36_000, 2)
            .expect("fanout after recovery");
        let ids3: Vec<&str> = plan3.iter().map(|t| t.request.addon_id.as_str()).collect();
        assert_eq!(ids3, alloc::vec!["addon-flaky", "addon-fast"]);

        // Path traversal in fanout suffix is rejected outright.
        assert_eq!(
            router.plan_fanout(ResourceKind::Stream, "../../etc/passwd", 36_000, 2),
            Err(GateError::PathTraversal)
        );
    }
}
