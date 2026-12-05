// SPDX-License-Identifier: GPL-3.0-only
//! HTML Session History, SPA Router, W3C Navigation API & Back-Forward Cache (BFCache)
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) for Kaleidoscope.
//!
//! Provides:
//! - **URL & Origin Parser** ([`ParsedUrl`], [`Origin`]): strict same-origin enforcement
//!   (`scheme`, ASCII-lowercased `host`, normalized default `port`), relative URL resolution
//!   with RFC 3986 dot-segment normalization, and same-document fragment-change detection.
//! - **HTML Session History Stack** ([`SessionHistory`], [`HistoryEntry`],
//!   [`ScrollRestoration`], [`PopStateEvent`], [`HashChangeEvent`]): `push_state`/`replace_state`
//!   with strict same-origin checks (`NavError::SecurityError` on cross-origin), forward-stack
//!   truncation, `back()`/`forward()`/`go(delta)`, `can_go_back()`/`can_go_forward()`, per-entry
//!   scroll coordinates, and `popstate`/`hashchange` events.
//! - **W3C Navigation API** ([`NavigationController`], [`NavigateEvent`], [`NavigationType`]):
//!   cancelable `NavigateEvent` with `intercept()` (same-origin SPA soft navigation without full
//!   document reload) and `prevent_default()`, tracking `current_entry` key/id/index and scroll.
//! - **Back-Forward Cache** ([`BfCache`], [`BfCacheEligibility`], [`BfCacheSignals`]):
//!   eligibility evaluation (blocks `Cache-Control: no-store`, active `WebSocket`/`WebRTC`, or
//!   `unload` listeners), bounded snapshots (`MAX_BFCACHE_ENTRIES`), restore without reloading, and
//!   LRU eviction on capacity or memory pressure.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Default maximum number of page snapshots retained in the Back-Forward Cache.
pub const MAX_BFCACHE_ENTRIES: usize = 6;

/// Default maximum memory budget (in bytes) for BFCache snapshots (64 MiB).
pub const DEFAULT_BFCACHE_MAX_BYTES: usize = 64 * 1024 * 1024;

// ===========================================================================
// Errors
// ===========================================================================

/// Errors returned by Session History, W3C Navigation API, and URL operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavError {
    /// Cross-origin `pushState`, `replaceState`, or `NavigateEvent::intercept()`.
    SecurityError {
        current_origin: String,
        target_origin: String,
    },
    /// Malformed or unparseable URL input.
    SyntaxError(String),
    /// Operation is invalid in the current navigation or event state.
    InvalidStateError(String),
    /// Navigation was aborted before committing.
    Aborted,
    /// Target history entry key was not found in the session history stack.
    EntryNotFound(u64),
}

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NavError::SecurityError { current_origin, target_origin } => write!(
                f,
                "SecurityError: cross-origin navigation/pushState from '{}' to '{}'",
                current_origin, target_origin
            ),
            NavError::SyntaxError(msg) => write!(f, "SyntaxError: {}", msg),
            NavError::InvalidStateError(msg) => write!(f, "InvalidStateError: {}", msg),
            NavError::Aborted => write!(f, "AbortError: navigation aborted"),
            NavError::EntryNotFound(key) => write!(f, "InvalidStateError: entry key {} not found", key),
        }
    }
}

// ===========================================================================
// URL & Origin Parsing (no_std, zero external deps)
// ===========================================================================

/// WHATWG HTML Origin representation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Standard tuple origin `(scheme, lowercase_host, effective_port)`.
    Tuple {
        scheme: String,
        host: String,
        port: Option<u16>,
    },
    /// Opaque origin (e.g. `about:blank`, `data:`, `file:`).
    Opaque,
}

impl Origin {
    /// Returns `true` iff both origins are identical tuple origins.
    pub fn is_same_origin(&self, other: &Origin) -> bool {
        match (self, other) {
            (
                Origin::Tuple { scheme: s1, host: h1, port: p1 },
                Origin::Tuple { scheme: s2, host: h2, port: p2 },
            ) => s1 == s2 && h1 == h2 && p1 == p2,
            _ => false,
        }
    }

    /// Returns `true` if this origin uses `http` or `https`.
    pub fn is_http_or_https(&self) -> bool {
        matches!(self, Origin::Tuple { scheme, .. } if scheme == "http" || scheme == "https")
    }

    /// Serializes the origin per WHATWG HTML (`"null"` for opaque origins).
    pub fn serialize(&self) -> String {
        match self {
            Origin::Opaque => String::from("null"),
            Origin::Tuple { scheme, host, port } => match (*port, default_port_for_scheme(scheme)) {
                (Some(p), Some(dp)) if p == dp => format!("{}://{}", scheme, host),
                (Some(p), _) => format!("{}://{}:{}", scheme, host, p),
                (None, _) => format!("{}://{}", scheme, host),
            },
        }
    }
}

/// Returns the default port for well-known web schemes.
pub fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Parsed URL with normalized origin and path/query/fragment components.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    pub scheme: String,
    pub host: String,
    pub explicit_port: Option<u16>,
    pub origin: Origin,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl ParsedUrl {
    /// Parses an absolute URL (must include a scheme such as `https://...` or `about:blank`).
    pub fn parse_absolute(input: &str) -> Result<Self, NavError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(NavError::SyntaxError(String::from("empty URL")));
        }
        let colon_pos = trimmed
            .find(':')
            .ok_or_else(|| NavError::SyntaxError(format!("missing scheme in URL '{}'", trimmed)))?;
        let raw_scheme = &trimmed[..colon_pos];
        if !is_valid_scheme(raw_scheme) {
            return Err(NavError::SyntaxError(format!("invalid scheme '{}'", raw_scheme)));
        }
        let scheme = raw_scheme.to_ascii_lowercase();
        let after_colon = &trimmed[colon_pos + 1..];

        let (before_frag, fragment) = match after_colon.find('#') {
            Some(i) => (&after_colon[..i], Some(String::from(&after_colon[i + 1..]))),
            None => (after_colon, None),
        };
        let (before_query, query) = match before_frag.find('?') {
            Some(i) => (&before_frag[..i], Some(String::from(&before_frag[i + 1..]))),
            None => (before_frag, None),
        };

        if let Some(rest) = before_query.strip_prefix("//") {
            let (authority, raw_path) = match rest.find('/') {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, "/"),
            };
            if authority.is_empty() && scheme != "file" {
                return Err(NavError::SyntaxError(format!("missing host in URL '{}'", trimmed)));
            }
            let (host, explicit_port) = parse_authority(authority)?;
            let effective_port = explicit_port.or_else(|| default_port_for_scheme(&scheme));
            let origin = if scheme == "file" {
                Origin::Opaque
            } else {
                Origin::Tuple { scheme: scheme.clone(), host: host.clone(), port: effective_port }
            };
            Ok(ParsedUrl {
                scheme,
                host,
                explicit_port,
                origin,
                path: normalize_path(raw_path),
                query,
                fragment,
            })
        } else {
            Ok(ParsedUrl {
                scheme,
                host: String::new(),
                explicit_port: None,
                origin: Origin::Opaque,
                path: String::from(before_query),
                query,
                fragment,
            })
        }
    }

    /// Resolves a relative or absolute URL reference against `self` as the base URL.
    pub fn resolve(&self, reference: &str) -> Result<Self, NavError> {
        let trimmed = reference.trim();
        if trimmed.is_empty() {
            return Ok(self.clone());
        }
        if has_scheme_prefix(trimmed) {
            return Self::parse_absolute(trimmed);
        }
        if trimmed.starts_with("//") {
            return Self::parse_absolute(&format!("{}:{}", self.scheme, trimmed));
        }
        if let Some(frag) = trimmed.strip_prefix('#') {
            let mut out = self.clone();
            out.fragment = Some(String::from(frag));
            return Ok(out);
        }

        let (before_frag, fragment) = match trimmed.find('#') {
            Some(i) => (&trimmed[..i], Some(String::from(&trimmed[i + 1..]))),
            None => (trimmed, None),
        };
        let (rel_path, query) = match before_frag.find('?') {
            Some(i) => (&before_frag[..i], Some(String::from(&before_frag[i + 1..]))),
            None => (before_frag, None),
        };

        let mut out = self.clone();
        out.fragment = fragment;
        out.query = query;
        if rel_path.is_empty() {
            return Ok(out);
        }
        if rel_path.starts_with('/') {
            out.path = normalize_path(rel_path);
        } else {
            let base_dir = match self.path.rfind('/') {
                Some(i) => &self.path[..=i],
                None => "/",
            };
            out.path = normalize_path(&format!("{}{}", base_dir, rel_path));
        }
        Ok(out)
    }

    /// Returns the canonical serialized URL string.
    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.scheme);
        if matches!(self.origin, Origin::Tuple { .. }) || self.scheme == "file" {
            out.push_str("://");
            out.push_str(&self.host);
            if let Some(p) = self.explicit_port {
                if default_port_for_scheme(&self.scheme) != Some(p) {
                    out.push(':');
                    out.push_str(&p.to_string());
                }
            }
        } else {
            out.push(':');
        }
        out.push_str(&self.path);
        if let Some(ref q) = self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(ref f) = self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }

    /// Returns the hash string formatted like `location.hash` (`"#foo"` or `""`).
    pub fn hash_string(&self) -> String {
        match &self.fragment {
            Some(f) if !f.is_empty() => format!("#{}", f),
            _ => String::new(),
        }
    }

    /// Returns `true` if `self` and `other` differ only in their fragment (`#...`).
    pub fn is_hash_only_change(&self, other: &ParsedUrl) -> bool {
        self.origin.is_same_origin(&other.origin)
            && self.path == other.path
            && self.query == other.query
            && self.fragment != other.fragment
    }
}

fn is_valid_scheme(s: &str) -> bool {
    let mut bytes = s.bytes();
    let Some(first) = bytes.next() else { return false };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
}

fn has_scheme_prefix(s: &str) -> bool {
    for (i, b) in s.bytes().enumerate() {
        if b == b':' {
            return i > 0 && is_valid_scheme(&s[..i]);
        }
        if b == b'/' || b == b'?' || b == b'#' {
            return false;
        }
    }
    false
}

fn parse_authority(authority: &str) -> Result<(String, Option<u16>), NavError> {
    let hostport = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    if hostport.is_empty() {
        return Ok((String::new(), None));
    }
    if hostport.starts_with('[') {
        let close = hostport
            .find(']')
            .ok_or_else(|| NavError::SyntaxError(format!("unclosed IPv6 host '{}'", hostport)))?;
        let host = hostport[..=close].to_ascii_lowercase();
        let rest = &hostport[close + 1..];
        if rest.is_empty() {
            return Ok((host, None));
        }
        let port_str = rest
            .strip_prefix(':')
            .ok_or_else(|| NavError::SyntaxError(format!("invalid authority '{}'", hostport)))?;
        return Ok((host, Some(parse_port(port_str)?)));
    }
    match hostport.rfind(':') {
        Some(i) => {
            let host = hostport[..i].to_ascii_lowercase();
            let port_str = &hostport[i + 1..];
            if host.is_empty() {
                return Err(NavError::SyntaxError(format!("empty host in '{}'", hostport)));
            }
            if port_str.is_empty() {
                return Ok((host, None));
            }
            Ok((host, Some(parse_port(port_str)?)))
        }
        None => Ok((hostport.to_ascii_lowercase(), None)),
    }
}

fn parse_port(port_str: &str) -> Result<u16, NavError> {
    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NavError::SyntaxError(format!("invalid port '{}'", port_str)));
    }
    port_str
        .parse::<u16>()
        .map_err(|_| NavError::SyntaxError(format!("port out of range '{}'", port_str)))
}

fn normalize_path(raw: &str) -> String {
    if raw.is_empty() {
        return String::from("/");
    }
    let trailing_slash = raw.ends_with('/') || raw.ends_with("/.") || raw.ends_with("/..");
    let mut stack: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        return String::from("/");
    }
    let mut out = String::new();
    for seg in &stack {
        out.push('/');
        out.push_str(seg);
    }
    if trailing_slash {
        out.push('/');
    }
    out
}

// ===========================================================================
// Session History Stack, Scroll Restoration & Events
// ===========================================================================

/// Structured-cloneable state payload stored on a [`HistoryEntry`].
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HistoryState {
    #[default]
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Json(String),
    Bytes(Vec<u8>),
}

/// Viewport scroll coordinates `(scroll_x, scroll_y)` saved per history entry.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollPosition {
    pub x: f64,
    pub y: f64,
}

impl ScrollPosition {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// HTML `history.scrollRestoration` mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollRestoration {
    /// Browser automatically restores the entry's saved `(scroll_x, scroll_y)` on traversal.
    #[default]
    Auto,
    /// Page / SPA router is responsible for restoring scroll position manually.
    Manual,
}

/// A single entry in the session history stack.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    /// Slot key (persists across `replaceState` / `replace`, changes on `push`).
    pub key: u64,
    /// Unique entry identifier (changes on both `push` and `replace`).
    pub id: u64,
    /// Zero-based index in the session history stack.
    pub index: usize,
    /// Canonical serialized URL.
    pub url: String,
    /// Parsed URL for origin and fragment checks.
    pub parsed_url: ParsedUrl,
    /// Associated history state object.
    pub state: HistoryState,
    /// Saved viewport scroll offset `(scroll_x, scroll_y)`.
    pub scroll_position: ScrollPosition,
    /// Document instance identifier (preserved across same-document navigations).
    pub document_id: u64,
}

/// DOM `popstate` event emitted on same-document session history traversal.
#[derive(Clone, Debug, PartialEq)]
pub struct PopStateEvent {
    pub state: HistoryState,
    pub url: String,
    pub entry_index: usize,
    pub has_ua_visual_transition: bool,
}

/// DOM `hashchange` event emitted when a same-document navigation changes the URL fragment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HashChangeEvent {
    pub old_url: String,
    pub new_url: String,
    pub old_hash: String,
    pub new_hash: String,
}

/// Unified event queued by [`SessionHistory`].
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryEvent {
    PopState(PopStateEvent),
    HashChange(HashChangeEvent),
}

/// Result of a session history traversal (`back`, `forward`, or `go`).
#[derive(Clone, Debug, PartialEq)]
pub struct TraversalOutcome {
    pub from_index: usize,
    pub to_index: usize,
    pub entry: HistoryEntry,
    pub same_document: bool,
    pub restored_scroll: Option<ScrollPosition>,
    pub popstate: Option<PopStateEvent>,
    pub hashchange: Option<HashChangeEvent>,
}

/// HTML Session History Stack (`window.history` backing model).
#[derive(Clone, Debug)]
pub struct SessionHistory {
    entries: Vec<HistoryEntry>,
    current_index: usize,
    scroll_restoration: ScrollRestoration,
    next_key: u64,
    next_id: u64,
    next_document_id: u64,
    event_queue: VecDeque<HistoryEvent>,
}

impl SessionHistory {
    /// Creates a new session history initialized with a single entry at `initial_url`.
    pub fn new(initial_url: &str) -> Result<Self, NavError> {
        Self::with_state(initial_url, HistoryState::Null)
    }

    /// Creates a new session history initialized with `initial_url` and `state`.
    pub fn with_state(initial_url: &str, state: HistoryState) -> Result<Self, NavError> {
        let parsed = ParsedUrl::parse_absolute(initial_url)?;
        let entry = HistoryEntry {
            key: 1,
            id: 1,
            index: 0,
            url: parsed.serialize(),
            parsed_url: parsed,
            state,
            scroll_position: ScrollPosition::ZERO,
            document_id: 1,
        };
        Ok(Self {
            entries: vec![entry],
            current_index: 0,
            scroll_restoration: ScrollRestoration::Auto,
            next_key: 2,
            next_id: 2,
            next_document_id: 2,
            event_queue: VecDeque::new(),
        })
    }

    pub fn current(&self) -> &HistoryEntry {
        &self.entries[self.current_index]
    }
    pub fn current_index(&self) -> usize {
        self.current_index
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }
    pub fn entry_at(&self, index: usize) -> Option<&HistoryEntry> {
        self.entries.get(index)
    }
    pub fn index_of_key(&self, key: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.key == key)
    }
    pub fn scroll_restoration(&self) -> ScrollRestoration {
        self.scroll_restoration
    }
    pub fn set_scroll_restoration(&mut self, mode: ScrollRestoration) {
        self.scroll_restoration = mode;
    }
    pub fn set_current_scroll(&mut self, x: f64, y: f64) {
        self.entries[self.current_index].scroll_position = ScrollPosition::new(x, y);
    }
    pub fn can_go_back(&self) -> bool {
        self.current_index > 0
    }
    pub fn can_go_forward(&self) -> bool {
        self.current_index + 1 < self.entries.len()
    }
    pub fn can_go(&self, delta: isize) -> bool {
        self.compute_target_index(delta).is_some()
    }
    pub fn drain_events(&mut self) -> Vec<HistoryEvent> {
        self.event_queue.drain(..).collect()
    }

    /// HTML `history.pushState(state, "", url)` with strict same-origin enforcement and
    /// forward-stack truncation.
    pub fn push_state(
        &mut self,
        state: HistoryState,
        url: Option<&str>,
    ) -> Result<&HistoryEntry, NavError> {
        let current = &self.entries[self.current_index];
        let target = match url {
            Some(u) if !u.trim().is_empty() => current.parsed_url.resolve(u)?,
            _ => current.parsed_url.clone(),
        };
        enforce_same_origin(&current.parsed_url.origin, &target.origin)?;

        let doc_id = current.document_id;
        self.entries.truncate(self.current_index + 1);
        let key = self.alloc_key();
        let id = self.alloc_id();
        let new_index = self.entries.len();
        self.entries.push(HistoryEntry {
            key,
            id,
            index: new_index,
            url: target.serialize(),
            parsed_url: target,
            state,
            scroll_position: ScrollPosition::ZERO,
            document_id: doc_id,
        });
        self.current_index = new_index;
        Ok(&self.entries[self.current_index])
    }

    /// HTML `history.replaceState(state, "", url)` with strict same-origin enforcement.
    /// Preserves `key`, `document_id`, and forward entries; allocates a new `id`.
    pub fn replace_state(
        &mut self,
        state: HistoryState,
        url: Option<&str>,
    ) -> Result<&HistoryEntry, NavError> {
        let current = &self.entries[self.current_index];
        let target = match url {
            Some(u) if !u.trim().is_empty() => current.parsed_url.resolve(u)?,
            _ => current.parsed_url.clone(),
        };
        enforce_same_origin(&current.parsed_url.origin, &target.origin)?;

        let id = self.alloc_id();
        let entry = &mut self.entries[self.current_index];
        entry.id = id;
        entry.url = target.serialize();
        entry.parsed_url = target;
        entry.state = state;
        Ok(&self.entries[self.current_index])
    }

    /// Pushes a new full-document navigation entry (truncates forward stack, new `document_id`).
    pub fn push_document(&mut self, url: &str, state: HistoryState) -> Result<&HistoryEntry, NavError> {
        let target = self.entries[self.current_index].parsed_url.resolve(url)?;
        self.entries.truncate(self.current_index + 1);
        let key = self.alloc_key();
        let id = self.alloc_id();
        let doc_id = self.alloc_document_id();
        let new_index = self.entries.len();
        self.entries.push(HistoryEntry {
            key,
            id,
            index: new_index,
            url: target.serialize(),
            parsed_url: target,
            state,
            scroll_position: ScrollPosition::ZERO,
            document_id: doc_id,
        });
        self.current_index = new_index;
        Ok(&self.entries[self.current_index])
    }

    /// Replaces the current entry with a new full-document navigation (preserves `key`).
    pub fn replace_document(
        &mut self,
        url: &str,
        state: HistoryState,
    ) -> Result<&HistoryEntry, NavError> {
        let target = self.entries[self.current_index].parsed_url.resolve(url)?;
        let id = self.alloc_id();
        let doc_id = self.alloc_document_id();
        let entry = &mut self.entries[self.current_index];
        entry.id = id;
        entry.url = target.serialize();
        entry.parsed_url = target;
        entry.state = state;
        entry.scroll_position = ScrollPosition::ZERO;
        entry.document_id = doc_id;
        Ok(&self.entries[self.current_index])
    }

    pub fn back(&mut self) -> Option<TraversalOutcome> {
        self.go(-1)
    }
    pub fn forward(&mut self) -> Option<TraversalOutcome> {
        self.go(1)
    }

    /// Traverses the session history by `delta`, emitting `PopStateEvent` and `HashChangeEvent`.
    pub fn go(&mut self, delta: isize) -> Option<TraversalOutcome> {
        if delta == 0 {
            return None;
        }
        let target_index = self.compute_target_index(delta)?;
        let from_index = self.current_index;
        let old_entry = self.entries[from_index].clone();
        self.current_index = target_index;
        let new_entry = self.entries[target_index].clone();

        let same_document = old_entry.document_id == new_entry.document_id;
        let restored_scroll = match self.scroll_restoration {
            ScrollRestoration::Auto => Some(new_entry.scroll_position),
            ScrollRestoration::Manual => None,
        };

        let popstate = if same_document {
            let ev = PopStateEvent {
                state: new_entry.state.clone(),
                url: new_entry.url.clone(),
                entry_index: target_index,
                has_ua_visual_transition: false,
            };
            self.event_queue.push_back(HistoryEvent::PopState(ev.clone()));
            Some(ev)
        } else {
            None
        };

        let hashchange = if same_document && old_entry.parsed_url.is_hash_only_change(&new_entry.parsed_url) {
            let ev = HashChangeEvent {
                old_url: old_entry.url,
                new_url: new_entry.url.clone(),
                old_hash: old_entry.parsed_url.hash_string(),
                new_hash: new_entry.parsed_url.hash_string(),
            };
            self.event_queue.push_back(HistoryEvent::HashChange(ev.clone()));
            Some(ev)
        } else {
            None
        };

        Some(TraversalOutcome {
            from_index,
            to_index: target_index,
            entry: new_entry,
            same_document,
            restored_scroll,
            popstate,
            hashchange,
        })
    }

    pub(crate) fn enqueue_hashchange(&mut self, ev: HashChangeEvent) {
        self.event_queue.push_back(HistoryEvent::HashChange(ev));
    }

    fn compute_target_index(&self, delta: isize) -> Option<usize> {
        let target = (self.current_index as isize).checked_add(delta)?;
        if target < 0 || (target as usize) >= self.entries.len() {
            None
        } else {
            Some(target as usize)
        }
    }

    fn alloc_key(&mut self) -> u64 {
        let k = self.next_key;
        self.next_key += 1;
        k
    }
    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn alloc_document_id(&mut self) -> u64 {
        let d = self.next_document_id;
        self.next_document_id += 1;
        d
    }
}

fn enforce_same_origin(current: &Origin, target: &Origin) -> Result<(), NavError> {
    if current.is_same_origin(target) {
        Ok(())
    } else {
        Err(NavError::SecurityError {
            current_origin: current.serialize(),
            target_origin: target.serialize(),
        })
    }
}

// ===========================================================================
// Back-Forward Cache (BFCache)
// ===========================================================================

/// Specific reason a page is disqualified from entering the Back-Forward Cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BfCacheBlockReason {
    CacheControlNoStore,
    ActiveWebSocket,
    ActiveWebRtc,
    UnloadListener,
    NonHttpScheme,
}

/// Result of evaluating a page's BFCache eligibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BfCacheEligibility {
    /// Page is clean and eligible for Back/Forward restore without reloading.
    Eligible,
    /// Page cannot be stored in BFCache due to one or more blocking conditions.
    Blocked(Vec<BfCacheBlockReason>),
}

impl BfCacheEligibility {
    pub fn is_eligible(&self) -> bool {
        matches!(self, Self::Eligible)
    }
    pub fn reasons(&self) -> &[BfCacheBlockReason] {
        match self {
            Self::Eligible => &[],
            Self::Blocked(reasons) => reasons,
        }
    }
}

/// Page lifecycle and network signals inspected to determine BFCache eligibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BfCacheSignals {
    pub cache_control_no_store: bool,
    pub open_websocket_count: u32,
    pub open_webrtc_count: u32,
    pub has_unload_listener: bool,
    pub is_http_or_https: bool,
}

impl BfCacheSignals {
    /// Returns signals for a clean, BFCache-eligible HTTP(S) page.
    pub const fn clean() -> Self {
        Self {
            cache_control_no_store: false,
            open_websocket_count: 0,
            open_webrtc_count: 0,
            has_unload_listener: false,
            is_http_or_https: true,
        }
    }

    /// Returns `true` if `header_value` contains the `no-store` directive (RFC 9111).
    pub fn header_has_no_store(header_value: &str) -> bool {
        header_value.split(',').any(|directive| {
            let token = directive.trim().split('=').next().unwrap_or("").trim();
            token.eq_ignore_ascii_case("no-store")
        })
    }

    /// Builds signals from a `Cache-Control` header value (clean defaults otherwise).
    pub fn from_cache_control(header_value: &str) -> Self {
        let mut s = Self::clean();
        s.cache_control_no_store = Self::header_has_no_store(header_value);
        s
    }
}

impl Default for BfCacheSignals {
    fn default() -> Self {
        Self::clean()
    }
}

/// Frozen page snapshot stored in the Back-Forward Cache.
#[derive(Clone, Debug, PartialEq)]
pub struct BfCacheSnapshot {
    pub entry_id: u64,
    pub document_id: u64,
    pub url: String,
    pub state_bytes: Vec<u8>,
    pub scroll_position: ScrollPosition,
    pub estimated_bytes: usize,
}

impl BfCacheSnapshot {
    pub fn new(
        entry_id: u64,
        document_id: u64,
        url: impl Into<String>,
        state_bytes: Vec<u8>,
        scroll_position: ScrollPosition,
    ) -> Self {
        let estimated_bytes = state_bytes.len();
        Self { entry_id, document_id, url: url.into(), state_bytes, scroll_position, estimated_bytes }
    }

    pub fn with_estimated_bytes(mut self, bytes: usize) -> Self {
        self.estimated_bytes = bytes.max(self.state_bytes.len());
        self
    }
}

#[derive(Clone, Debug)]
struct CachedPageRecord {
    snapshot: BfCacheSnapshot,
    last_used_tick: u64,
}

/// Diagnostic counters for [`BfCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BfCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub blocked_stores: u64,
}

/// Bounded LRU Back-Forward Cache for Back/Forward page restores without reloading.
#[derive(Clone, Debug)]
pub struct BfCache {
    records: Vec<CachedPageRecord>,
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
    clock: u64,
    stats: BfCacheStats,
}

impl BfCache {
    pub fn new() -> Self {
        Self::with_limits(MAX_BFCACHE_ENTRIES, DEFAULT_BFCACHE_MAX_BYTES)
    }
    pub fn with_capacity(max_entries: usize) -> Self {
        Self::with_limits(max_entries, DEFAULT_BFCACHE_MAX_BYTES)
    }
    pub fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            records: Vec::new(),
            max_entries,
            max_bytes,
            total_bytes: 0,
            clock: 0,
            stats: BfCacheStats::default(),
        }
    }

    /// Evaluates whether a page with `signals` is eligible for BFCache storage.
    pub fn evaluate_eligibility(signals: &BfCacheSignals) -> BfCacheEligibility {
        let mut reasons = Vec::new();
        if !signals.is_http_or_https {
            reasons.push(BfCacheBlockReason::NonHttpScheme);
        }
        if signals.cache_control_no_store {
            reasons.push(BfCacheBlockReason::CacheControlNoStore);
        }
        if signals.open_websocket_count > 0 {
            reasons.push(BfCacheBlockReason::ActiveWebSocket);
        }
        if signals.open_webrtc_count > 0 {
            reasons.push(BfCacheBlockReason::ActiveWebRtc);
        }
        if signals.has_unload_listener {
            reasons.push(BfCacheBlockReason::UnloadListener);
        }
        if reasons.is_empty() {
            BfCacheEligibility::Eligible
        } else {
            BfCacheEligibility::Blocked(reasons)
        }
    }

    /// Stores a page snapshot if eligible, evicting LRU entries to stay within limits.
    pub fn store(
        &mut self,
        snapshot: BfCacheSnapshot,
        signals: &BfCacheSignals,
    ) -> Result<Vec<u64>, BfCacheEligibility> {
        let eligibility = Self::evaluate_eligibility(signals);
        if !eligibility.is_eligible() {
            self.stats.blocked_stores += 1;
            return Err(eligibility);
        }
        if self.max_entries == 0 || snapshot.estimated_bytes > self.max_bytes {
            return Ok(Vec::new());
        }
        if let Some(pos) = self.records.iter().position(|r| r.snapshot.entry_id == snapshot.entry_id) {
            let old = self.records.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(old.snapshot.estimated_bytes);
        }

        let mut evicted = Vec::new();
        while self.records.len() >= self.max_entries
            || self.total_bytes.saturating_add(snapshot.estimated_bytes) > self.max_bytes
        {
            match self.evict_lru() {
                Some(snap) => evicted.push(snap.entry_id),
                None => break,
            }
        }

        self.clock += 1;
        self.total_bytes = self.total_bytes.saturating_add(snapshot.estimated_bytes);
        self.records.push(CachedPageRecord { snapshot, last_used_tick: self.clock });
        Ok(evicted)
    }

    /// Removes and returns the cached snapshot for `entry_id` (0 ms instant restore).
    pub fn restore(&mut self, entry_id: u64) -> Option<BfCacheSnapshot> {
        if let Some(pos) = self.records.iter().position(|r| r.snapshot.entry_id == entry_id) {
            let rec = self.records.remove(pos);
            self.total_bytes = self.total_bytes.saturating_sub(rec.snapshot.estimated_bytes);
            self.stats.hits += 1;
            Some(rec.snapshot)
        } else {
            self.stats.misses += 1;
            None
        }
    }

    /// Marks `entry_id` as most-recently-used and borrows its snapshot.
    pub fn peek_mut_touch(&mut self, entry_id: u64) -> Option<&BfCacheSnapshot> {
        let pos = self.records.iter().position(|r| r.snapshot.entry_id == entry_id)?;
        self.clock += 1;
        self.records[pos].last_used_tick = self.clock;
        Some(&self.records[pos].snapshot)
    }

    pub fn contains(&self, entry_id: u64) -> bool {
        self.records.iter().any(|r| r.snapshot.entry_id == entry_id)
    }

    /// Evicts the least-recently-used snapshot.
    pub fn evict_lru(&mut self) -> Option<BfCacheSnapshot> {
        if self.records.is_empty() {
            return None;
        }
        let mut lru_idx = 0usize;
        let mut min_tick = self.records[0].last_used_tick;
        for (i, rec) in self.records.iter().enumerate().skip(1) {
            if rec.last_used_tick < min_tick {
                min_tick = rec.last_used_tick;
                lru_idx = i;
            }
        }
        let rec = self.records.remove(lru_idx);
        self.total_bytes = self.total_bytes.saturating_sub(rec.snapshot.estimated_bytes);
        self.stats.evictions += 1;
        Some(rec.snapshot)
    }

    /// Evicts LRU snapshots under memory pressure until `total_bytes <= target_bytes`.
    pub fn evict_under_memory_pressure(&mut self, target_bytes: usize) -> Vec<u64> {
        let mut evicted = Vec::new();
        while self.total_bytes > target_bytes {
            match self.evict_lru() {
                Some(snap) => evicted.push(snap.entry_id),
                None => break,
            }
        }
        evicted
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.total_bytes = 0;
    }
    pub fn len(&self) -> usize {
        self.records.len()
    }
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
    pub fn max_entries(&self) -> usize {
        self.max_entries
    }
    pub fn stats(&self) -> BfCacheStats {
        self.stats
    }
}

impl Default for BfCache {
    fn default() -> Self {
        Self::new()
    }
}

// ===========================================================================
// W3C Navigation API
// ===========================================================================

/// W3C Navigation API `NavigationType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationType {
    Push,
    Replace,
    Reload,
    Traverse,
}

/// History behavior option for [`NavigateOptions`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HistoryBehavior {
    #[default]
    Auto,
    Push,
    Replace,
}

/// Options passed to [`NavigationController::navigate`] or [`NavigationController::reload`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NavigateOptions {
    pub state: HistoryState,
    pub history: HistoryBehavior,
    pub info: Option<String>,
    pub user_initiated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusReset {
    #[default]
    AfterTransition,
    Manual,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollBehavior {
    #[default]
    AfterTransition,
    Manual,
}

/// Options passed to [`NavigateEvent::intercept_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InterceptOptions {
    pub focus_reset: FocusReset,
    pub scroll: ScrollBehavior,
}

/// Target destination metadata exposed on [`NavigateEvent`].
#[derive(Clone, Debug, PartialEq)]
pub struct NavigationDestination {
    pub url: String,
    pub key: Option<u64>,
    pub id: Option<u64>,
    pub index: Option<usize>,
    pub state: HistoryState,
    pub same_document: bool,
}

/// W3C Navigation API `NavigateEvent`.
#[derive(Clone, Debug)]
pub struct NavigateEvent {
    pub navigation_type: NavigationType,
    pub destination: NavigationDestination,
    pub can_intercept: bool,
    pub user_initiated: bool,
    pub hash_change: bool,
    pub cancelable: bool,
    pub info: Option<String>,
    current_origin: Origin,
    target_origin: Origin,
    intercepted: bool,
    default_prevented: bool,
    intercept_options: Option<InterceptOptions>,
}

impl NavigateEvent {
    /// Intercepts this navigation as a same-origin SPA soft navigation (no full reload).
    pub fn intercept(&mut self) -> Result<(), NavError> {
        self.intercept_with(InterceptOptions::default())
    }

    /// Intercepts this navigation with explicit [`InterceptOptions`].
    pub fn intercept_with(&mut self, options: InterceptOptions) -> Result<(), NavError> {
        if !self.can_intercept {
            return Err(NavError::SecurityError {
                current_origin: self.current_origin.serialize(),
                target_origin: self.target_origin.serialize(),
            });
        }
        if self.default_prevented {
            return Err(NavError::InvalidStateError(String::from(
                "cannot intercept a cancelled NavigateEvent",
            )));
        }
        self.intercepted = true;
        self.destination.same_document = true;
        self.intercept_options = Some(options);
        Ok(())
    }

    /// Cancels this navigation if `self.cancelable` is `true`.
    pub fn prevent_default(&mut self) -> bool {
        if self.cancelable {
            self.default_prevented = true;
            true
        } else {
            false
        }
    }

    pub fn is_intercepted(&self) -> bool {
        self.intercepted
    }
    pub fn is_default_prevented(&self) -> bool {
        self.default_prevented
    }
    pub fn intercept_options(&self) -> Option<InterceptOptions> {
        self.intercept_options
    }
}

/// Outcome returned by [`NavigationController`] operations.
#[derive(Clone, Debug, PartialEq)]
pub enum NavigationOutcome {
    /// Same-document SPA soft navigation (no full document reload).
    SoftNavigation {
        entry: HistoryEntry,
        navigation_type: NavigationType,
        restored_scroll: Option<ScrollPosition>,
        popstate: Option<PopStateEvent>,
        hashchange: Option<HashChangeEvent>,
    },
    /// Full document navigation (or BFCache restore on traversal).
    FullDocumentNavigation {
        entry: HistoryEntry,
        navigation_type: NavigationType,
        restored_from_bfcache: bool,
        bfcache_snapshot: Option<BfCacheSnapshot>,
        restored_scroll: Option<ScrollPosition>,
    },
    /// Navigation was cancelled via [`NavigateEvent::prevent_default`].
    Cancelled,
}

/// W3C Navigation API controller (`window.navigation`), integrating [`SessionHistory`]
/// and [`BfCache`].
#[derive(Clone, Debug)]
pub struct NavigationController {
    history: SessionHistory,
    bfcache: BfCache,
}

impl NavigationController {
    pub fn new(initial_url: &str) -> Result<Self, NavError> {
        Ok(Self { history: SessionHistory::new(initial_url)?, bfcache: BfCache::new() })
    }

    pub fn with_bfcache_capacity(initial_url: &str, max_entries: usize) -> Result<Self, NavError> {
        Ok(Self {
            history: SessionHistory::new(initial_url)?,
            bfcache: BfCache::with_capacity(max_entries),
        })
    }

    pub fn current_entry(&self) -> &HistoryEntry {
        self.history.current()
    }
    pub fn entries(&self) -> &[HistoryEntry] {
        self.history.entries()
    }
    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }
    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }
    pub fn scroll_restoration(&self) -> ScrollRestoration {
        self.history.scroll_restoration()
    }
    pub fn set_scroll_restoration(&mut self, mode: ScrollRestoration) {
        self.history.set_scroll_restoration(mode);
    }
    pub fn update_scroll(&mut self, x: f64, y: f64) {
        self.history.set_current_scroll(x, y);
    }
    pub fn history(&self) -> &SessionHistory {
        &self.history
    }
    pub fn history_mut(&mut self) -> &mut SessionHistory {
        &mut self.history
    }
    pub fn bfcache(&self) -> &BfCache {
        &self.bfcache
    }
    pub fn bfcache_mut(&mut self) -> &mut BfCache {
        &mut self.bfcache
    }

    /// Snapshots the currently active page into the integrated [`BfCache`] if eligible.
    pub fn cache_current_page(
        &mut self,
        state_bytes: Vec<u8>,
        signals: &BfCacheSignals,
    ) -> Result<Vec<u64>, BfCacheEligibility> {
        let cur = self.history.current();
        let snap = BfCacheSnapshot::new(
            cur.id,
            cur.document_id,
            cur.url.clone(),
            state_bytes,
            cur.scroll_position,
        );
        self.bfcache.store(snap, signals)
    }

    /// W3C `navigation.navigate(url, options)`.
    pub fn navigate<F>(
        &mut self,
        url: &str,
        options: NavigateOptions,
        on_navigate: F,
    ) -> Result<NavigationOutcome, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        let current = self.history.current().clone();
        let target = current.parsed_url.resolve(url)?;
        let target_url = target.serialize();

        let nav_type = match options.history {
            HistoryBehavior::Push => NavigationType::Push,
            HistoryBehavior::Replace => NavigationType::Replace,
            HistoryBehavior::Auto => {
                if target_url == current.url { NavigationType::Replace } else { NavigationType::Push }
            }
        };

        let can_intercept = current.parsed_url.origin.is_same_origin(&target.origin);
        let hash_change = current.parsed_url.is_hash_only_change(&target);

        let mut event = NavigateEvent {
            navigation_type: nav_type,
            destination: NavigationDestination {
                url: target_url.clone(),
                key: None,
                id: None,
                index: None,
                state: options.state.clone(),
                same_document: hash_change,
            },
            can_intercept,
            user_initiated: options.user_initiated,
            hash_change,
            cancelable: true,
            info: options.info,
            current_origin: current.parsed_url.origin.clone(),
            target_origin: target.origin.clone(),
            intercepted: false,
            default_prevented: false,
            intercept_options: None,
        };

        on_navigate(&mut event);
        if event.is_default_prevented() {
            return Ok(NavigationOutcome::Cancelled);
        }

        if event.is_intercepted() || hash_change {
            let entry = match nav_type {
                NavigationType::Replace => self.history.replace_state(options.state, Some(&target_url))?.clone(),
                _ => self.history.push_state(options.state, Some(&target_url))?.clone(),
            };
            let hashchange = if hash_change {
                let ev = HashChangeEvent {
                    old_url: current.url,
                    new_url: entry.url.clone(),
                    old_hash: current.parsed_url.hash_string(),
                    new_hash: entry.parsed_url.hash_string(),
                };
                self.history.enqueue_hashchange(ev.clone());
                Some(ev)
            } else {
                None
            };
            Ok(NavigationOutcome::SoftNavigation {
                entry,
                navigation_type: nav_type,
                restored_scroll: None,
                popstate: None,
                hashchange,
            })
        } else {
            let entry = match nav_type {
                NavigationType::Replace => self.history.replace_document(&target_url, options.state)?.clone(),
                _ => self.history.push_document(&target_url, options.state)?.clone(),
            };
            Ok(NavigationOutcome::FullDocumentNavigation {
                entry,
                navigation_type: nav_type,
                restored_from_bfcache: false,
                bfcache_snapshot: None,
                restored_scroll: None,
            })
        }
    }

    /// W3C `navigation.reload(options)`.
    pub fn reload<F>(
        &mut self,
        options: NavigateOptions,
        on_navigate: F,
    ) -> Result<NavigationOutcome, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        let current = self.history.current().clone();
        let mut event = NavigateEvent {
            navigation_type: NavigationType::Reload,
            destination: NavigationDestination {
                url: current.url.clone(),
                key: Some(current.key),
                id: Some(current.id),
                index: Some(current.index),
                state: options.state.clone(),
                same_document: false,
            },
            can_intercept: true,
            user_initiated: options.user_initiated,
            hash_change: false,
            cancelable: true,
            info: options.info,
            current_origin: current.parsed_url.origin.clone(),
            target_origin: current.parsed_url.origin.clone(),
            intercepted: false,
            default_prevented: false,
            intercept_options: None,
        };

        on_navigate(&mut event);
        if event.is_default_prevented() {
            return Ok(NavigationOutcome::Cancelled);
        }

        if event.is_intercepted() {
            let entry = self.history.replace_state(options.state, Some(&current.url))?.clone();
            Ok(NavigationOutcome::SoftNavigation {
                entry,
                navigation_type: NavigationType::Reload,
                restored_scroll: None,
                popstate: None,
                hashchange: None,
            })
        } else {
            let entry = self.history.replace_document(&current.url, options.state)?.clone();
            Ok(NavigationOutcome::FullDocumentNavigation {
                entry,
                navigation_type: NavigationType::Reload,
                restored_from_bfcache: false,
                bfcache_snapshot: None,
                restored_scroll: None,
            })
        }
    }

    pub fn back<F>(&mut self, on_navigate: F) -> Result<Option<NavigationOutcome>, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        self.go(-1, on_navigate)
    }

    pub fn forward<F>(&mut self, on_navigate: F) -> Result<Option<NavigationOutcome>, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        self.go(1, on_navigate)
    }

    /// W3C `navigation.traverseTo(key)`.
    pub fn traverse_to<F>(&mut self, key: u64, on_navigate: F) -> Result<NavigationOutcome, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        let target_idx = self.history.index_of_key(key).ok_or(NavError::EntryNotFound(key))?;
        let delta = (target_idx as isize) - (self.history.current_index() as isize);
        if delta == 0 {
            return Ok(NavigationOutcome::SoftNavigation {
                entry: self.history.current().clone(),
                navigation_type: NavigationType::Traverse,
                restored_scroll: None,
                popstate: None,
                hashchange: None,
            });
        }
        Ok(self.go(delta, on_navigate)?.unwrap_or(NavigationOutcome::Cancelled))
    }

    /// Traverses by `delta`, firing `NavigateEvent` (`Traverse`) and checking [`BfCache`].
    pub fn go<F>(&mut self, delta: isize, on_navigate: F) -> Result<Option<NavigationOutcome>, NavError>
    where
        F: FnOnce(&mut NavigateEvent),
    {
        if delta == 0 || !self.history.can_go(delta) {
            return Ok(None);
        }
        let target_idx = ((self.history.current_index() as isize) + delta) as usize;
        let current = self.history.current().clone();
        let target = self.history.entries()[target_idx].clone();
        let same_document = current.document_id == target.document_id;
        let can_intercept = current.parsed_url.origin.is_same_origin(&target.parsed_url.origin);
        let hash_change = same_document && current.parsed_url.is_hash_only_change(&target.parsed_url);

        let mut event = NavigateEvent {
            navigation_type: NavigationType::Traverse,
            destination: NavigationDestination {
                url: target.url.clone(),
                key: Some(target.key),
                id: Some(target.id),
                index: Some(target.index),
                state: target.state.clone(),
                same_document,
            },
            can_intercept,
            user_initiated: false,
            hash_change,
            cancelable: true,
            info: None,
            current_origin: current.parsed_url.origin.clone(),
            target_origin: target.parsed_url.origin.clone(),
            intercepted: false,
            default_prevented: false,
            intercept_options: None,
        };

        on_navigate(&mut event);
        if event.is_default_prevented() {
            return Ok(Some(NavigationOutcome::Cancelled));
        }

        let Some(outcome) = self.history.go(delta) else { return Ok(None) };
        if outcome.same_document || event.is_intercepted() {
            Ok(Some(NavigationOutcome::SoftNavigation {
                entry: outcome.entry,
                navigation_type: NavigationType::Traverse,
                restored_scroll: outcome.restored_scroll,
                popstate: outcome.popstate,
                hashchange: outcome.hashchange,
            }))
        } else {
            let bfcache_snapshot = self.bfcache.restore(outcome.entry.id);
            let restored_from_bfcache = bfcache_snapshot.is_some();
            let restored_scroll = match self.history.scroll_restoration() {
                ScrollRestoration::Auto => bfcache_snapshot
                    .as_ref()
                    .map(|s| s.scroll_position)
                    .or(outcome.restored_scroll),
                ScrollRestoration::Manual => None,
            };
            Ok(Some(NavigationOutcome::FullDocumentNavigation {
                entry: outcome.entry,
                navigation_type: NavigationType::Traverse,
                restored_from_bfcache,
                bfcache_snapshot,
                restored_scroll,
            }))
        }
    }
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_state_and_replace_state_same_origin_succeed() {
        let mut hist = SessionHistory::new("https://app.example.com/home").unwrap();
        let initial_key = hist.current().key;
        let initial_id = hist.current().id;
        let initial_doc = hist.current().document_id;

        let pushed = hist.push_state(HistoryState::Int(42), Some("/dashboard?tab=1")).unwrap().clone();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist.current_index(), 1);
        assert_eq!(pushed.url, "https://app.example.com/dashboard?tab=1");
        assert_eq!(pushed.state, HistoryState::Int(42));
        assert_ne!(pushed.key, initial_key);
        assert_ne!(pushed.id, initial_id);
        assert_eq!(pushed.document_id, initial_doc);

        let replaced = hist
            .replace_state(
                HistoryState::Text(String::from("updated")),
                Some("https://APP.EXAMPLE.COM:443/dashboard?tab=2"),
            )
            .unwrap()
            .clone();
        assert_eq!(hist.len(), 2);
        assert_eq!(replaced.url, "https://app.example.com/dashboard?tab=2");
        assert_eq!(replaced.key, pushed.key);
        assert_ne!(replaced.id, pushed.id);
        assert_eq!(replaced.document_id, initial_doc);
    }

    #[test]
    fn push_state_and_replace_state_cross_origin_return_security_error() {
        let mut hist = SessionHistory::new("https://app.example.com/home").unwrap();
        assert!(matches!(
            hist.push_state(HistoryState::Null, Some("https://evil.example.org/phish")),
            Err(NavError::SecurityError { .. })
        ));
        assert!(matches!(
            hist.push_state(HistoryState::Null, Some("http://app.example.com/home")),
            Err(NavError::SecurityError { .. })
        ));
        assert!(matches!(
            hist.replace_state(HistoryState::Null, Some("https://app.example.com:8443/home")),
            Err(NavError::SecurityError { .. })
        ));
        assert!(matches!(
            hist.push_state(HistoryState::Null, Some("//other.example.com/x")),
            Err(NavError::SecurityError { .. })
        ));
        assert_eq!(hist.len(), 1);
        assert_eq!(hist.current().url, "https://app.example.com/home");
    }

    #[test]
    fn push_state_truncates_forward_history_entries() {
        let mut hist = SessionHistory::new("https://spa.test/a").unwrap();
        hist.push_state(HistoryState::Int(1), Some("/b")).unwrap();
        hist.push_state(HistoryState::Int(2), Some("/c")).unwrap();
        hist.push_state(HistoryState::Int(3), Some("/d")).unwrap();
        assert_eq!(hist.len(), 4);

        let out = hist.go(-2).unwrap();
        assert_eq!(out.to_index, 1);
        assert!(hist.can_go_back());
        assert!(hist.can_go_forward());

        hist.push_state(HistoryState::Int(99), Some("/e")).unwrap();
        assert_eq!(hist.len(), 3);
        assert!(!hist.can_go_forward());
        assert_eq!(hist.entries()[2].url, "https://spa.test/e");
    }

    #[test]
    fn back_forward_go_emit_popstate_and_hashchange_events() {
        let mut hist = SessionHistory::new("https://docs.test/guide").unwrap();
        hist.push_state(HistoryState::Text(String::from("intro")), Some("#intro")).unwrap();
        hist.push_state(HistoryState::Text(String::from("api")), Some("#api")).unwrap();
        hist.push_state(HistoryState::Text(String::from("faq")), Some("/faq")).unwrap();

        let t1 = hist.back().unwrap();
        assert!(t1.popstate.is_some());
        assert!(t1.hashchange.is_none());

        let t2 = hist.back().unwrap();
        assert_eq!(t2.popstate.as_ref().unwrap().state, HistoryState::Text(String::from("intro")));
        let hc = t2.hashchange.as_ref().unwrap();
        assert_eq!(hc.old_hash, "#api");
        assert_eq!(hc.new_hash, "#intro");

        let t3 = hist.forward().unwrap();
        assert_eq!(t3.hashchange.as_ref().unwrap().new_hash, "#api");

        assert!(hist.go(10).is_none());
        assert!(hist.go(-10).is_none());
        assert!(hist.go(0).is_none());

        let events = hist.drain_events();
        assert_eq!(events.len(), 5);
        assert!(matches!(events[0], HistoryEvent::PopState(_)));
        assert!(matches!(events[1], HistoryEvent::PopState(_)));
        assert!(matches!(events[2], HistoryEvent::HashChange(_)));
        assert!(matches!(events[3], HistoryEvent::PopState(_)));
        assert!(matches!(events[4], HistoryEvent::HashChange(_)));
    }

    #[test]
    fn navigation_api_intercept_performs_spa_soft_navigation() {
        let mut nav = NavigationController::new("https://spa.example.com/").unwrap();
        let initial_doc = nav.current_entry().document_id;

        let outcome = nav
            .navigate(
                "/products/42",
                NavigateOptions {
                    state: HistoryState::Json(String::from("{\"id\":42}")),
                    history: HistoryBehavior::Push,
                    info: Some(String::from("card-click")),
                    user_initiated: true,
                },
                |ev| {
                    assert_eq!(ev.navigation_type, NavigationType::Push);
                    assert!(ev.can_intercept);
                    assert!(ev.user_initiated);
                    assert_eq!(ev.info.as_deref(), Some("card-click"));
                    ev.intercept().unwrap();
                },
            )
            .unwrap();

        match outcome {
            NavigationOutcome::SoftNavigation { entry, navigation_type, .. } => {
                assert_eq!(navigation_type, NavigationType::Push);
                assert_eq!(entry.url, "https://spa.example.com/products/42");
                assert_eq!(entry.document_id, initial_doc);
            }
            other => panic!("expected SoftNavigation, got {:?}", other),
        }
    }

    #[test]
    fn navigation_api_prevent_default_cancels_without_mutating_history() {
        let mut nav = NavigationController::new("https://spa.example.com/editor").unwrap();
        let before = nav.current_entry().clone();

        let outcome = nav
            .navigate("/leave", NavigateOptions::default(), |ev| {
                assert!(ev.prevent_default());
                assert!(matches!(ev.intercept(), Err(NavError::InvalidStateError(_))));
            })
            .unwrap();

        assert_eq!(outcome, NavigationOutcome::Cancelled);
        assert_eq!(nav.entries().len(), 1);
        assert_eq!(nav.current_entry(), &before);
    }

    #[test]
    fn navigation_api_cross_origin_cannot_intercept() {
        let mut nav = NavigationController::new("https://site-a.test/page").unwrap();
        let initial_doc = nav.current_entry().document_id;

        let outcome = nav
            .navigate("https://site-b.test/landing", NavigateOptions::default(), |ev| {
                assert!(!ev.can_intercept);
                assert!(matches!(ev.intercept(), Err(NavError::SecurityError { .. })));
            })
            .unwrap();

        match outcome {
            NavigationOutcome::FullDocumentNavigation { entry, restored_from_bfcache, .. } => {
                assert_eq!(entry.url, "https://site-b.test/landing");
                assert_ne!(entry.document_id, initial_doc);
                assert!(!restored_from_bfcache);
            }
            other => panic!("expected FullDocumentNavigation, got {:?}", other),
        }
    }

    #[test]
    fn scroll_restoration_auto_vs_manual() {
        let mut nav = NavigationController::new("https://blog.test/feed").unwrap();
        nav.update_scroll(0.0, 1280.5);
        nav.navigate("/article/1", NavigateOptions::default(), |ev| ev.intercept().unwrap()).unwrap();
        nav.update_scroll(12.0, 400.0);

        match nav.back(|_| {}).unwrap().unwrap() {
            NavigationOutcome::SoftNavigation { restored_scroll, .. } => {
                assert_eq!(restored_scroll, Some(ScrollPosition::new(0.0, 1280.5)));
            }
            other => panic!("expected SoftNavigation, got {:?}", other),
        }

        nav.set_scroll_restoration(ScrollRestoration::Manual);
        match nav.forward(|_| {}).unwrap().unwrap() {
            NavigationOutcome::SoftNavigation { restored_scroll, entry, .. } => {
                assert_eq!(restored_scroll, None);
                assert_eq!(entry.scroll_position, ScrollPosition::new(12.0, 400.0));
            }
            other => panic!("expected SoftNavigation, got {:?}", other),
        }
    }

    #[test]
    fn bfcache_eligibility_blocks_no_store_websocket_webrtc_and_unload() {
        assert_eq!(BfCache::evaluate_eligibility(&BfCacheSignals::clean()), BfCacheEligibility::Eligible);

        let no_store_sig = BfCacheSignals::from_cache_control("private, max-age=0, No-Store");
        assert_eq!(
            BfCache::evaluate_eligibility(&no_store_sig),
            BfCacheEligibility::Blocked(vec![BfCacheBlockReason::CacheControlNoStore])
        );

        let dirty = BfCacheSignals {
            cache_control_no_store: false,
            open_websocket_count: 1,
            open_webrtc_count: 2,
            has_unload_listener: true,
            is_http_or_https: true,
        };
        assert_eq!(
            BfCache::evaluate_eligibility(&dirty).reasons(),
            &[
                BfCacheBlockReason::ActiveWebSocket,
                BfCacheBlockReason::ActiveWebRtc,
                BfCacheBlockReason::UnloadListener,
            ]
        );

        let mut cache = BfCache::new();
        let snap = BfCacheSnapshot::new(1, 1, "https://bank.test/account", vec![1, 2, 3], ScrollPosition::ZERO);
        assert!(cache.store(snap, &no_store_sig).is_err());
        assert!(cache.is_empty());
        assert_eq!(cache.stats().blocked_stores, 1);
    }

    #[test]
    fn bfcache_instant_restore_on_back_navigation() {
        let mut nav = NavigationController::new("https://news.test/front").unwrap();
        nav.update_scroll(0.0, 640.0);
        assert!(nav.cache_current_page(b"frozen-dom-front".to_vec(), &BfCacheSignals::clean()).unwrap().is_empty());

        let nav2 = nav.navigate("/story/99", NavigateOptions::default(), |_| {}).unwrap();
        assert!(matches!(nav2, NavigationOutcome::FullDocumentNavigation { restored_from_bfcache: false, .. }));

        match nav.back(|_| {}).unwrap().unwrap() {
            NavigationOutcome::FullDocumentNavigation {
                entry,
                restored_from_bfcache,
                bfcache_snapshot,
                restored_scroll,
                ..
            } => {
                assert!(restored_from_bfcache);
                assert_eq!(entry.url, "https://news.test/front");
                assert_eq!(bfcache_snapshot.unwrap().state_bytes, b"frozen-dom-front");
                assert_eq!(restored_scroll, Some(ScrollPosition::new(0.0, 640.0)));
            }
            other => panic!("expected BFCache restore, got {:?}", other),
        }
        assert_eq!(nav.bfcache().stats().hits, 1);
        assert!(nav.bfcache().is_empty());
    }

    #[test]
    fn bfcache_lru_eviction_on_capacity_and_memory_pressure() {
        let mut cache = BfCache::with_limits(3, 1024);
        let clean = BfCacheSignals::clean();

        for id in 1..=3u64 {
            let snap = BfCacheSnapshot::new(id, id, format!("https://site.test/{}", id), vec![0u8; 200], ScrollPosition::ZERO);
            assert!(cache.store(snap, &clean).unwrap().is_empty());
        }
        assert!(cache.peek_mut_touch(1).is_some());

        let snap4 = BfCacheSnapshot::new(4, 4, "https://site.test/4", vec![0u8; 200], ScrollPosition::ZERO);
        assert_eq!(cache.store(snap4, &clean).unwrap(), vec![2]);
        assert!(!cache.contains(2));

        assert_eq!(cache.evict_under_memory_pressure(250), vec![3, 1]);
        assert_eq!(cache.len(), 1);
        assert!(cache.contains(4));
        assert_eq!(cache.stats().evictions, 3);
    }

    #[test]
    fn navigation_traverse_to_and_reload_behavior() {
        let mut nav = NavigationController::new("https://app.test/step1").unwrap();
        let key1 = nav.current_entry().key;

        nav.navigate("/step2", NavigateOptions::default(), |ev| ev.intercept().unwrap()).unwrap();
        nav.navigate("/step3", NavigateOptions::default(), |ev| ev.intercept().unwrap()).unwrap();
        let key3 = nav.current_entry().key;

        let jumped = nav.traverse_to(key1, |ev| {
            assert_eq!(ev.navigation_type, NavigationType::Traverse);
            assert_eq!(ev.destination.key, Some(key1));
        }).unwrap();
        assert!(matches!(jumped, NavigationOutcome::SoftNavigation { .. }));
        assert!(matches!(nav.traverse_to(9999, |_| {}), Err(NavError::EntryNotFound(9999))));

        let doc_before = nav.current_entry().document_id;
        let reloaded = nav
            .reload(
                NavigateOptions { state: HistoryState::Bool(true), ..NavigateOptions::default() },
                |ev| {
                    assert_eq!(ev.navigation_type, NavigationType::Reload);
                    ev.intercept().unwrap();
                },
            )
            .unwrap();
        match reloaded {
            NavigationOutcome::SoftNavigation { entry, .. } => {
                assert_eq!(entry.key, key1);
                assert_eq!(entry.document_id, doc_before);
                assert_eq!(entry.state, HistoryState::Bool(true));
            }
            other => panic!("expected SoftNavigation, got {:?}", other),
        }

        assert!(matches!(nav.traverse_to(key3, |_| {}).unwrap(), NavigationOutcome::SoftNavigation { .. }));
        assert_eq!(nav.current_entry().url, "https://app.test/step3");
    }

    #[test]
    fn url_resolution_handles_dot_segments_query_and_hash() {
        let base = ParsedUrl::parse_absolute("https://example.com/a/b/c?x=1#old").unwrap();
        assert_eq!(base.resolve("../d/./e?y=2#new").unwrap().serialize(), "https://example.com/a/d/e?y=2#new");

        let hash_only = base.resolve("#section-3").unwrap();
        assert_eq!(hash_only.serialize(), "https://example.com/a/b/c?x=1#section-3");
        assert!(base.is_hash_only_change(&hash_only));

        let query_only = base.resolve("?page=2").unwrap();
        assert_eq!(query_only.serialize(), "https://example.com/a/b/c?page=2");
        assert!(!base.is_hash_only_change(&query_only));

        let proto_rel = base.resolve("//cdn.example.com/app.js").unwrap();
        assert!(!base.origin.is_same_origin(&proto_rel.origin));
    }
}
