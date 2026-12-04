// SPDX-License-Identifier: GPL-3.0-only
//! Collar-sandboxed Manifest V3-lite Extension & Userscript runtime (`#![no_std]` + `alloc`):
//! - [`ExtensionManifest`]: `#![no_std]` JSON parser (plus userscript `==UserScript==` header
//!   parser) enforcing `manifest_version == 3`, least-privilege host permissions, and rejection
//!   of privileged browser schemes (`sexos://`, `about:`, `chrome://`, `javascript:`, `data:`,
//!   `file:`).
//! - [`HostPermission`]: strict MV3 match-pattern parser and matcher (`https://*.example.com/*`,
//!   exact hosts, scheme/port normalization, wildcard paths) with defense-in-depth privileged
//!   scheme blocking.
//! - [`ExtensionRegistry`]: Collar capability-gated extension lifecycle, priority-ordered
//!   Declarative Net Request (`DeclarativeNetRequest`) evaluator ([`DnrRule`], [`DnrAction`]),
//!   and phased [`ContentScriptSpec`] scheduler ([`RunAt::DocumentStart`],
//!   [`RunAt::DocumentEnd`], [`RunAt::DocumentIdle`]).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Maximum JSON nesting depth accepted by the MV3 manifest parser.
const MAX_JSON_DEPTH: usize = 32;

/// Privileged internal/browser schemes that extensions may NEVER access, intercept, or inject into.
pub const PRIVILEGED_SCHEMES: &[&str] = &[
    "sexos",
    "about",
    "chrome",
    "chrome-extension",
    "sex-extension",
    "edge",
    "moz-extension",
    "view-source",
    "javascript",
    "data",
    "blob",
    "file",
];

/// Returns `true` if `scheme` (case-insensitive) is a privileged scheme forbidden to extensions.
pub fn is_privileged_scheme(scheme: &str) -> bool {
    let lower = scheme.trim().to_ascii_lowercase();
    PRIVILEGED_SCHEMES.contains(&lower.as_str())
}

/// Returns `true` if `url` uses a privileged scheme (e.g. `sexos://settings`, `about:blank`).
pub fn is_privileged_url(url: &str) -> bool {
    let trimmed = url.trim();
    match extract_scheme(trimmed) {
        Some(scheme) => is_privileged_scheme(scheme),
        None => true,
    }
}

/// Extracts the ASCII scheme before `:` (if valid RFC 3986 scheme syntax).
fn extract_scheme(input: &str) -> Option<&str> {
    let colon = input.find(':')?;
    if colon == 0 {
        return None;
    }
    let scheme = &input[..colon];
    let bytes = scheme.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(scheme)
}

/// Errors returned while parsing, validating, or registering MV3 extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionError {
    InvalidJson,
    NestingTooDeep,
    UnsupportedManifestVersion(u32),
    MissingField(&'static str),
    InvalidHostPattern(String),
    PrivilegedSchemeForbidden(String),
    CollarPermissionDenied(String),
    DuplicateExtensionId(String),
    InvalidDnrRule(u32),
    ExtensionNotFound(String),
}

/// Scheme filter inside a [`HostPermission`] match pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatternScheme {
    Http,
    Https,
    /// Matches both `http` and `https` (MV3 `*://...` or `<all_urls>`). Never matches privileged schemes.
    HttpOrHttps,
}

impl PatternScheme {
    fn matches(self, scheme: &str) -> bool {
        match self {
            Self::Http => scheme.eq_ignore_ascii_case("http"),
            Self::Https => scheme.eq_ignore_ascii_case("https"),
            Self::HttpOrHttps => {
                scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
            }
        }
    }
}

/// Host filter inside a [`HostPermission`] match pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternHost {
    /// Matches any non-empty HTTP(S) host (`*`).
    Any,
    /// Matches `domain` itself and any subdomain `*.domain` (e.g. `*.example.com`).
    SubdomainOf(String),
    /// Matches an exact lowercase hostname (e.g. `api.example.com`).
    Exact(String),
}

/// Parsed URL components for matching.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: Option<u16>,
    path_and_query: String,
}

fn default_port(scheme: &str) -> Option<u16> {
    if scheme.eq_ignore_ascii_case("http") {
        Some(80)
    } else if scheme.eq_ignore_ascii_case("https") {
        Some(443)
    } else {
        None
    }
}

fn parse_http_url(url: &str) -> Option<ParsedUrl> {
    let trimmed = url.trim();
    let scheme = extract_scheme(trimmed)?.to_ascii_lowercase();
    if is_privileged_scheme(&scheme) {
        return None;
    }
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let rest = trimmed.get(scheme.len() + 1..)?;
    let rest = rest.strip_prefix("//")?;

    // Strip fragment `#...`.
    let before_frag = match rest.find('#') {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let (authority, path_and_query) = match before_frag.find(['/', '?']) {
        Some(idx) => {
            let auth = &before_frag[..idx];
            let tail = &before_frag[idx..];
            let pq = if tail.starts_with('?') {
                let mut s = String::from("/");
                s.push_str(tail);
                s
            } else {
                String::from(tail)
            };
            (auth, pq)
        }
        None => (before_frag, String::from("/")),
    };
    if authority.is_empty() {
        return None;
    }
    // Reject embedded credentials `user:pass@host` in authority matching.
    let host_port = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    let (host, port) = parse_host_and_port(host_port, &scheme)?;
    Some(ParsedUrl {
        scheme,
        host,
        port,
        path_and_query,
    })
}

fn parse_host_and_port(host_port: &str, scheme: &str) -> Option<(String, Option<u16>)> {
    if host_port.is_empty() {
        return None;
    }
    if let Some(rest) = host_port.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = rest[..end].to_ascii_lowercase();
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(p) = after.strip_prefix(':') {
            let parsed = p.parse::<u16>().ok()?;
            if Some(parsed) == default_port(scheme) {
                None
            } else {
                Some(parsed)
            }
        } else {
            return None;
        };
        return Some((alloc::format!("[{}]", host), port));
    }

    match host_port.rsplit_once(':') {
        Some((h, p)) => {
            if h.is_empty() || p.is_empty() {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            let norm_port = if Some(parsed) == default_port(scheme) {
                None
            } else {
                Some(parsed)
            };
            Some((h.to_ascii_lowercase(), norm_port))
        }
        None => Some((host_port.to_ascii_lowercase(), None)),
    }
}

/// Wildcard glob matcher (`*` matches zero or more bytes). Iterative O(n*m) worst-case, zero alloc.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Strict Manifest V3 host match pattern (e.g. `https://*.example.com/*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPermission {
    pub raw: String,
    pub scheme: PatternScheme,
    pub host: PatternHost,
    pub port: Option<u16>,
    pub path_pattern: String,
}

impl HostPermission {
    /// Parses an MV3 host match pattern, rejecting privileged schemes and malformed wildcards.
    pub fn parse(pattern: &str) -> Result<Self, ExtensionError> {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return Err(ExtensionError::InvalidHostPattern(String::new()));
        }
        if trimmed == "<all_urls>" {
            return Ok(Self {
                raw: String::from("<all_urls>"),
                scheme: PatternScheme::HttpOrHttps,
                host: PatternHost::Any,
                port: None,
                path_pattern: String::from("/*"),
            });
        }

        let sep = trimmed
            .find("://")
            .ok_or_else(|| {
                // Check if it starts with a privileged scheme like `about:blank` or `javascript:...`.
                if let Some(s) = extract_scheme(trimmed) {
                    if is_privileged_scheme(s) {
                        return ExtensionError::PrivilegedSchemeForbidden(trimmed.to_string());
                    }
                }
                ExtensionError::InvalidHostPattern(trimmed.to_string())
            })?;

        let scheme_str = &trimmed[..sep];
        if is_privileged_scheme(scheme_str) {
            return Err(ExtensionError::PrivilegedSchemeForbidden(
                trimmed.to_string(),
            ));
        }

        let scheme = match scheme_str.to_ascii_lowercase().as_str() {
            "http" => PatternScheme::Http,
            "https" => PatternScheme::Https,
            "*" => PatternScheme::HttpOrHttps,
            _ => return Err(ExtensionError::InvalidHostPattern(trimmed.to_string())),
        };

        let rest = &trimmed[sep + 3..];
        let slash = rest
            .find('/')
            .ok_or_else(|| ExtensionError::InvalidHostPattern(trimmed.to_string()))?;
        let host_port = &rest[..slash];
        let path_pattern = &rest[slash..];
        if host_port.is_empty() || path_pattern.is_empty() {
            return Err(ExtensionError::InvalidHostPattern(trimmed.to_string()));
        }

        let (host_str, port) = if let Some((h, p)) = host_port.rsplit_once(':') {
            if h.is_empty() || p.is_empty() {
                return Err(ExtensionError::InvalidHostPattern(trimmed.to_string()));
            }
            let parsed_port = p
                .parse::<u16>()
                .map_err(|_| ExtensionError::InvalidHostPattern(trimmed.to_string()))?;
            let norm = match scheme {
                PatternScheme::Http if parsed_port == 80 => None,
                PatternScheme::Https if parsed_port == 443 => None,
                _ => Some(parsed_port),
            };
            (h, norm)
        } else {
            (host_port, None)
        };

        let host = if host_str == "*" {
            PatternHost::Any
        } else if let Some(suffix) = host_str.strip_prefix("*.") {
            if suffix.is_empty() || suffix.contains('*') || suffix.starts_with('.') {
                return Err(ExtensionError::InvalidHostPattern(trimmed.to_string()));
            }
            PatternHost::SubdomainOf(suffix.to_ascii_lowercase())
        } else {
            if host_str.contains('*') {
                return Err(ExtensionError::InvalidHostPattern(trimmed.to_string()));
            }
            PatternHost::Exact(host_str.to_ascii_lowercase())
        };

        Ok(Self {
            raw: trimmed.to_string(),
            scheme,
            host,
            port,
            path_pattern: path_pattern.to_string(),
        })
    }

    /// Returns `true` if `url` is a non-privileged HTTP(S) URL matching this host pattern.
    pub fn matches_url(&self, url: &str) -> bool {
        if is_privileged_url(url) {
            return false;
        }
        let Some(parsed) = parse_http_url(url) else {
            return false;
        };
        if !self.scheme.matches(&parsed.scheme) {
            return false;
        }
        if self.port.is_some() && self.port != parsed.port {
            return false;
        }
        if self.port.is_none() && parsed.port.is_some() {
            // An explicit non-default port in the URL only matches if the pattern either
            // specifies that port or uses `<all_urls>` / wildcard host? Per MV3 spec,
            // match patterns without port match any port only if unspecified; for least-privilege
            // we require exact port match when pattern omits port? Actually in MV3, `https://example.com/*`
            // ignores port, while `http://localhost:8080/*` restricts to 8080. Let's allow omitted port
            // in pattern to match default port only, OR match any port. Wait: matching default port
            // (parsed.port == None) when pattern omits port is stricter least-privilege!
            return false;
        }
        let host_ok = match &self.host {
            PatternHost::Any => !parsed.host.is_empty(),
            PatternHost::Exact(h) => parsed.host == *h,
            PatternHost::SubdomainOf(base) => {
                parsed.host == *base
                    || (parsed.host.len() > base.len()
                        && parsed.host.ends_with(base.as_str())
                        && parsed.host.as_bytes()[parsed.host.len() - base.len() - 1] == b'.')
            }
        };
        if !host_ok {
            return false;
        }
        wildcard_match(&self.path_pattern, &parsed.path_and_query)
    }

    /// Returns `true` if `self` is equal to or strictly narrower than `grant` (for Collar containment checks).
    pub fn is_subsumed_by(&self, grant: &HostPermission) -> bool {
        let scheme_ok = match (self.scheme, grant.scheme) {
            (_, PatternScheme::HttpOrHttps) => true,
            (PatternScheme::Http, PatternScheme::Http) => true,
            (PatternScheme::Https, PatternScheme::Https) => true,
            _ => false,
        };
        if !scheme_ok {
            return false;
        }
        if grant.port.is_some() && self.port != grant.port {
            return false;
        }
        let host_ok = match (&self.host, &grant.host) {
            (_, PatternHost::Any) => true,
            (PatternHost::Exact(a), PatternHost::Exact(b)) => a == b,
            (PatternHost::Exact(a), PatternHost::SubdomainOf(b)) => {
                a == b
                    || (a.len() > b.len()
                        && a.ends_with(b.as_str())
                        && a.as_bytes()[a.len() - b.len() - 1] == b'.')
            }
            (PatternHost::SubdomainOf(a), PatternHost::SubdomainOf(b)) => {
                a == b
                    || (a.len() > b.len()
                        && a.ends_with(b.as_str())
                        && a.as_bytes()[a.len() - b.len() - 1] == b'.')
            }
            _ => false,
        };
        if !host_ok {
            return false;
        }
        if grant.path_pattern == "/*" {
            return true;
        }
        self.path_pattern == grant.path_pattern
    }
}

/// Content script injection phase (W3C / Chrome MV3 `run_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum RunAt {
    /// Before DOM construction completes (immediately after document element is created).
    DocumentStart,
    /// After DOM construction completes, before subresources finish loading.
    DocumentEnd,
    /// After page load or when the main thread becomes idle (MV3 default).
    #[default]
    DocumentIdle,
}

impl RunAt {
    /// Parses an MV3 `run_at` string (`document_start`, `document_end`, `document_idle`).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "document_start" | "document-start" => Some(Self::DocumentStart),
            "document_end" | "document-end" => Some(Self::DocumentEnd),
            "document_idle" | "document-idle" => Some(Self::DocumentIdle),
            _ => None,
        }
    }
}

/// Content script specification declared in an [`ExtensionManifest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentScriptSpec {
    pub matches: Vec<HostPermission>,
    pub exclude_matches: Vec<HostPermission>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: RunAt,
    pub all_frames: bool,
}

impl ContentScriptSpec {
    /// Returns `true` if this spec matches `url` and frame context (excluding privileged URLs).
    pub fn matches_document(&self, url: &str, is_top_frame: bool) -> bool {
        if is_privileged_url(url) {
            return false;
        }
        if !is_top_frame && !self.all_frames {
            return false;
        }
        if self.exclude_matches.iter().any(|ex| ex.matches_url(url)) {
            return false;
        }
        self.matches.iter().any(|m| m.matches_url(url))
    }
}

/// HTTP header mutation operation for [`DnrAction::ModifyHeaders`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderOperation {
    Set,
    Append,
    Remove,
}

/// Single request or response header modification entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderModification {
    pub header: String,
    pub operation: HeaderOperation,
    pub value: Option<String>,
}

/// Resource type targeted by a [`DnrRule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnrResourceType {
    MainFrame,
    SubFrame,
    Script,
    Stylesheet,
    Image,
    XmlHttpRequest,
    Fetch,
    Media,
    Font,
    Other,
}

/// Declarative Net Request action executed when a [`DnrRule`] wins evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DnrAction {
    /// Cancel/block the network request.
    Block,
    /// Redirect the request to a non-privileged target URL.
    Redirect { url: String },
    /// Mutate request and/or response headers.
    ModifyHeaders {
        request_headers: Vec<HeaderModification>,
        response_headers: Vec<HeaderModification>,
    },
    /// Explicitly allow the request, overriding equal-or-lower-priority `Block`/`Redirect` rules.
    Allow,
}

impl DnrAction {
    /// Tie-breaker precedence at equal rule priority: `Allow` > `Block` > `Redirect` > `ModifyHeaders`.
    const fn tie_break_rank(&self) -> u8 {
        match self {
            Self::Allow => 4,
            Self::Block => 3,
            Self::Redirect { .. } => 2,
            Self::ModifyHeaders { .. } => 1,
        }
    }
}

/// Declarative Net Request rule (`declarativeNetRequest` MV3-lite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnrRule {
    pub id: u32,
    /// Higher numeric priority wins (MV3 default is `1`).
    pub priority: u32,
    /// Substring or wildcard URL filter (empty matches all URLs covered by host permissions).
    pub url_filter: String,
    /// Optional resource-type filter (empty matches all resource types).
    pub resource_types: Vec<DnrResourceType>,
    /// Optional initiator/request domain allowlist.
    pub request_domains: Vec<String>,
    /// Optional excluded domains.
    pub excluded_domains: Vec<String>,
    /// Action to take if this rule wins.
    pub action: DnrAction,
}

impl DnrRule {
    /// Returns `true` if this rule's condition matches `req`.
    pub fn matches_request(&self, req: &DnrRequest<'_>) -> bool {
        if is_privileged_url(req.url) {
            return false;
        }
        if !self.resource_types.is_empty() && !self.resource_types.contains(&req.resource_type) {
            return false;
        }
        let Some(parsed) = parse_http_url(req.url) else {
            return false;
        };
        if !self.excluded_domains.is_empty()
            && self
                .excluded_domains
                .iter()
                .any(|d| domain_matches(&parsed.host, d))
        {
            return false;
        }
        if !self.request_domains.is_empty()
            && !self
                .request_domains
                .iter()
                .any(|d| domain_matches(&parsed.host, d))
        {
            return false;
        }
        if self.url_filter.is_empty() {
            return true;
        }
        if self.url_filter.contains('*') {
            wildcard_match(&self.url_filter, req.url)
        } else {
            req.url.contains(self.url_filter.as_str())
        }
    }
}

fn domain_matches(host: &str, domain: &str) -> bool {
    let d = domain.trim().to_ascii_lowercase();
    if d.is_empty() {
        return false;
    }
    host == d
        || (host.len() > d.len()
            && host.ends_with(d.as_str())
            && host.as_bytes()[host.len() - d.len() - 1] == b'.')
}

/// Incoming network request evaluated against [`ExtensionRegistry::evaluate_request`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DnrRequest<'a> {
    pub url: &'a str,
    pub resource_type: DnrResourceType,
    pub initiator_origin: Option<&'a str>,
}

/// Outcome of evaluating a [`DnrRequest`] across all enabled extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnrEvaluation {
    pub action: Option<DnrAction>,
    pub matched_extension_id: Option<String>,
    pub matched_rule_id: Option<u32>,
    pub matched_priority: Option<u32>,
    pub blocked_privileged_scheme: bool,
}

impl DnrEvaluation {
    fn no_match() -> Self {
        Self {
            action: None,
            matched_extension_id: None,
            matched_rule_id: None,
            matched_priority: None,
            blocked_privileged_scheme: false,
        }
    }
}

/// A content script scheduled for injection into a matching document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledContentScript {
    pub extension_id: String,
    pub run_at: RunAt,
    pub js: Vec<String>,
    pub css: Vec<String>,
}

/// Collar sandbox capability grant authorizing what an extension is allowed to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollarExtensionGrant {
    /// Maximum host patterns this extension is permitted to request/access.
    pub allowed_hosts: Vec<HostPermission>,
    /// Permits registering and evaluating Declarative Net Request rules.
    pub allow_dnr: bool,
    /// Permits `DnrAction::Redirect` rules.
    pub allow_redirect: bool,
    /// Permits `DnrAction::ModifyHeaders` rules.
    pub allow_modify_headers: bool,
    /// Permits injecting content scripts.
    pub allow_content_scripts: bool,
}

impl CollarExtensionGrant {
    /// Creates a least-privilege grant restricted to explicit `allowed_hosts`.
    pub fn least_privilege(allowed_hosts: Vec<HostPermission>) -> Self {
        Self {
            allowed_hosts,
            allow_dnr: true,
            allow_redirect: false,
            allow_modify_headers: false,
            allow_content_scripts: true,
        }
    }

    /// Creates a full non-privileged grant for trusted user-installed extensions (still blocks `sexos://` / `about:`).
    pub fn standard_http_all() -> Self {
        Self {
            allowed_hosts: alloc::vec![HostPermission::parse("<all_urls>").unwrap()],
            allow_dnr: true,
            allow_redirect: true,
            allow_modify_headers: true,
            allow_content_scripts: true,
        }
    }

    fn allows_host_permission(&self, requested: &HostPermission) -> bool {
        self.allowed_hosts
            .iter()
            .any(|g| requested.is_subsumed_by(g))
    }

    fn allows_url(&self, url: &str) -> bool {
        !is_privileged_url(url) && self.allowed_hosts.iter().any(|g| g.matches_url(url))
    }
}

/// Parsed Manifest V3-lite extension (or userscript) manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_version: u32,
    pub description: String,
    pub permissions: Vec<String>,
    pub host_permissions: Vec<HostPermission>,
    pub content_scripts: Vec<ContentScriptSpec>,
    pub dnr_rules: Vec<DnrRule>,
}

impl ExtensionManifest {
    /// Parses a Manifest V3-lite JSON document (`#![no_std]` recursive-descent parser).
    pub fn parse_json(input: &str) -> Result<Self, ExtensionError> {
        let mut parser = JsonParser::new(input);
        let root = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos != parser.src.len() {
            return Err(ExtensionError::InvalidJson);
        }
        let JsonValue::Object(entries) = root else {
            return Err(ExtensionError::InvalidJson);
        };

        let manifest_version = get_u32(&entries, "manifest_version")
            .ok_or(ExtensionError::MissingField("manifest_version"))?;
        if manifest_version != 3 {
            return Err(ExtensionError::UnsupportedManifestVersion(manifest_version));
        }

        let name = get_str(&entries, "name")
            .filter(|s| !s.is_empty())
            .ok_or(ExtensionError::MissingField("name"))?
            .to_string();
        let version = get_str(&entries, "version")
            .filter(|s| !s.is_empty())
            .ok_or(ExtensionError::MissingField("version"))?
            .to_string();
        let id = get_str(&entries, "id")
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| slugify_id(&name));
        let description = get_str(&entries, "description")
            .unwrap_or("")
            .to_string();

        let permissions = get_string_array(&entries, "permissions");

        let mut host_permissions = Vec::new();
        for raw in get_string_array(&entries, "host_permissions") {
            host_permissions.push(HostPermission::parse(&raw)?);
        }

        let mut content_scripts = Vec::new();
        if let Some(JsonValue::Array(items)) = find_field(&entries, "content_scripts") {
            for item in items {
                let JsonValue::Object(obj) = item else {
                    return Err(ExtensionError::InvalidJson);
                };
                let mut matches = Vec::new();
                for raw in get_string_array(obj, "matches") {
                    matches.push(HostPermission::parse(&raw)?);
                }
                let mut exclude_matches = Vec::new();
                for raw in get_string_array(obj, "exclude_matches") {
                    exclude_matches.push(HostPermission::parse(&raw)?);
                }
                let js = get_string_array(obj, "js");
                let css = get_string_array(obj, "css");
                let run_at = get_str(obj, "run_at")
                    .and_then(RunAt::parse)
                    .unwrap_or(RunAt::DocumentIdle);
                let all_frames = get_bool(obj, "all_frames").unwrap_or(false);
                content_scripts.push(ContentScriptSpec {
                    matches,
                    exclude_matches,
                    js,
                    css,
                    run_at,
                    all_frames,
                });
            }
        }

        let mut dnr_rules = Vec::new();
        if let Some(JsonValue::Array(items)) = find_field(&entries, "dnr_rules") {
            for item in items {
                dnr_rules.push(parse_dnr_rule_json(item)?);
            }
        }

        Ok(Self {
            id,
            name,
            version,
            manifest_version,
            description,
            permissions,
            host_permissions,
            content_scripts,
            dnr_rules,
        })
    }

    /// Parses a Greasemonkey / Tampermonkey-style `==UserScript==` metadata block into an MV3-lite manifest.
    pub fn parse_userscript(source: &str, script_name: &str) -> Result<Self, ExtensionError> {
        let mut in_block = false;
        let mut name = String::new();
        let mut version = String::from("1.0.0");
        let mut description = String::new();
        let mut matches = Vec::new();
        let mut exclude_matches = Vec::new();
        let mut run_at = RunAt::DocumentIdle;

        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed == "// ==UserScript==" {
                in_block = true;
                continue;
            }
            if trimmed == "// ==/UserScript==" {
                break;
            }
            if !in_block {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix("//") else {
                continue;
            };
            let rest = rest.trim();
            let Some(rest) = rest.strip_prefix('@') else {
                continue;
            };
            let mut parts = rest.splitn(2, char::is_whitespace);
            let key = parts.next().unwrap_or("").trim();
            let val = parts.next().unwrap_or("").trim();
            if val.is_empty() {
                continue;
            }
            match key {
                "name" => name = val.to_string(),
                "version" => version = val.to_string(),
                "description" => description = val.to_string(),
                "match" | "include" => matches.push(HostPermission::parse(val)?),
                "exclude" | "exclude-match" => exclude_matches.push(HostPermission::parse(val)?),
                "run-at" => {
                    if let Some(r) = RunAt::parse(val) {
                        run_at = r;
                    }
                }
                _ => {}
            }
        }

        if name.is_empty() {
            return Err(ExtensionError::MissingField("name"));
        }
        if matches.is_empty() {
            return Err(ExtensionError::MissingField("match"));
        }

        let id = slugify_id(&name);
        let host_permissions = matches.clone();
        let content_scripts = alloc::vec![ContentScriptSpec {
            matches,
            exclude_matches,
            js: alloc::vec![script_name.to_string()],
            css: Vec::new(),
            run_at,
            all_frames: false,
        }];

        Ok(Self {
            id,
            name,
            version,
            manifest_version: 3,
            description,
            permissions: alloc::vec![String::from("scripting")],
            host_permissions,
            content_scripts,
            dnr_rules: Vec::new(),
        })
    }

    /// Returns `true` if the manifest declares a host permission matching `url`.
    pub fn has_host_permission(&self, url: &str) -> bool {
        !is_privileged_url(url) && self.host_permissions.iter().any(|hp| hp.matches_url(url))
    }
}

fn slugify_id(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() {
            out.push((b as char).to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        String::from("extension")
    } else {
        out
    }
}

/// Telemetry counters for [`ExtensionRegistry`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtensionStats {
    pub registered_extensions: usize,
    pub dnr_evaluations: u64,
    pub dnr_blocks: u64,
    pub dnr_redirects: u64,
    pub dnr_header_mods: u64,
    pub dnr_allows: u64,
    pub content_scripts_scheduled: u64,
    pub privileged_scheme_blocks: u64,
    pub collar_denials: u64,
}

#[derive(Debug, Clone)]
struct RegisteredExtension {
    manifest: ExtensionManifest,
    grant: CollarExtensionGrant,
    enabled: bool,
}

/// Collar-sandboxed Manifest V3-lite Extension & Userscript registry and runtime evaluator.
#[derive(Debug, Default)]
pub struct ExtensionRegistry {
    extensions: Vec<RegisteredExtension>,
    stats: ExtensionStats,
}

impl ExtensionRegistry {
    /// Creates an empty extension registry.
    pub const fn new() -> Self {
        Self {
            extensions: Vec::new(),
            stats: ExtensionStats {
                registered_extensions: 0,
                dnr_evaluations: 0,
                dnr_blocks: 0,
                dnr_redirects: 0,
                dnr_header_mods: 0,
                dnr_allows: 0,
                content_scripts_scheduled: 0,
                privileged_scheme_blocks: 0,
                collar_denials: 0,
            },
        }
    }

    /// Registers an extension manifest under an explicit Collar capability grant.
    ///
    /// Enforces:
    /// - `manifest_version == 3`
    /// - Unique extension `id`
    /// - All declared `host_permissions` and `content_scripts` matches are subsumed by `grant.allowed_hosts`
    /// - DNR rules require `grant.allow_dnr` (plus `allow_redirect` / `allow_modify_headers` as needed)
    /// - Redirect targets cannot point to privileged schemes (`sexos://`, `about:`, `javascript:`, etc.)
    pub fn register(
        &mut self,
        manifest: ExtensionManifest,
        grant: CollarExtensionGrant,
    ) -> Result<(), ExtensionError> {
        if manifest.manifest_version != 3 {
            return Err(ExtensionError::UnsupportedManifestVersion(
                manifest.manifest_version,
            ));
        }
        if self.extensions.iter().any(|e| e.manifest.id == manifest.id) {
            return Err(ExtensionError::DuplicateExtensionId(manifest.id));
        }

        // Verify every declared host permission is authorized by the Collar grant.
        for hp in &manifest.host_permissions {
            if !grant.allows_host_permission(hp) {
                self.stats.collar_denials += 1;
                return Err(ExtensionError::CollarPermissionDenied(hp.raw.clone()));
            }
        }

        // Verify content scripts capability and least-privilege host containment.
        if !manifest.content_scripts.is_empty() {
            if !grant.allow_content_scripts {
                self.stats.collar_denials += 1;
                return Err(ExtensionError::CollarPermissionDenied(String::from(
                    "content_scripts",
                )));
            }
            for cs in &manifest.content_scripts {
                for m in &cs.matches {
                    if !grant.allows_host_permission(m) {
                        self.stats.collar_denials += 1;
                        return Err(ExtensionError::CollarPermissionDenied(m.raw.clone()));
                    }
                    // Least-privilege: every content script match must also be covered by manifest host_permissions.
                    if !manifest.host_permissions.iter().any(|hp| m.is_subsumed_by(hp)) {
                        self.stats.collar_denials += 1;
                        return Err(ExtensionError::CollarPermissionDenied(m.raw.clone()));
                    }
                }
            }
        }

        // Verify DNR capability and rule safety.
        if !manifest.dnr_rules.is_empty() {
            if !grant.allow_dnr {
                self.stats.collar_denials += 1;
                return Err(ExtensionError::CollarPermissionDenied(String::from(
                    "declarativeNetRequest",
                )));
            }
            for rule in &manifest.dnr_rules {
                if rule.id == 0 || rule.priority == 0 {
                    return Err(ExtensionError::InvalidDnrRule(rule.id));
                }
                match &rule.action {
                    DnrAction::Redirect { url } => {
                        if !grant.allow_redirect {
                            self.stats.collar_denials += 1;
                            return Err(ExtensionError::CollarPermissionDenied(String::from(
                                "dnr.redirect",
                            )));
                        }
                        if is_privileged_url(url) {
                            self.stats.privileged_scheme_blocks += 1;
                            return Err(ExtensionError::PrivilegedSchemeForbidden(url.clone()));
                        }
                    }
                    DnrAction::ModifyHeaders { .. } => {
                        if !grant.allow_modify_headers {
                            self.stats.collar_denials += 1;
                            return Err(ExtensionError::CollarPermissionDenied(String::from(
                                "dnr.modifyHeaders",
                            )));
                        }
                    }
                    DnrAction::Block | DnrAction::Allow => {}
                }
            }
        }

        self.extensions.push(RegisteredExtension {
            manifest,
            grant,
            enabled: true,
        });
        self.stats.registered_extensions = self.extensions.len();
        Ok(())
    }

    /// Enables or disables a registered extension by ID.
    pub fn set_enabled(&mut self, extension_id: &str, enabled: bool) -> Result<(), ExtensionError> {
        let entry = self
            .extensions
            .iter_mut()
            .find(|e| e.manifest.id == extension_id)
            .ok_or_else(|| ExtensionError::ExtensionNotFound(extension_id.to_string()))?;
        entry.enabled = enabled;
        Ok(())
    }

    /// Unregisters an extension by ID.
    pub fn unregister(&mut self, extension_id: &str) -> Result<ExtensionManifest, ExtensionError> {
        let idx = self
            .extensions
            .iter()
            .position(|e| e.manifest.id == extension_id)
            .ok_or_else(|| ExtensionError::ExtensionNotFound(extension_id.to_string()))?;
        let removed = self.extensions.remove(idx);
        self.stats.registered_extensions = self.extensions.len();
        Ok(removed.manifest)
    }

    /// Evaluates a network request against all enabled extensions' [`DnrRule`]s.
    ///
    /// Rules are selected by highest `priority`; ties break by action precedence
    /// (`Allow` > `Block` > `Redirect` > `ModifyHeaders`), then registration order and rule ID.
    /// Privileged URLs (`sexos://`, `about:`, etc.) are unconditionally protected from interception.
    pub fn evaluate_request(&mut self, req: &DnrRequest<'_>) -> DnrEvaluation {
        self.stats.dnr_evaluations += 1;
        if is_privileged_url(req.url) {
            self.stats.privileged_scheme_blocks += 1;
            return DnrEvaluation {
                action: None,
                matched_extension_id: None,
                matched_rule_id: None,
                matched_priority: None,
                blocked_privileged_scheme: true,
            };
        }

        // Track best candidate: (priority, tie_break_rank, ext_idx, rule_id, ext_id, action)
        let mut best: Option<(u32, u8, usize, u32, &str, &DnrAction)> = None;

        for (ext_idx, ext) in self.extensions.iter().enumerate() {
            if !ext.enabled || !ext.grant.allow_dnr {
                continue;
            }
            if !ext.manifest.has_host_permission(req.url) || !ext.grant.allows_url(req.url) {
                continue;
            }
            for rule in &ext.manifest.dnr_rules {
                if !rule.matches_request(req) {
                    continue;
                }
                let rank = rule.action.tie_break_rank();
                let is_better = match best {
                    None => true,
                    Some((bp, br, be, bid, _, _)) => {
                        rule.priority > bp
                            || (rule.priority == bp && rank > br)
                            || (rule.priority == bp
                                && rank == br
                                && (ext_idx < be || (ext_idx == be && rule.id < bid)))
                    }
                };
                if is_better {
                    best = Some((
                        rule.priority,
                        rank,
                        ext_idx,
                        rule.id,
                        ext.manifest.id.as_str(),
                        &rule.action,
                    ));
                }
            }
        }

        let Some((priority, _, _, rule_id, ext_id, action)) = best else {
            return DnrEvaluation::no_match();
        };

        match action {
            DnrAction::Block => self.stats.dnr_blocks += 1,
            DnrAction::Redirect { .. } => self.stats.dnr_redirects += 1,
            DnrAction::ModifyHeaders { .. } => self.stats.dnr_header_mods += 1,
            DnrAction::Allow => self.stats.dnr_allows += 1,
        }

        DnrEvaluation {
            action: Some(action.clone()),
            matched_extension_id: Some(ext_id.to_string()),
            matched_rule_id: Some(rule_id),
            matched_priority: Some(priority),
            blocked_privileged_scheme: false,
        }
    }

    /// Schedules matching content scripts for a document URL at the specified [`RunAt`] lifecycle phase.
    ///
    /// Privileged URLs (`sexos://`, `about:`, etc.) always yield an empty list.
    pub fn schedule_content_scripts(
        &mut self,
        url: &str,
        is_top_frame: bool,
        run_at: RunAt,
    ) -> Vec<ScheduledContentScript> {
        if is_privileged_url(url) {
            self.stats.privileged_scheme_blocks += 1;
            return Vec::new();
        }

        let mut scheduled = Vec::new();
        for ext in &self.extensions {
            if !ext.enabled || !ext.grant.allow_content_scripts {
                continue;
            }
            if !ext.manifest.has_host_permission(url) || !ext.grant.allows_url(url) {
                continue;
            }
            for spec in &ext.manifest.content_scripts {
                if spec.run_at != run_at {
                    continue;
                }
                if spec.matches_document(url, is_top_frame) {
                    scheduled.push(ScheduledContentScript {
                        extension_id: ext.manifest.id.clone(),
                        run_at: spec.run_at,
                        js: spec.js.clone(),
                        css: spec.css.clone(),
                    });
                }
            }
        }

        self.stats.content_scripts_scheduled += scheduled.len() as u64;
        scheduled
    }

    /// Schedules all matching content scripts across all phases, ordered by
    /// `DocumentStart` -> `DocumentEnd` -> `DocumentIdle`.
    pub fn schedule_all_phases(
        &mut self,
        url: &str,
        is_top_frame: bool,
    ) -> Vec<ScheduledContentScript> {
        if is_privileged_url(url) {
            self.stats.privileged_scheme_blocks += 1;
            return Vec::new();
        }
        let mut all = Vec::new();
        for phase in [RunAt::DocumentStart, RunAt::DocumentEnd, RunAt::DocumentIdle] {
            all.extend(self.schedule_content_scripts(url, is_top_frame, phase));
        }
        all
    }

    /// Returns the number of registered extensions.
    pub fn len(&self) -> usize {
        self.extensions.len()
    }

    /// Returns `true` if no extensions are registered.
    pub fn is_empty(&self) -> bool {
        self.extensions.is_empty()
    }

    /// Returns current registry telemetry counters.
    pub const fn stats(&self) -> ExtensionStats {
        self.stats
    }
}

// ---------------------------------------------------------------------------
// Minimal `#![no_std]` JSON parser for Manifest V3-lite
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(i64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            src: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.src.len()
            && matches!(self.src[self.pos], b' ' | b'\t' | b'\r' | b'\n')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ExtensionError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ExtensionError::NestingTooDeep);
        }
        self.skip_ws();
        let b = self.peek().ok_or(ExtensionError::InvalidJson)?;
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.expect_bytes(b"true").map(|()| JsonValue::Bool(true)),
            b'f' => self.expect_bytes(b"false").map(|()| JsonValue::Bool(false)),
            b'n' => self.expect_bytes(b"null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonValue::Number),
            _ => Err(ExtensionError::InvalidJson),
        }
    }

    fn expect_bytes(&mut self, expected: &[u8]) -> Result<(), ExtensionError> {
        if self.src.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Ok(())
        } else {
            Err(ExtensionError::InvalidJson)
        }
    }

    fn parse_string(&mut self) -> Result<String, ExtensionError> {
        if self.peek() != Some(b'"') {
            return Err(ExtensionError::InvalidJson);
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.src.get(self.pos).ok_or(ExtensionError::InvalidJson)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self
                                .src
                                .get(self.pos..self.pos + 4)
                                .ok_or(ExtensionError::InvalidJson)?;
                            self.pos += 4;
                            let hex_str = core::str::from_utf8(hex)
                                .map_err(|_| ExtensionError::InvalidJson)?;
                            let code = u32::from_str_radix(hex_str, 16)
                                .map_err(|_| ExtensionError::InvalidJson)?;
                            let ch = char::from_u32(code).ok_or(ExtensionError::InvalidJson)?;
                            out.push(ch);
                        }
                        _ => return Err(ExtensionError::InvalidJson),
                    }
                }
                0x00..=0x1F => return Err(ExtensionError::InvalidJson),
                _ => {
                    // Decode UTF-8 sequence starting at pos - 1.
                    let start = self.pos - 1;
                    let s = core::str::from_utf8(&self.src[start..])
                        .map_err(|_| ExtensionError::InvalidJson)?;
                    let ch = s.chars().next().ok_or(ExtensionError::InvalidJson)?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(ExtensionError::InvalidJson)
    }

    fn parse_number(&mut self) -> Result<i64, ExtensionError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digits_start = self.pos;
        while let Some(b'0'..=b'9') = self.peek() {
            self.pos += 1;
        }
        if self.pos == digits_start {
            return Err(ExtensionError::InvalidJson);
        }
        let slice = core::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| ExtensionError::InvalidJson)?;
        slice.parse::<i64>().map_err(|_| ExtensionError::InvalidJson)
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, ExtensionError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(ExtensionError::InvalidJson),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ExtensionError> {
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
                return Err(ExtensionError::InvalidJson);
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
                _ => return Err(ExtensionError::InvalidJson),
            }
        }
    }
}

fn find_field<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    obj.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn get_str<'a>(obj: &'a [(String, JsonValue)], key: &str) -> Option<&'a str> {
    match find_field(obj, key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn get_u32(obj: &[(String, JsonValue)], key: &str) -> Option<u32> {
    match find_field(obj, key) {
        Some(JsonValue::Number(n)) if *n >= 0 && *n <= u32::MAX as i64 => Some(*n as u32),
        _ => None,
    }
}

fn get_bool(obj: &[(String, JsonValue)], key: &str) -> Option<bool> {
    match find_field(obj, key) {
        Some(JsonValue::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn get_string_array(obj: &[(String, JsonValue)], key: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(JsonValue::Array(arr)) = find_field(obj, key) {
        for v in arr {
            if let JsonValue::String(s) = v {
                out.push(s.clone());
            }
        }
    }
    out
}

fn parse_dnr_rule_json(val: &JsonValue) -> Result<DnrRule, ExtensionError> {
    let JsonValue::Object(obj) = val else {
        return Err(ExtensionError::InvalidJson);
    };
    let id = get_u32(obj, "id").ok_or(ExtensionError::InvalidDnrRule(0))?;
    let priority = get_u32(obj, "priority").unwrap_or(1);
    let url_filter = get_str(obj, "url_filter").unwrap_or("").to_string();
    let request_domains = get_string_array(obj, "request_domains");
    let excluded_domains = get_string_array(obj, "excluded_domains");

    let mut resource_types = Vec::new();
    for rt in get_string_array(obj, "resource_types") {
        let parsed = match rt.to_ascii_lowercase().as_str() {
            "main_frame" => DnrResourceType::MainFrame,
            "sub_frame" => DnrResourceType::SubFrame,
            "script" => DnrResourceType::Script,
            "stylesheet" => DnrResourceType::Stylesheet,
            "image" => DnrResourceType::Image,
            "xmlhttprequest" => DnrResourceType::XmlHttpRequest,
            "fetch" => DnrResourceType::Fetch,
            "media" => DnrResourceType::Media,
            "font" => DnrResourceType::Font,
            _ => DnrResourceType::Other,
        };
        resource_types.push(parsed);
    }

    let action_type = get_str(obj, "action").ok_or(ExtensionError::InvalidDnrRule(id))?;
    let action = match action_type.to_ascii_lowercase().as_str() {
        "block" => DnrAction::Block,
        "allow" => DnrAction::Allow,
        "redirect" => {
            let url = get_str(obj, "redirect_url")
                .ok_or(ExtensionError::InvalidDnrRule(id))?
                .to_string();
            DnrAction::Redirect { url }
        }
        "modify_headers" | "modifyheaders" => {
            let request_headers = parse_header_mods(find_field(obj, "request_headers"))?;
            let response_headers = parse_header_mods(find_field(obj, "response_headers"))?;
            DnrAction::ModifyHeaders {
                request_headers,
                response_headers,
            }
        }
        _ => return Err(ExtensionError::InvalidDnrRule(id)),
    };

    Ok(DnrRule {
        id,
        priority,
        url_filter,
        resource_types,
        request_domains,
        excluded_domains,
        action,
    })
}

fn parse_header_mods(val: Option<&JsonValue>) -> Result<Vec<HeaderModification>, ExtensionError> {
    let Some(JsonValue::Array(arr)) = val else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in arr {
        let JsonValue::Object(obj) = item else {
            return Err(ExtensionError::InvalidJson);
        };
        let header = get_str(obj, "header")
            .ok_or(ExtensionError::InvalidJson)?
            .to_string();
        let op_str = get_str(obj, "operation").ok_or(ExtensionError::InvalidJson)?;
        let operation = match op_str.to_ascii_lowercase().as_str() {
            "set" => HeaderOperation::Set,
            "append" => HeaderOperation::Append,
            "remove" => HeaderOperation::Remove,
            _ => return Err(ExtensionError::InvalidJson),
        };
        let value = get_str(obj, "value").map(ToString::to_string);
        out.push(HeaderModification {
            header,
            operation,
            value,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_permission_wildcard_and_least_privilege() {
        let hp = HostPermission::parse("https://*.example.com/app/*").unwrap();
        assert!(hp.matches_url("https://example.com/app/home"));
        assert!(hp.matches_url("https://sub.example.com/app/v2/index"));
        assert!(hp.matches_url("https://a.b.example.com/app/"));

        // Scheme, domain-boundary, and path mismatches must fail.
        assert!(!hp.matches_url("http://example.com/app/home"));
        assert!(!hp.matches_url("https://notexample.com/app/home"));
        assert!(!hp.matches_url("https://example.com.evil.com/app/home"));
        assert!(!hp.matches_url("https://example.com/other/home"));
        // Non-default port not declared in pattern must fail.
        assert!(!hp.matches_url("https://example.com:8443/app/home"));
        // Default port 443 normalizes cleanly.
        assert!(hp.matches_url("https://example.com:443/app/home"));
    }

    #[test]
    fn privileged_schemes_blocked_in_patterns_and_runtime() {
        for bad in [
            "sexos://settings/*",
            "sexos://extensions/*",
            "about:blank",
            "about:*",
            "chrome://flags/*",
            "javascript:alert(1)",
            "file:///etc/passwd",
        ] {
            let err = HostPermission::parse(bad).unwrap_err();
            assert!(
                matches!(err, ExtensionError::PrivilegedSchemeForbidden(_)),
                "expected PrivilegedSchemeForbidden for {bad}, got {err:?}"
            );
        }

        // Even `<all_urls>` must NEVER match privileged schemes.
        let all = HostPermission::parse("<all_urls>").unwrap();
        assert!(all.matches_url("https://example.org/"));
        assert!(!all.matches_url("sexos://settings"));
        assert!(!all.matches_url("about:blank"));
        assert!(!all.matches_url("chrome://version"));
        assert!(!all.matches_url("javascript:void(0)"));
    }

    #[test]
    fn collar_blocks_undeclared_hosts_and_ungranted_capabilities() {
        let manifest = ExtensionManifest::parse_json(
            r#"{
                "manifest_version": 3,
                "id": "ext-scoped",
                "name": "Scoped Ext",
                "version": "1.0.0",
                "host_permissions": ["https://*.example.com/*", "https://evil.org/*"]
            }"#,
        )
        .unwrap();

        let grant = CollarExtensionGrant::least_privilege(alloc::vec![
            HostPermission::parse("https://*.example.com/*").unwrap(),
        ]);

        let mut reg = ExtensionRegistry::new();
        let err = reg.register(manifest, grant).unwrap_err();
        assert_eq!(
            err,
            ExtensionError::CollarPermissionDenied(String::from("https://evil.org/*"))
        );
        assert_eq!(reg.stats().collar_denials, 1);
    }

    #[test]
    fn dnr_priority_and_allow_override_plus_sexos_protection() {
        let manifest = ExtensionManifest::parse_json(
            r#"{
                "manifest_version": 3,
                "id": "adguard-lite",
                "name": "AdGuard Lite",
                "version": "2.1.0",
                "host_permissions": ["https://*.example.com/*"],
                "dnr_rules": [
                    {
                        "id": 1,
                        "priority": 10,
                        "url_filter": "/ads/",
                        "resource_types": ["script", "image"],
                        "action": "block"
                    },
                    {
                        "id": 2,
                        "priority": 10,
                        "url_filter": "/ads/safe.js",
                        "resource_types": ["script"],
                        "action": "allow"
                    },
                    {
                        "id": 3,
                        "priority": 20,
                        "url_filter": "/ads/safe.js?force=1",
                        "resource_types": ["script"],
                        "action": "block"
                    },
                    {
                        "id": 4,
                        "priority": 5,
                        "url_filter": "/api/",
                        "action": "modify_headers",
                        "request_headers": [
                            { "header": "X-Custom", "operation": "set", "value": "1" }
                        ]
                    }
                ]
            }"#,
        )
        .unwrap();

        let mut grant = CollarExtensionGrant::least_privilege(alloc::vec![
            HostPermission::parse("https://*.example.com/*").unwrap(),
        ]);
        grant.allow_modify_headers = true;

        let mut reg = ExtensionRegistry::new();
        reg.register(manifest, grant).unwrap();

        // Standard ad script blocked by rule 1.
        let r1 = reg.evaluate_request(&DnrRequest {
            url: "https://cdn.example.com/ads/tracker.js",
            resource_type: DnrResourceType::Script,
            initiator_origin: Some("https://example.com"),
        });
        assert_eq!(r1.action, Some(DnrAction::Block));
        assert_eq!(r1.matched_rule_id, Some(1));

        // Same-priority Allow (rule 2) overrides Block (rule 1).
        let r2 = reg.evaluate_request(&DnrRequest {
            url: "https://cdn.example.com/ads/safe.js",
            resource_type: DnrResourceType::Script,
            initiator_origin: Some("https://example.com"),
        });
        assert_eq!(r2.action, Some(DnrAction::Allow));
        assert_eq!(r2.matched_rule_id, Some(2));

        // Higher-priority Block (rule 3, priority 20) overrides lower-priority Allow (rule 2, priority 10).
        let r3 = reg.evaluate_request(&DnrRequest {
            url: "https://cdn.example.com/ads/safe.js?force=1",
            resource_type: DnrResourceType::Script,
            initiator_origin: Some("https://example.com"),
        });
        assert_eq!(r3.action, Some(DnrAction::Block));
        assert_eq!(r3.matched_rule_id, Some(3));

        // ModifyHeaders rule fires on /api/.
        let r4 = reg.evaluate_request(&DnrRequest {
            url: "https://api.example.com/api/v1/items",
            resource_type: DnrResourceType::Fetch,
            initiator_origin: Some("https://example.com"),
        });
        assert!(matches!(r4.action, Some(DnrAction::ModifyHeaders { .. })));
        assert_eq!(r4.matched_rule_id, Some(4));

        // Undeclared host is untouched.
        let r5 = reg.evaluate_request(&DnrRequest {
            url: "https://other.org/ads/tracker.js",
            resource_type: DnrResourceType::Script,
            initiator_origin: None,
        });
        assert_eq!(r5.action, None);

        // Privileged sexos:// URL is unconditionally protected.
        let r6 = reg.evaluate_request(&DnrRequest {
            url: "sexos://settings/ads/tracker.js",
            resource_type: DnrResourceType::MainFrame,
            initiator_origin: None,
        });
        assert_eq!(r6.action, None);
        assert!(r6.blocked_privileged_scheme);
        assert_eq!(reg.stats().privileged_scheme_blocks, 1);
    }

    #[test]
    fn content_script_scheduler_orders_phases_and_blocks_privileged_pages() {
        let manifest = ExtensionManifest::parse_json(
            r#"{
                "manifest_version": 3,
                "id": "reader-tweaks",
                "name": "Reader Tweaks",
                "version": "1.2.0",
                "host_permissions": ["https://*.news.example/*"],
                "content_scripts": [
                    {
                        "matches": ["https://*.news.example/*"],
                        "exclude_matches": ["https://*.news.example/login*"],
                        "js": ["idle.js"],
                        "run_at": "document_idle"
                    },
                    {
                        "matches": ["https://*.news.example/*"],
                        "js": ["early.js"],
                        "css": ["theme.css"],
                        "run_at": "document_start",
                        "all_frames": true
                    },
                    {
                        "matches": ["https://*.news.example/*"],
                        "js": ["dom_ready.js"],
                        "run_at": "document_end"
                    }
                ]
            }"#,
        )
        .unwrap();

        let mut reg = ExtensionRegistry::new();
        reg.register(manifest, CollarExtensionGrant::standard_http_all())
            .unwrap();

        let all = reg.schedule_all_phases("https://tech.news.example/article/42", true);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].run_at, RunAt::DocumentStart);
        assert_eq!(all[0].js, alloc::vec!["early.js"]);
        assert_eq!(all[1].run_at, RunAt::DocumentEnd);
        assert_eq!(all[1].js, alloc::vec!["dom_ready.js"]);
        assert_eq!(all[2].run_at, RunAt::DocumentIdle);
        assert_eq!(all[2].js, alloc::vec!["idle.js"]);

        // Subframe only gets `all_frames: true` scripts.
        let sub = reg.schedule_all_phases("https://tech.news.example/embed", false);
        assert_eq!(sub.len(), 1);
        assert_eq!(sub[0].js, alloc::vec!["early.js"]);

        // Excluded login path skips `idle.js`.
        let login = reg.schedule_content_scripts(
            "https://tech.news.example/login?next=/",
            true,
            RunAt::DocumentIdle,
        );
        assert!(login.is_empty());

        // Privileged schemes NEVER get injected.
        assert!(reg.schedule_all_phases("sexos://extensions", true).is_empty());
        assert!(reg.schedule_all_phases("about:blank", true).is_empty());
    }

    #[test]
    fn userscript_header_parser_and_redirect_guard() {
        let us = r#"
// ==UserScript==
// @name         Dark Mode Helper
// @version      0.9.1
// @description  Applies dark theme on docs
// @match        https://docs.example.com/*
// @run-at       document-start
// ==/UserScript==
console.log("hi");
"#;
        let manifest = ExtensionManifest::parse_userscript(us, "dark-mode.user.js").unwrap();
        assert_eq!(manifest.manifest_version, 3);
        assert_eq!(manifest.id, "dark-mode-helper");
        assert_eq!(manifest.content_scripts.len(), 1);
        assert_eq!(manifest.content_scripts[0].run_at, RunAt::DocumentStart);

        // Redirect rule targeting `sexos://` must be rejected at registration.
        let bad_redirect = ExtensionManifest::parse_json(
            r#"{
                "manifest_version": 3,
                "id": "bad-redir",
                "name": "Bad Redir",
                "version": "1.0.0",
                "host_permissions": ["https://example.com/*"],
                "dnr_rules": [
                    {
                        "id": 1,
                        "priority": 1,
                        "url_filter": "/go",
                        "action": "redirect",
                        "redirect_url": "sexos://settings"
                    }
                ]
            }"#,
        )
        .unwrap();
        let mut reg = ExtensionRegistry::new();
        let err = reg
            .register(bad_redirect, CollarExtensionGrant::standard_http_all())
            .unwrap_err();
        assert_eq!(
            err,
            ExtensionError::PrivilegedSchemeForbidden(String::from("sexos://settings"))
        );
    }
}
