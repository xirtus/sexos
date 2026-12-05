// SPDX-License-Identifier: GPL-3.0-only
//! W3C Session History API, WHATWG `URLSearchParams`, and Gesture-Gated W3C Async Clipboard API
//! (`#![no_std]` + `alloc`) for Kaleidoscope:
//! - [`HistoryStack`]: HTML Standard session history (`push_state`, `replace_state`, `back`,
//!   `forward`, `go`) with strict same-origin URL enforcement, relative URL resolution,
//!   configurable max entry cap, and [`PopStateEvent`] emission.
//! - [`UrlSearchParams`]: WHATWG ordered multi-map with `application/x-www-form-urlencoded`
//!   percent-encoding/decoding, `append`, `set`, `delete`, `sort`, and `to_query_string`.
//! - [`ClipboardApi`]: W3C Async Clipboard (`read_text`, `write_text`) gated by secure context,
//!   focused document, active transient user gesture, and a scoped Collar [`ClipboardLease`],
//!   preventing silent background clipboard scraping.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::pwa_manifest::is_secure_context;

/// Default maximum number of entries retained in a [`HistoryStack`].
pub const DEFAULT_MAX_HISTORY_ENTRIES: usize = 256;

/// Default maximum UTF-8 byte length accepted by [`ClipboardApi::write_text`] (1 MiB).
pub const DEFAULT_MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;

// ===========================================================================
// 1. W3C Session History API
// ===========================================================================

/// Scroll restoration preference for a [`HistoryStack`] (`history.scrollRestoration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollRestoration {
    #[default]
    Auto,
    Manual,
}

/// Errors returned by [`HistoryStack`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryError {
    /// Provided URL was empty or could not be parsed as a valid URL.
    InvalidUrl,
    /// Target URL resolved to a different origin than the active document (HTML Standard §7.4.2).
    CrossOriginUrl {
        current_origin: String,
        target_origin: String,
    },
    /// Capacity must be at least 1.
    InvalidCapacity,
}

/// A single entry stored in [`HistoryStack`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionHistoryEntry {
    pub url: String,
    pub state: String,
    pub title: String,
}

/// Event emitted whenever [`HistoryStack`] traverses via `back`, `forward`, or `go`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PopStateEvent {
    pub url: String,
    pub state: String,
    pub title: String,
    pub index: usize,
    pub previous_index: usize,
}

/// Canonical `(scheme, host, normalized_port)` tuple for strict same-origin comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CanonicalOrigin {
    scheme: String,
    host: String,
    port: Option<u16>,
}

impl CanonicalOrigin {
    fn parse(url: &str) -> Option<Self> {
        let trimmed = url.trim();
        let sep = trimmed.find("://")?;
        let scheme = trimmed[..sep].to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme.as_bytes()[0].is_ascii_alphabetic()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        {
            return None;
        }
        let rest = &trimmed[sep + 3..];
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if authority.is_empty() {
            return None;
        }
        let host_port = match authority.rsplit_once('@') {
            Some((_, hp)) => hp,
            None => authority,
        };
        if host_port.is_empty() {
            return None;
        }
        let default_port = match scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        };

        let (host, port) = if let Some(after_bracket) = host_port.strip_prefix('[') {
            let end = after_bracket.find(']')?;
            let host = alloc::format!("[{}]", after_bracket[..end].to_ascii_lowercase());
            let tail = &after_bracket[end + 1..];
            let port = if tail.is_empty() {
                None
            } else if let Some(p) = tail.strip_prefix(':') {
                let parsed = p.parse::<u16>().ok()?;
                if Some(parsed) == default_port {
                    None
                } else {
                    Some(parsed)
                }
            } else {
                return None;
            };
            (host, port)
        } else if let Some((h, p)) = host_port.rsplit_once(':') {
            if h.is_empty() || p.is_empty() {
                return None;
            }
            let parsed = p.parse::<u16>().ok()?;
            let norm = if Some(parsed) == default_port {
                None
            } else {
                Some(parsed)
            };
            (h.to_ascii_lowercase(), norm)
        } else {
            (host_port.to_ascii_lowercase(), None)
        };

        Some(Self { scheme, host, port })
    }

    fn format_origin(&self) -> String {
        match self.port {
            Some(p) => alloc::format!("{}://{}:{}", self.scheme, self.host, p),
            None => alloc::format!("{}://{}", self.scheme, self.host),
        }
    }
}

/// Resolves an optional target URL against `base_url`, enforcing strict same-origin equality.
fn resolve_same_origin_url(base_url: &str, target: Option<&str>) -> Result<String, HistoryError> {
    let base_origin = CanonicalOrigin::parse(base_url).ok_or(HistoryError::InvalidUrl)?;
    let Some(raw) = target else {
        return Ok(base_url.to_string());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(base_url.to_string());
    }

    let resolved = if trimmed.contains("://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        // Scheme-relative URL (`//host/path`)
        alloc::format!("{}:/{}", base_origin.scheme, alloc::format!("/{}", rest))
    } else if trimmed.starts_with('#') {
        let without_frag = base_url.split('#').next().unwrap_or(base_url);
        alloc::format!("{}{}", without_frag, trimmed)
    } else if trimmed.starts_with('?') {
        let without_qf = base_url
            .split('#')
            .next()
            .unwrap_or(base_url)
            .split('?')
            .next()
            .unwrap_or(base_url);
        alloc::format!("{}{}", without_qf, trimmed)
    } else if trimmed.starts_with('/') {
        let normalized = normalize_dot_segments(trimmed);
        alloc::format!("{}{}", base_origin.format_origin(), normalized)
    } else {
        // Relative path against base directory.
        let base_no_qf = base_url
            .split('#')
            .next()
            .unwrap_or(base_url)
            .split('?')
            .next()
            .unwrap_or(base_url);
        let origin_prefix = base_origin.format_origin();
        let base_path = base_no_qf
            .strip_prefix(&origin_prefix)
            .unwrap_or("/");
        let dir = match base_path.rfind('/') {
            Some(idx) => &base_path[..=idx],
            None => "/",
        };
        let joined = alloc::format!("{}{}", dir, trimmed);
        let normalized = normalize_dot_segments(&joined);
        alloc::format!("{}{}", origin_prefix, normalized)
    };

    let target_origin = CanonicalOrigin::parse(&resolved).ok_or(HistoryError::InvalidUrl)?;
    if target_origin != base_origin {
        return Err(HistoryError::CrossOriginUrl {
            current_origin: base_origin.format_origin(),
            target_origin: target_origin.format_origin(),
        });
    }
    Ok(resolved)
}

/// Normalizes `.` and `..` path segments (preserving query and fragment suffixes).
fn normalize_dot_segments(path_qf: &str) -> String {
    let (path, suffix) = match path_qf.find(['?', '#']) {
        Some(idx) => (&path_qf[..idx], &path_qf[idx..]),
        None => (path_qf, ""),
    };
    let trailing_slash = path.ends_with('/') && path.len() > 1;
    let mut stack: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    let mut out = String::from("/");
    for (i, seg) in stack.iter().enumerate() {
        if i > 0 {
            out.push('/');
        }
        out.push_str(seg);
    }
    if trailing_slash && !out.ends_with('/') {
        out.push('/');
    }
    out.push_str(suffix);
    out
}

/// W3C HTML Session History stack (`window.history`).
#[derive(Debug, Clone)]
pub struct HistoryStack {
    entries: Vec<SessionHistoryEntry>,
    current_index: usize,
    max_entries: usize,
    scroll_restoration: ScrollRestoration,
    emitted_events: Vec<PopStateEvent>,
}

impl HistoryStack {
    /// Creates a new session history stack initialized at `initial_url` with [`DEFAULT_MAX_HISTORY_ENTRIES`].
    pub fn new(initial_url: &str) -> Result<Self, HistoryError> {
        Self::with_max_entries(initial_url, DEFAULT_MAX_HISTORY_ENTRIES)
    }

    /// Creates a new session history stack with an explicit `max_entries` cap (`>= 1`).
    pub fn with_max_entries(initial_url: &str, max_entries: usize) -> Result<Self, HistoryError> {
        if max_entries == 0 {
            return Err(HistoryError::InvalidCapacity);
        }
        let _ = CanonicalOrigin::parse(initial_url).ok_or(HistoryError::InvalidUrl)?;
        let entry = SessionHistoryEntry {
            url: initial_url.trim().to_string(),
            state: String::new(),
            title: String::new(),
        };
        Ok(Self {
            entries: alloc::vec![entry],
            current_index: 0,
            max_entries,
            scroll_restoration: ScrollRestoration::Auto,
            emitted_events: Vec::new(),
        })
    }

    /// Pushes a new entry onto the session history stack (`history.pushState`).
    ///
    /// Enforces strict same-origin URL rules, truncates any forward entries past `current_index`,
    /// and evicts the oldest entry if `len() == max_entries`.
    pub fn push_state(
        &mut self,
        state: impl Into<String>,
        title: impl Into<String>,
        url: Option<&str>,
    ) -> Result<(), HistoryError> {
        let resolved = resolve_same_origin_url(&self.current().url, url)?;
        // Truncate forward history.
        self.entries.truncate(self.current_index + 1);
        // Enforce max entry cap by evicting oldest entry from the front.
        if self.entries.len() >= self.max_entries {
            self.entries.remove(0);
            self.current_index = self.entries.len().saturating_sub(1);
        }
        self.entries.push(SessionHistoryEntry {
            url: resolved,
            state: state.into(),
            title: title.into(),
        });
        self.current_index = self.entries.len() - 1;
        Ok(())
    }

    /// Replaces the current entry in-place (`history.replaceState`) without altering forward history.
    pub fn replace_state(
        &mut self,
        state: impl Into<String>,
        title: impl Into<String>,
        url: Option<&str>,
    ) -> Result<(), HistoryError> {
        let resolved = resolve_same_origin_url(&self.current().url, url)?;
        let slot = &mut self.entries[self.current_index];
        slot.url = resolved;
        slot.state = state.into();
        slot.title = title.into();
        Ok(())
    }

    /// Traverses backward by 1 entry (`history.back()`), emitting a [`PopStateEvent`] if possible.
    pub fn back(&mut self) -> Option<PopStateEvent> {
        self.go(-1)
    }

    /// Traverses forward by 1 entry (`history.forward()`), emitting a [`PopStateEvent`] if possible.
    pub fn forward(&mut self) -> Option<PopStateEvent> {
        self.go(1)
    }

    /// Traverses by `delta` entries (`history.go(delta)`).
    ///
    /// Out-of-bounds `delta` or `delta == 0` performs no navigation and returns `None`.
    pub fn go(&mut self, delta: isize) -> Option<PopStateEvent> {
        if delta == 0 {
            return None;
        }
        let target_isize = (self.current_index as isize).checked_add(delta)?;
        if target_isize < 0 || (target_isize as usize) >= self.entries.len() {
            return None;
        }
        let previous_index = self.current_index;
        let next_index = target_isize as usize;
        self.current_index = next_index;
        let entry = &self.entries[next_index];
        let ev = PopStateEvent {
            url: entry.url.clone(),
            state: entry.state.clone(),
            title: entry.title.clone(),
            index: next_index,
            previous_index,
        };
        self.emitted_events.push(ev.clone());
        Some(ev)
    }

    /// Returns the currently active [`SessionHistoryEntry`].
    pub fn current(&self) -> &SessionHistoryEntry {
        &self.entries[self.current_index]
    }

    /// Returns the current 0-based index in the history stack.
    pub const fn current_index(&self) -> usize {
        self.current_index
    }

    /// Returns the total number of entries (`history.length`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the stack has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` if `back()` will succeed.
    pub const fn can_go_back(&self) -> bool {
        self.current_index > 0
    }

    /// Returns `true` if `forward()` will succeed.
    pub fn can_go_forward(&self) -> bool {
        self.current_index + 1 < self.entries.len()
    }

    /// Drains and returns all [`PopStateEvent`]s emitted since the last call.
    pub fn take_popstate_events(&mut self) -> Vec<PopStateEvent> {
        core::mem::take(&mut self.emitted_events)
    }

    /// Returns the configured [`ScrollRestoration`] mode.
    pub const fn scroll_restoration(&self) -> ScrollRestoration {
        self.scroll_restoration
    }

    /// Sets the [`ScrollRestoration`] mode.
    pub fn set_scroll_restoration(&mut self, mode: ScrollRestoration) {
        self.scroll_restoration = mode;
    }
}

// ===========================================================================
// 2. WHATWG URLSearchParams (`application/x-www-form-urlencoded`)
// ===========================================================================

/// Encodes `input` using WHATWG `application/x-www-form-urlencoded` percent-encoding.
///
/// Space (`0x20`) encodes as `+`; unreserved bytes (`A-Z`, `a-z`, `0-9`, `*`, `-`, `.`, `_`)
/// stay literal; all other bytes encode as uppercase `%XX`.
pub fn percent_encode_form(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        match b {
            b' ' => out.push('+'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => {
                out.push(b as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Decodes `input` using WHATWG `application/x-www-form-urlencoded` percent-decoding.
///
/// `+` decodes as space (`0x20`); valid `%XX` sequences decode to their raw byte; invalid `%`
/// sequences are preserved literally; invalid UTF-8 sequences are replaced lossily (`U+FFFD`).
pub fn percent_decode_form(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut raw = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                raw.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    raw.push((hi << 4) | lo);
                    i += 3;
                } else {
                    raw.push(b'%');
                    i += 1;
                }
            }
            b => {
                raw.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// WHATWG `URLSearchParams`: ordered multi-map preserving duplicate keys and insertion order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UrlSearchParams {
    entries: Vec<(String, String)>,
}

impl UrlSearchParams {
    /// Creates an empty `UrlSearchParams`.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Parses a query string (with or without a leading `?`) into an ordered multi-map.
    pub fn parse(input: &str) -> Self {
        let stripped = input.strip_prefix('?').unwrap_or(input);
        let mut entries = Vec::new();
        if stripped.is_empty() {
            return Self { entries };
        }
        for pair in stripped.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_k, raw_v) = match pair.split_once('=') {
                Some((k, v)) => (k, v),
                None => (pair, ""),
            };
            entries.push((percent_decode_form(raw_k), percent_decode_form(raw_v)));
        }
        Self { entries }
    }

    /// Appends a `(name, value)` pair to the end of the list.
    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.entries.push((name.into(), value.into()));
    }

    /// Sets the first matching `name` to `value` and removes all subsequent duplicates;
    /// if `name` is absent, appends `(name, value)`.
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        let mut found = false;
        let mut i = 0;
        while i < self.entries.len() {
            if self.entries[i].0 == name {
                if !found {
                    self.entries[i].1 = value.clone();
                    found = true;
                    i += 1;
                } else {
                    self.entries.remove(i);
                }
            } else {
                i += 1;
            }
        }
        if !found {
            self.entries.push((name, value));
        }
    }

    /// Removes all pairs matching `name`.
    pub fn delete(&mut self, name: &str) {
        self.entries.retain(|(k, _)| k != name);
    }

    /// Removes all pairs matching both `name` and `value` (WHATWG 2-arg `delete`).
    pub fn delete_value(&mut self, name: &str, value: &str) {
        self.entries.retain(|(k, v)| !(k == name && v == value));
    }

    /// Returns the first value associated with `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// Returns all values associated with `name`, in insertion order.
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// Returns `true` if any pair has key `name`.
    pub fn has(&self, name: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == name)
    }

    /// Returns `true` if any pair matches `(name, value)`.
    pub fn has_value(&self, name: &str, value: &str) -> bool {
        self.entries.iter().any(|(k, v)| k == name && v == value)
    }

    /// Stably sorts all pairs by key name, preserving relative order of duplicate keys.
    pub fn sort(&mut self) {
        self.entries.sort_by(|a, b| a.0.cmp(&b.0));
    }

    /// Serializes all pairs into an `application/x-www-form-urlencoded` query string (without leading `?`).
    pub fn to_query_string(&self) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            out.push_str(&percent_encode_form(k));
            out.push('=');
            out.push_str(&percent_encode_form(v));
        }
        out
    }

    /// Returns all `(name, value)` pairs as a slice.
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// Returns the total number of `(name, value)` pairs.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if there are no pairs.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all pairs.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ===========================================================================
// 3. Gesture-Gated W3C Async Clipboard API (`navigator.clipboard`)
// ===========================================================================

/// Type of clipboard operation requested by web content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardAccessKind {
    Read,
    Write,
}

/// Errors returned when a clipboard read or write is rejected by security gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardError {
    /// Caller origin is malformed or empty.
    InvalidOrigin,
    /// Clipboard API requires a W3C Secure Context (`https://` or `http://localhost`).
    InsecureContext,
    /// Document is not currently focused (blocks silent background tab scraping).
    DocumentNotFocused,
    /// Active transient user gesture is required (blocks silent script clipboard access).
    UserGestureRequired,
    /// No active Collar clipboard lease was granted for this origin.
    CollarLeaseRequired,
    /// Collar clipboard lease exists for this origin but does not permit the requested direction.
    CollarPermissionDenied(ClipboardAccessKind),
    /// Collar clipboard lease has expired or been revoked.
    CollarLeaseExpired,
    /// Payload exceeds the configured clipboard byte cap.
    PayloadTooLarge { size: usize, max: usize },
}

/// Collar-issued capability lease granting scoped clipboard access to a single canonical origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardLease {
    pub origin: String,
    pub allow_read: bool,
    pub allow_write: bool,
    pub expires_at_ms: u64,
    pub revoked: bool,
}

impl ClipboardLease {
    /// Creates an active Collar lease for `origin` valid until `expires_at_ms`.
    pub fn new(
        origin: impl Into<String>,
        allow_read: bool,
        allow_write: bool,
        expires_at_ms: u64,
    ) -> Result<Self, ClipboardError> {
        let raw = origin.into();
        let canonical = CanonicalOrigin::parse(&raw)
            .ok_or(ClipboardError::InvalidOrigin)?
            .format_origin();
        Ok(Self {
            origin: canonical,
            allow_read,
            allow_write,
            expires_at_ms,
            revoked: false,
        })
    }
}

/// Execution context for a [`ClipboardApi`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardContext {
    pub origin: String,
    pub document_focused: bool,
    pub user_gesture: bool,
    pub now_ms: u64,
}

/// Telemetry counters for [`ClipboardApi`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipboardStats {
    pub reads_allowed: u64,
    pub writes_allowed: u64,
    pub blocked_insecure: u64,
    pub blocked_unfocused: u64,
    pub blocked_no_gesture: u64,
    pub blocked_no_lease: u64,
    pub blocked_expired_lease: u64,
    pub blocked_permission_denied: u64,
    pub blocked_payload_too_large: u64,
}

/// Gesture-gated, Collar-leased W3C Async Clipboard API (`read_text` / `write_text`).
#[derive(Debug, Clone)]
pub struct ClipboardApi {
    buffer: String,
    leases: Vec<ClipboardLease>,
    max_bytes: usize,
    stats: ClipboardStats,
}

impl Default for ClipboardApi {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardApi {
    /// Creates a new [`ClipboardApi`] with [`DEFAULT_MAX_CLIPBOARD_BYTES`].
    pub const fn new() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_CLIPBOARD_BYTES)
    }

    /// Creates a new [`ClipboardApi`] with a custom payload byte limit.
    pub const fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            buffer: String::new(),
            leases: Vec::new(),
            max_bytes,
            stats: ClipboardStats {
                reads_allowed: 0,
                writes_allowed: 0,
                blocked_insecure: 0,
                blocked_unfocused: 0,
                blocked_no_gesture: 0,
                blocked_no_lease: 0,
                blocked_expired_lease: 0,
                blocked_permission_denied: 0,
                blocked_payload_too_large: 0,
            },
        }
    }

    /// Grants or replaces a Collar [`ClipboardLease`] for its canonical origin.
    pub fn grant_lease(&mut self, lease: ClipboardLease) {
        if let Some(existing) = self.leases.iter_mut().find(|l| l.origin == lease.origin) {
            *existing = lease;
        } else {
            self.leases.push(lease);
        }
    }

    /// Revokes any Collar [`ClipboardLease`] matching `origin`.
    pub fn revoke_lease(&mut self, origin: &str) {
        if let Some(canonical) = CanonicalOrigin::parse(origin).map(|o| o.format_origin()) {
            for lease in &mut self.leases {
                if lease.origin == canonical {
                    lease.revoked = true;
                }
            }
        }
    }

    /// Privileged host/OS setter used to mirror the system clipboard into the browser.
    pub fn set_system_text_privileged(&mut self, text: impl Into<String>) {
        self.buffer = text.into();
    }

    /// Privileged host/OS reader.
    pub fn system_text_privileged(&self) -> &str {
        &self.buffer
    }

    /// Validates all W3C + Collar security gates before permitting clipboard access.
    fn authorize(
        &mut self,
        ctx: &ClipboardContext,
        kind: ClipboardAccessKind,
    ) -> Result<(), ClipboardError> {
        let canonical = CanonicalOrigin::parse(&ctx.origin)
            .ok_or(ClipboardError::InvalidOrigin)?
            .format_origin();

        if !is_secure_context(&ctx.origin) {
            self.stats.blocked_insecure += 1;
            return Err(ClipboardError::InsecureContext);
        }
        if !ctx.document_focused {
            self.stats.blocked_unfocused += 1;
            return Err(ClipboardError::DocumentNotFocused);
        }
        if !ctx.user_gesture {
            self.stats.blocked_no_gesture += 1;
            return Err(ClipboardError::UserGestureRequired);
        }

        let Some(lease) = self.leases.iter().find(|l| l.origin == canonical) else {
            self.stats.blocked_no_lease += 1;
            return Err(ClipboardError::CollarLeaseRequired);
        };
        if lease.revoked || ctx.now_ms > lease.expires_at_ms {
            self.stats.blocked_expired_lease += 1;
            return Err(ClipboardError::CollarLeaseExpired);
        }
        let permitted = match kind {
            ClipboardAccessKind::Read => lease.allow_read,
            ClipboardAccessKind::Write => lease.allow_write,
        };
        if !permitted {
            self.stats.blocked_permission_denied += 1;
            return Err(ClipboardError::CollarPermissionDenied(kind));
        }
        Ok(())
    }

    /// Reads plain text from the clipboard (`navigator.clipboard.readText()`).
    ///
    /// Requires secure context + focused document + active user gesture + active Collar read lease.
    pub fn read_text(&mut self, ctx: &ClipboardContext) -> Result<String, ClipboardError> {
        self.authorize(ctx, ClipboardAccessKind::Read)?;
        self.stats.reads_allowed += 1;
        Ok(self.buffer.clone())
    }

    /// Writes plain text to the clipboard (`navigator.clipboard.writeText()`).
    ///
    /// Requires secure context + focused document + active user gesture + active Collar write lease.
    pub fn write_text(&mut self, ctx: &ClipboardContext, text: &str) -> Result<(), ClipboardError> {
        self.authorize(ctx, ClipboardAccessKind::Write)?;
        if text.len() > self.max_bytes {
            self.stats.blocked_payload_too_large += 1;
            return Err(ClipboardError::PayloadTooLarge {
                size: text.len(),
                max: self.max_bytes,
            });
        }
        self.buffer.clear();
        self.buffer.push_str(text);
        self.stats.writes_allowed += 1;
        Ok(())
    }

    /// Returns telemetry counters for clipboard accesses and rejections.
    pub const fn stats(&self) -> ClipboardStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_stack_same_origin_enforcement_and_back_forward() {
        let mut hist = HistoryStack::new("https://app.example.com/home").unwrap();
        assert_eq!(hist.len(), 1);
        assert!(!hist.can_go_back());
        assert!(!hist.can_go_forward());

        // Relative same-origin push_state succeeds.
        hist.push_state(r#"{"page":2}"#, "Page 2", Some("/docs/intro?lang=en"))
            .unwrap();
        assert_eq!(hist.current().url, "https://app.example.com/docs/intro?lang=en");
        assert_eq!(hist.len(), 2);

        // Relative sibling resolution (`../settings`).
        hist.push_state(r#"{"page":3}"#, "Settings", Some("../settings#profile"))
            .unwrap();
        assert_eq!(hist.current().url, "https://app.example.com/settings#profile");
        assert_eq!(hist.len(), 3);

        // Cross-origin push_state and replace_state are strictly rejected.
        let err = hist
            .push_state("{}", "Evil", Some("https://evil.example.com/settings"))
            .unwrap_err();
        assert!(matches!(err, HistoryError::CrossOriginUrl { .. }));

        let err2 = hist
            .replace_state("{}", "HttpDowngrade", Some("http://app.example.com/settings"))
            .unwrap_err();
        assert!(matches!(err2, HistoryError::CrossOriginUrl { .. }));

        // Back / forward / go(delta) emit PopStateEvents.
        let ev1 = hist.back().unwrap();
        assert_eq!(ev1.index, 1);
        assert_eq!(ev1.previous_index, 2);
        assert_eq!(ev1.state, r#"{"page":2}"#);
        assert!(hist.can_go_back());
        assert!(hist.can_go_forward());

        let ev2 = hist.forward().unwrap();
        assert_eq!(ev2.index, 2);
        assert_eq!(ev2.url, "https://app.example.com/settings#profile");

        // Out-of-bounds go() is a no-op returning None.
        assert!(hist.go(5).is_none());
        assert!(hist.go(-10).is_none());
        assert!(hist.go(0).is_none());

        // go(-2) jumps directly to initial entry.
        let ev3 = hist.go(-2).unwrap();
        assert_eq!(ev3.index, 0);
        assert_eq!(ev3.url, "https://app.example.com/home");
        assert_eq!(hist.take_popstate_events().len(), 3);

        // Pushing after going back truncates forward entries.
        hist.push_state("fresh", "Fresh", Some("/fresh")).unwrap();
        assert_eq!(hist.len(), 2);
        assert!(!hist.can_go_forward());
    }

    #[test]
    fn history_stack_enforces_max_entry_cap_and_replace_state() {
        let mut hist = HistoryStack::with_max_entries("https://example.com/0", 3).unwrap();
        hist.push_state("1", "1", Some("/1")).unwrap();
        hist.push_state("2", "2", Some("/2")).unwrap();
        hist.push_state("3", "3", Some("/3")).unwrap();
        assert_eq!(hist.len(), 3);
        assert_eq!(hist.current().url, "https://example.com/3");

        // Oldest entry (`/0`) was evicted; going back twice reaches `/1`.
        let ev = hist.go(-2).unwrap();
        assert_eq!(ev.url, "https://example.com/1");

        // replace_state updates current entry without dropping forward entries.
        hist.replace_state("1-edited", "1e", Some("/1?rev=2")).unwrap();
        assert_eq!(hist.len(), 3);
        assert!(hist.can_go_forward());
        assert_eq!(hist.current().url, "https://example.com/1?rev=2");
    }

    #[test]
    fn url_search_params_round_trip_and_whatwg_mutations() {
        let mut p = UrlSearchParams::parse("?b=hello+world&a=1&b=2%2F3&empty");
        assert_eq!(p.len(), 4);
        assert_eq!(p.get("b"), Some("hello world"));
        assert_eq!(p.get_all("b"), alloc::vec!["hello world", "2/3"]);
        assert_eq!(p.get("empty"), Some(""));

        p.append("c", "a&b=c");
        assert!(p.has_value("c", "a&b=c"));

        // `set` replaces first occurrence in place and removes subsequent duplicates.
        p.set("b", "only one");
        assert_eq!(p.get_all("b"), alloc::vec!["only one"]);

        p.delete("empty");
        assert!(!p.has("empty"));

        // Stable sort by key name.
        p.append("a", "0");
        p.sort();
        assert_eq!(p.get_all("a"), alloc::vec!["1", "0"]);

        let encoded = p.to_query_string();
        assert_eq!(encoded, "a=1&a=0&b=only+one&c=a%26b%3Dc");

        // Round-trip parse matches exact entries.
        let reparsed = UrlSearchParams::parse(&encoded);
        assert_eq!(reparsed, p);
    }

    #[test]
    fn clipboard_rejects_silent_scraping_and_requires_secure_gesture_and_lease() {
        let mut clip = ClipboardApi::with_max_bytes(64);
        clip.set_system_text_privileged("top-secret-token");

        let origin = "https://editor.example.com";
        let lease = ClipboardLease::new(origin, true, true, 10_000).unwrap();
        clip.grant_lease(lease);

        // 1. Silent background scraping (no user gesture) -> REJECTED.
        let silent_ctx = ClipboardContext {
            origin: origin.to_string(),
            document_focused: true,
            user_gesture: false,
            now_ms: 1_000,
        };
        assert_eq!(
            clip.read_text(&silent_ctx),
            Err(ClipboardError::UserGestureRequired)
        );

        // 2. Unfocused background tab (even with gesture flag) -> REJECTED.
        let unfocused_ctx = ClipboardContext {
            origin: origin.to_string(),
            document_focused: false,
            user_gesture: true,
            now_ms: 1_000,
        };
        assert_eq!(
            clip.read_text(&unfocused_ctx),
            Err(ClipboardError::DocumentNotFocused)
        );

        // 3. Insecure http:// origin -> REJECTED.
        let insecure_ctx = ClipboardContext {
            origin: "http://editor.example.com".to_string(),
            document_focused: true,
            user_gesture: true,
            now_ms: 1_000,
        };
        assert_eq!(
            clip.read_text(&insecure_ctx),
            Err(ClipboardError::InsecureContext)
        );

        // 4. Different origin without Collar lease -> REJECTED.
        let other_ctx = ClipboardContext {
            origin: "https://other.example.com".to_string(),
            document_focused: true,
            user_gesture: true,
            now_ms: 1_000,
        };
        assert_eq!(
            clip.read_text(&other_ctx),
            Err(ClipboardError::CollarLeaseRequired)
        );

        // 5. Valid secure + focused + user gesture + active Collar lease -> ALLOWED.
        let valid_ctx = ClipboardContext {
            origin: origin.to_string(),
            document_focused: true,
            user_gesture: true,
            now_ms: 5_000,
        };
        assert_eq!(clip.read_text(&valid_ctx).unwrap(), "top-secret-token");
        clip.write_text(&valid_ctx, "copied-snippet").unwrap();
        assert_eq!(clip.read_text(&valid_ctx).unwrap(), "copied-snippet");

        // 6. Payload exceeding byte cap -> REJECTED.
        let huge = "x".repeat(128);
        assert_eq!(
            clip.write_text(&valid_ctx, &huge),
            Err(ClipboardError::PayloadTooLarge { size: 128, max: 64 })
        );

        // 7. Expired lease -> REJECTED.
        let expired_ctx = ClipboardContext {
            origin: origin.to_string(),
            document_focused: true,
            user_gesture: true,
            now_ms: 10_001,
        };
        assert_eq!(
            clip.read_text(&expired_ctx),
            Err(ClipboardError::CollarLeaseExpired)
        );

        // 8. Revoked lease -> REJECTED even before expiry.
        clip.revoke_lease(origin);
        assert_eq!(
            clip.read_text(&valid_ctx),
            Err(ClipboardError::CollarLeaseExpired)
        );

        let stats = clip.stats();
        assert_eq!(stats.reads_allowed, 2);
        assert_eq!(stats.writes_allowed, 1);
        assert_eq!(stats.blocked_no_gesture, 1);
        assert_eq!(stats.blocked_unfocused, 1);
        assert_eq!(stats.blocked_insecure, 1);
        assert_eq!(stats.blocked_no_lease, 1);
        assert_eq!(stats.blocked_expired_lease, 2);
        assert_eq!(stats.blocked_payload_too_large, 1);
    }
}
