// SPDX-License-Identifier: GPL-3.0-only
//! Captive Portal Detector & Interface Auto-Switcher for `sexnet`.
//!
//! Zero-heap, `#![no_std]`, integer-only (no floating-point instructions):
//! - [`PortalDetector`]: Analyzes HTTP connectivity-probe responses (status
//!   code, `Location` redirect header, and body signature / HTML meta-refresh)
//!   into `PortalState::{Online, CaptivePortal { login_url }, Offline}`.
//! - [`LinkArbiter`]: Scores active network interfaces with strict priority
//!   `Ethernet > WiFi(RSSI) > Tether`, applies score-margin + dwell-time
//!   hysteresis to prevent flapping (with instant emergency failover on link
//!   loss or portal interception), and maintains bounded trusted-SSID profile
//!   memory.

/// Maximum length of a captured captive-portal login URL.
pub const MAX_URL_LEN: usize = 256;
/// Maximum UTF-8 byte length of a WiFi SSID (IEEE 802.11 max = 32 bytes).
pub const MAX_SSID_LEN: usize = 32;
/// Maximum expected probe body signature length.
pub const MAX_SIG_LEN: usize = 64;
/// Maximum simultaneous network interfaces tracked by [`LinkArbiter`].
pub const MAX_INTERFACES: usize = 8;
/// Maximum trusted-SSID profiles remembered in [`LinkArbiter`].
pub const MAX_TRUSTED_SSIDS: usize = 16;

/// Default score margin a challenger must exceed to displace an already-healthy
/// active interface (prevents WiFi RSSI jitter flapping).
pub const DEFAULT_SWITCH_MARGIN: u32 = 50;
/// Default minimum dwell time (ms) before a non-emergency interface switch.
pub const DEFAULT_MIN_DWELL_MS: u64 = 5_000;

/// Fixed-capacity `no_std` inline URL buffer for captive-portal login targets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct LoginUrl {
    bytes: [u8; MAX_URL_LEN],
    len: u16,
}

impl Default for LoginUrl {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl core::fmt::Debug for LoginUrl {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl LoginUrl {
    pub const EMPTY: Self = Self {
        bytes: [0; MAX_URL_LEN],
        len: 0,
    };

    /// Copies up to [`MAX_URL_LEN`] bytes from `s` into an inline [`LoginUrl`].
    pub fn from_str_trunc(s: &str) -> Self {
        let trimmed = s.trim();
        let raw = trimmed.as_bytes();
        let n = if raw.len() > MAX_URL_LEN {
            MAX_URL_LEN
        } else {
            raw.len()
        };
        let mut out = Self::EMPTY;
        out.bytes[..n].copy_from_slice(&raw[..n]);
        out.len = n as u16;
        out
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Connectivity classification produced by [`PortalDetector`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalState {
    /// Probe reached the open internet cleanly.
    Online,
    /// Network intercepted the probe and requires web login at `login_url`.
    CaptivePortal { login_url: LoginUrl },
    /// Probe failed, timed out, or returned an unreachable/server error.
    Offline,
}

/// Structured HTTP connectivity probe response fed into [`PortalDetector`].
#[derive(Clone, Copy, Debug)]
pub struct ProbeResponse<'a> {
    /// HTTP status code (`0` when transport failed or timed out).
    pub status: u16,
    /// Optional `Location` header value on `3xx` redirects.
    pub location: Option<&'a str>,
    /// Response body bytes.
    pub body: &'a [u8],
}

/// Captive portal detector analyzing HTTP probe status, redirect, and body
/// signature.
pub struct PortalDetector {
    expected_status: u16,
    expected_body: [u8; MAX_SIG_LEN],
    expected_body_len: u8,
    state: PortalState,
    last_probe_ms: u64,
    last_transition_ms: u64,
    probes_run: u64,
    consecutive_offline: u32,
}

impl Default for PortalDetector {
    fn default() -> Self {
        Self::new_204()
    }
}

impl PortalDetector {
    /// Creates a detector expecting HTTP `204 No Content` with an empty body
    /// (standard `generate_204` probe).
    pub const fn new_204() -> Self {
        Self {
            expected_status: 204,
            expected_body: [0; MAX_SIG_LEN],
            expected_body_len: 0,
            state: PortalState::Offline,
            last_probe_ms: 0,
            last_transition_ms: 0,
            probes_run: 0,
            consecutive_offline: 0,
        }
    }

    /// Creates a detector expecting HTTP `200 OK` whose body contains
    /// `expected_token` (e.g. `"Success"` or `"SexOS-Online"`).
    pub fn new_200_signature(expected_token: &str) -> Self {
        let mut det = Self::new_204();
        det.expected_status = 200;
        let bytes = expected_token.as_bytes();
        let n = if bytes.len() > MAX_SIG_LEN {
            MAX_SIG_LEN
        } else {
            bytes.len()
        };
        det.expected_body[..n].copy_from_slice(&bytes[..n]);
        det.expected_body_len = n as u8;
        det
    }

    #[inline]
    pub const fn state(&self) -> PortalState {
        self.state
    }

    #[inline]
    pub const fn probes_run(&self) -> u64 {
        self.probes_run
    }

    #[inline]
    pub const fn last_transition_ms(&self) -> u64 {
        self.last_transition_ms
    }

    /// Evaluates a structured [`ProbeResponse`] and updates detector state.
    pub fn analyze_probe(&mut self, probe: &ProbeResponse<'_>, now_ms: u64) -> PortalState {
        let next = self.classify_probe(probe);
        self.probes_run = self.probes_run.saturating_add(1);
        self.last_probe_ms = now_ms;
        if next == PortalState::Offline {
            self.consecutive_offline = self.consecutive_offline.saturating_add(1);
        } else {
            self.consecutive_offline = 0;
        }
        if next != self.state {
            self.state = next;
            self.last_transition_ms = now_ms;
        }
        next
    }

    /// Parses a raw HTTP/1.x response buffer (`"HTTP/1.1 302 Found\r\n..."`)
    /// and classifies it.
    pub fn analyze_raw_http(&mut self, raw: &[u8], now_ms: u64) -> PortalState {
        let Some((status, location, body)) = parse_http_response(raw) else {
            return self.analyze_probe(
                &ProbeResponse {
                    status: 0,
                    location: None,
                    body: &[],
                },
                now_ms,
            );
        };
        self.analyze_probe(
            &ProbeResponse {
                status,
                location,
                body,
            },
            now_ms,
        )
    }

    fn classify_probe(&self, probe: &ProbeResponse<'_>) -> PortalState {
        match probe.status {
            0 => PortalState::Offline,
            // RFC 6585: 511 Network Authentication Required is an explicit captive portal.
            511 => {
                let url = probe
                    .location
                    .map(LoginUrl::from_str_trunc)
                    .or_else(|| extract_meta_refresh_url(probe.body))
                    .unwrap_or(LoginUrl::EMPTY);
                PortalState::CaptivePortal { login_url: url }
            }
            // HTTP 3xx redirect from a connectivity probe indicates portal interception.
            301 | 302 | 303 | 307 | 308 => {
                let url = probe
                    .location
                    .map(LoginUrl::from_str_trunc)
                    .or_else(|| extract_meta_refresh_url(probe.body))
                    .unwrap_or(LoginUrl::EMPTY);
                PortalState::CaptivePortal { login_url: url }
            }
            204 if self.expected_status == 204 => {
                if trim_ascii_bytes(probe.body).is_empty() {
                    PortalState::Online
                } else {
                    let url = extract_meta_refresh_url(probe.body).unwrap_or(LoginUrl::EMPTY);
                    PortalState::CaptivePortal { login_url: url }
                }
            }
            200 => {
                if self.expected_status == 200 {
                    let sig = &self.expected_body[..self.expected_body_len as usize];
                    if !sig.is_empty() && bytes_contains(probe.body, sig) {
                        return PortalState::Online;
                    }
                }
                // A 200 response when expecting 204 (or a 200 whose body lacks the
                // expected signature) is a classic transparent captive-portal hijack.
                let url = probe
                    .location
                    .map(LoginUrl::from_str_trunc)
                    .or_else(|| extract_meta_refresh_url(probe.body))
                    .unwrap_or(LoginUrl::EMPTY);
                PortalState::CaptivePortal { login_url: url }
            }
            // 4xx/5xx (other than 511) treated as offline/unreachable probe.
            _ => PortalState::Offline,
        }
    }
}

fn trim_ascii_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&first) = s.first() {
        if first.is_ascii_whitespace() {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = s.last() {
        if last.is_ascii_whitespace() {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}

fn find_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    if needle_lower.is_empty() || needle_lower.len() > haystack.len() {
        return None;
    }
    let mut i = 0;
    while i + needle_lower.len() <= haystack.len() {
        let mut matched = true;
        let mut j = 0;
        while j < needle_lower.len() {
            if haystack[i + j].to_ascii_lowercase() != needle_lower[j] {
                matched = false;
                break;
            }
            j += 1;
        }
        if matched {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Extracts URL from HTML `<meta http-equiv="refresh" content="0;url=...">`.
fn extract_meta_refresh_url(body: &[u8]) -> Option<LoginUrl> {
    let idx = find_ascii_case_insensitive(body, b"url=")?;
    let rest = &body[idx + 4..];
    let rest = trim_ascii_bytes(rest);
    let mut end = 0;
    while end < rest.len() {
        let b = rest[end];
        if b == b'"' || b == b'\'' || b == b'>' || b.is_ascii_whitespace() {
            break;
        }
        end += 1;
    }
    if end == 0 {
        return None;
    }
    let s = core::str::from_utf8(&rest[..end]).ok()?;
    Some(LoginUrl::from_str_trunc(s))
}

/// Minimal `no_std` HTTP/1.x response parser extracting status code, optional
/// `Location` header, and body slice.
fn parse_http_response(raw: &[u8]) -> Option<(u16, Option<&str>, &[u8])> {
    let (header_block, body) = if let Some(pos) = find_subslice(raw, b"\r\n\r\n") {
        (&raw[..pos], &raw[pos + 4..])
    } else if let Some(pos) = find_subslice(raw, b"\n\n") {
        (&raw[..pos], &raw[pos + 2..])
    } else {
        (raw, &[][..])
    };

    let header_str = core::str::from_utf8(header_block).ok()?;
    let mut lines = header_str.lines();
    let status_line = lines.next()?;
    let mut parts = status_line.split_whitespace();
    let proto = parts.next()?;
    if !proto.starts_with("HTTP/") {
        return None;
    }
    let status_str = parts.next()?;
    let status: u16 = status_str.parse().ok()?;

    let mut location: Option<&str> = None;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("location") {
                location = Some(val.trim());
                break;
            }
        }
    }
    Some((status, location, body))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut i = 0;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

// ============================================================================
// Interface Auto-Switcher & Trusted-SSID Profile Memory
// ============================================================================

/// Physical / logical transport class of a network interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkKind {
    Ethernet = 0,
    WiFi = 1,
    Tether = 2,
}

/// Live telemetry and portal state for one candidate network interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InterfaceCandidate {
    pub id: u8,
    pub kind: LinkKind,
    pub link_up: bool,
    /// Received signal strength in dBm for WiFi (e.g. `-45` strong, `-85` weak).
    pub rssi_dbm: i8,
    pub portal_state: PortalState,
    ssid: [u8; MAX_SSID_LEN],
    ssid_len: u8,
}

impl InterfaceCandidate {
    pub const EMPTY: Self = Self {
        id: 0,
        kind: LinkKind::Ethernet,
        link_up: false,
        rssi_dbm: -100,
        portal_state: PortalState::Offline,
        ssid: [0; MAX_SSID_LEN],
        ssid_len: 0,
    };

    /// Builds an Ethernet candidate.
    pub const fn ethernet(id: u8, link_up: bool, portal_state: PortalState) -> Self {
        Self {
            id,
            kind: LinkKind::Ethernet,
            link_up,
            rssi_dbm: 0,
            portal_state,
            ssid: [0; MAX_SSID_LEN],
            ssid_len: 0,
        }
    }

    /// Builds a WiFi candidate with SSID and RSSI (dBm).
    pub fn wifi(
        id: u8,
        link_up: bool,
        rssi_dbm: i8,
        portal_state: PortalState,
        ssid: &str,
    ) -> Self {
        let mut c = Self {
            id,
            kind: LinkKind::WiFi,
            link_up,
            rssi_dbm,
            portal_state,
            ssid: [0; MAX_SSID_LEN],
            ssid_len: 0,
        };
        let bytes = ssid.as_bytes();
        let n = if bytes.len() > MAX_SSID_LEN {
            MAX_SSID_LEN
        } else {
            bytes.len()
        };
        c.ssid[..n].copy_from_slice(&bytes[..n]);
        c.ssid_len = n as u8;
        c
    }

    /// Builds a USB/Bluetooth tether candidate.
    pub const fn tether(id: u8, link_up: bool, portal_state: PortalState) -> Self {
        Self {
            id,
            kind: LinkKind::Tether,
            link_up,
            rssi_dbm: 0,
            portal_state,
            ssid: [0; MAX_SSID_LEN],
            ssid_len: 0,
        }
    }

    #[inline]
    pub fn ssid_str(&self) -> &str {
        core::str::from_utf8(&self.ssid[..self.ssid_len as usize]).unwrap_or("")
    }
}

/// Remembered trusted-SSID profile entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustedSsidProfile {
    valid: bool,
    ssid: [u8; MAX_SSID_LEN],
    ssid_len: u8,
    pub auto_join: bool,
    pub last_seen_ms: u64,
    pub connect_count: u32,
}

impl TrustedSsidProfile {
    const EMPTY: Self = Self {
        valid: false,
        ssid: [0; MAX_SSID_LEN],
        ssid_len: 0,
        auto_join: true,
        last_seen_ms: 0,
        connect_count: 0,
    };

    #[inline]
    pub fn ssid_bytes(&self) -> &[u8] {
        &self.ssid[..self.ssid_len as usize]
    }
}

/// Explanation for an interface arbitration outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SwitchReason {
    NoChange = 0,
    InitialSelection = 1,
    HigherPriority = 2,
    EmergencyFailover = 3,
    AllOffline = 4,
    HeldByHysteresis = 5,
    HeldByDwell = 6,
}

/// Output of [`LinkArbiter::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArbiterDecision {
    pub active_id: Option<u8>,
    pub switched: bool,
    pub score: u32,
    pub reason: SwitchReason,
}

/// Scores active interfaces (`Ethernet > WiFi(RSSI) > Tether`) with hysteresis
/// and trusted-SSID profile memory.
pub struct LinkArbiter {
    slots: [Option<InterfaceCandidate>; MAX_INTERFACES],
    trusted_ssids: [TrustedSsidProfile; MAX_TRUSTED_SSIDS],
    active_id: Option<u8>,
    last_switch_ms: u64,
    switch_margin: u32,
    min_dwell_ms: u64,
    switch_count: u64,
}

impl Default for LinkArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkArbiter {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_INTERFACES],
            trusted_ssids: [TrustedSsidProfile::EMPTY; MAX_TRUSTED_SSIDS],
            active_id: None,
            last_switch_ms: 0,
            switch_margin: DEFAULT_SWITCH_MARGIN,
            min_dwell_ms: DEFAULT_MIN_DWELL_MS,
            switch_count: 0,
        }
    }

    /// Configures hysteresis margin and minimum dwell time (ms).
    pub fn set_hysteresis(&mut self, switch_margin: u32, min_dwell_ms: u64) {
        self.switch_margin = switch_margin;
        self.min_dwell_ms = min_dwell_ms;
    }

    /// Inserts or updates a candidate interface by `candidate.id`.
    pub fn upsert_interface(&mut self, candidate: InterfaceCandidate) -> bool {
        let mut free_idx = None;
        let mut i = 0;
        while i < MAX_INTERFACES {
            match self.slots[i] {
                Some(existing) if existing.id == candidate.id => {
                    self.slots[i] = Some(candidate);
                    return true;
                }
                None if free_idx.is_none() => free_idx = Some(i),
                _ => {}
            }
            i += 1;
        }
        if let Some(idx) = free_idx {
            self.slots[idx] = Some(candidate);
            true
        } else {
            false
        }
    }

    /// Removes an interface from the arbiter (e.g. USB adapter unplugged).
    pub fn remove_interface(&mut self, id: u8) -> bool {
        let mut i = 0;
        while i < MAX_INTERFACES {
            if let Some(existing) = self.slots[i] {
                if existing.id == id {
                    self.slots[i] = None;
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    /// Remembers an SSID as trusted (evicting the least-recently-seen profile if
    /// all [`MAX_TRUSTED_SSIDS`] slots are full).
    pub fn trust_ssid(&mut self, ssid: &str, now_ms: u64) -> bool {
        let bytes = ssid.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_SSID_LEN {
            return false;
        }
        // Update existing profile if already present.
        let mut free_idx = None;
        let mut oldest_idx = 0usize;
        let mut oldest_ts = u64::MAX;
        let mut i = 0;
        while i < MAX_TRUSTED_SSIDS {
            if self.trusted_ssids[i].valid {
                if self.trusted_ssids[i].ssid_bytes() == bytes {
                    self.trusted_ssids[i].last_seen_ms = now_ms;
                    self.trusted_ssids[i].connect_count =
                        self.trusted_ssids[i].connect_count.saturating_add(1);
                    self.trusted_ssids[i].auto_join = true;
                    return true;
                }
                if self.trusted_ssids[i].last_seen_ms < oldest_ts {
                    oldest_ts = self.trusted_ssids[i].last_seen_ms;
                    oldest_idx = i;
                }
            } else if free_idx.is_none() {
                free_idx = Some(i);
            }
            i += 1;
        }
        let target = free_idx.unwrap_or(oldest_idx);
        let mut prof = TrustedSsidProfile::EMPTY;
        prof.valid = true;
        prof.ssid[..bytes.len()].copy_from_slice(bytes);
        prof.ssid_len = bytes.len() as u8;
        prof.auto_join = true;
        prof.last_seen_ms = now_ms;
        prof.connect_count = 1;
        self.trusted_ssids[target] = prof;
        true
    }

    /// Forgets a previously trusted SSID profile.
    pub fn forget_ssid(&mut self, ssid: &str) -> bool {
        let bytes = ssid.as_bytes();
        let mut i = 0;
        while i < MAX_TRUSTED_SSIDS {
            if self.trusted_ssids[i].valid && self.trusted_ssids[i].ssid_bytes() == bytes {
                self.trusted_ssids[i] = TrustedSsidProfile::EMPTY;
                return true;
            }
            i += 1;
        }
        false
    }

    /// Returns `true` if `ssid` is in trusted-SSID profile memory.
    pub fn is_trusted_ssid(&self, ssid: &str) -> bool {
        let bytes = ssid.as_bytes();
        if bytes.is_empty() {
            return false;
        }
        let mut i = 0;
        while i < MAX_TRUSTED_SSIDS {
            if self.trusted_ssids[i].valid && self.trusted_ssids[i].ssid_bytes() == bytes {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Counts currently stored trusted-SSID profiles.
    pub fn trusted_ssid_count(&self) -> usize {
        let mut count = 0;
        let mut i = 0;
        while i < MAX_TRUSTED_SSIDS {
            if self.trusted_ssids[i].valid {
                count += 1;
            }
            i += 1;
        }
        count
    }

    /// Computes the integer priority score for a candidate interface:
    /// - Offline or link-down -> `0`
    /// - Online Ethernet -> `1000`
    /// - Online WiFi -> `500 + rssi_bonus(0..=300) + trusted_bonus(0 or 40)` (`500..=840`)
    /// - Online Tether -> `350`
    /// - CaptivePortal -> penalized by `-700` (floored at `50`) so any `Online`
    ///   link outranks a captive-portal link while captive still beats `Offline`.
    pub fn score_candidate(&self, c: &InterfaceCandidate) -> u32 {
        if !c.link_up || c.portal_state == PortalState::Offline {
            return 0;
        }
        let base = match c.kind {
            LinkKind::Ethernet => 1000,
            LinkKind::WiFi => {
                // Map RSSI [-95 dBm .. -35 dBm] linearly to [0 .. 300] (5 pts per dBm).
                let clamped = if c.rssi_dbm < -95 {
                    -95i32
                } else if c.rssi_dbm > -35 {
                    -35i32
                } else {
                    c.rssi_dbm as i32
                };
                let rssi_bonus = ((clamped + 95) as u32) * 5;
                let trust_bonus = if self.is_trusted_ssid(c.ssid_str()) {
                    40
                } else {
                    0
                };
                500 + rssi_bonus + trust_bonus
            }
            LinkKind::Tether => 350,
        };

        match c.portal_state {
            PortalState::Online => base,
            PortalState::CaptivePortal { .. } => {
                if base > 750 {
                    base - 700
                } else {
                    50
                }
            }
            PortalState::Offline => 0,
        }
    }

    /// Evaluates all candidates, applying hysteresis and dwell-time protection
    /// (with instant emergency failover), and returns the active interface choice.
    pub fn evaluate(&mut self, now_ms: u64) -> ArbiterDecision {
        let mut best: Option<(InterfaceCandidate, u32)> = None;
        let mut current: Option<(InterfaceCandidate, u32)> = None;

        let mut i = 0;
        while i < MAX_INTERFACES {
            if let Some(c) = self.slots[i] {
                let s = self.score_candidate(&c);
                if Some(c.id) == self.active_id {
                    current = Some((c, s));
                }
                if s > 0 {
                    let take = match best {
                        None => true,
                        Some((bc, bs)) => s > bs || (s == bs && c.id < bc.id),
                    };
                    if take {
                        best = Some((c, s));
                    }
                }
            }
            i += 1;
        }

        let Some((best_c, best_score)) = best else {
            let switched = self.active_id.is_some();
            self.active_id = None;
            if switched {
                self.last_switch_ms = now_ms;
                self.switch_count = self.switch_count.saturating_add(1);
            }
            return ArbiterDecision {
                active_id: None,
                switched,
                score: 0,
                reason: SwitchReason::AllOffline,
            };
        };

        // No current active link -> select best immediately.
        let Some((cur_c, cur_score)) = current else {
            self.active_id = Some(best_c.id);
            self.last_switch_ms = now_ms;
            self.switch_count = self.switch_count.saturating_add(1);
            return ArbiterDecision {
                active_id: Some(best_c.id),
                switched: true,
                score: best_score,
                reason: SwitchReason::InitialSelection,
            };
        };

        // Best is already active -> stay put.
        if best_c.id == cur_c.id {
            return ArbiterDecision {
                active_id: Some(cur_c.id),
                switched: false,
                score: cur_score,
                reason: SwitchReason::NoChange,
            };
        }

        // Emergency failover: active link went offline/down, OR active link is
        // trapped behind a captive portal while an Online alternative exists.
        let emergency = cur_score == 0
            || (matches!(cur_c.portal_state, PortalState::CaptivePortal { .. })
                && best_c.portal_state == PortalState::Online);
        if emergency {
            self.active_id = Some(best_c.id);
            self.last_switch_ms = now_ms;
            self.switch_count = self.switch_count.saturating_add(1);
            return ArbiterDecision {
                active_id: Some(best_c.id),
                switched: true,
                score: best_score,
                reason: SwitchReason::EmergencyFailover,
            };
        }

        // Hysteresis margin check: challenger must exceed current by switch_margin.
        if best_score < cur_score.saturating_add(self.switch_margin) {
            return ArbiterDecision {
                active_id: Some(cur_c.id),
                switched: false,
                score: cur_score,
                reason: SwitchReason::HeldByHysteresis,
            };
        }

        // Dwell-time check: prevent rapid ping-ponging across links.
        if now_ms.saturating_sub(self.last_switch_ms) < self.min_dwell_ms {
            return ArbiterDecision {
                active_id: Some(cur_c.id),
                switched: false,
                score: cur_score,
                reason: SwitchReason::HeldByDwell,
            };
        }

        self.active_id = Some(best_c.id);
        self.last_switch_ms = now_ms;
        self.switch_count = self.switch_count.saturating_add(1);
        ArbiterDecision {
            active_id: Some(best_c.id),
            switched: true,
            score: best_score,
            reason: SwitchReason::HigherPriority,
        }
    }

    #[inline]
    pub const fn active_id(&self) -> Option<u8> {
        self.active_id
    }

    #[inline]
    pub const fn switch_count(&self) -> u64 {
        self.switch_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_detector_classifies_online_redirect_hijack_and_offline() {
        let mut det = PortalDetector::new_204();

        // Standard 204 No Content -> Online.
        let s1 = det.analyze_raw_http(b"HTTP/1.1 204 No Content\r\n\r\n", 100);
        assert_eq!(s1, PortalState::Online);

        // 302 redirect to hotel login portal -> CaptivePortal with login_url.
        let s2 = det.analyze_raw_http(
            b"HTTP/1.1 302 Found\r\nLocation: https://wifi.hotel.local/login?next=1\r\n\r\n",
            200,
        );
        assert_eq!(
            s2,
            PortalState::CaptivePortal {
                login_url: LoginUrl::from_str_trunc("https://wifi.hotel.local/login?next=1"),
            }
        );

        // Transparent 200 HTML meta-refresh hijack when expecting 204 -> CaptivePortal.
        let s3 = det.analyze_raw_http(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<html><meta http-equiv=\"refresh\" content=\"0;url=http://10.0.0.1/splash\"></html>",
            300,
        );
        assert_eq!(
            s3,
            PortalState::CaptivePortal {
                login_url: LoginUrl::from_str_trunc("http://10.0.0.1/splash"),
            }
        );

        // Transport error / malformed -> Offline.
        let s4 = det.analyze_raw_http(b"", 400);
        assert_eq!(s4, PortalState::Offline);

        // 200 signature probe mode.
        let mut det200 = PortalDetector::new_200_signature("Success");
        let ok = det200.analyze_raw_http(
            b"HTTP/1.1 200 OK\r\n\r\n<HTML><HEAD><TITLE>Success</TITLE></HEAD><BODY>Success</BODY></HTML>",
            500,
        );
        assert_eq!(ok, PortalState::Online);
        let hijack = det200.analyze_raw_http(
            b"HTTP/1.1 200 OK\r\n\r\n<html>Please sign in to Airport WiFi</html>",
            600,
        );
        assert!(matches!(hijack, PortalState::CaptivePortal { .. }));
    }

    #[test]
    fn link_arbiter_orders_ethernet_over_wifi_over_tether_and_handles_failover() {
        let mut arb = LinkArbiter::new();
        arb.upsert_interface(InterfaceCandidate::tether(3, true, PortalState::Online));
        arb.upsert_interface(InterfaceCandidate::wifi(
            2,
            true,
            -55,
            PortalState::Online,
            "CoffeeShop",
        ));
        arb.upsert_interface(InterfaceCandidate::ethernet(1, true, PortalState::Online));

        // Ethernet wins initially.
        let d1 = arb.evaluate(1_000);
        assert_eq!(d1.active_id, Some(1));
        assert!(d1.switched);
        assert_eq!(d1.reason, SwitchReason::InitialSelection);

        // Ethernet unplugged -> immediate emergency failover to WiFi (even within dwell window).
        arb.upsert_interface(InterfaceCandidate::ethernet(1, false, PortalState::Offline));
        let d2 = arb.evaluate(1_500);
        assert_eq!(d2.active_id, Some(2));
        assert!(d2.switched);
        assert_eq!(d2.reason, SwitchReason::EmergencyFailover);

        // WiFi drops into CaptivePortal -> immediate failover to Online Tether!
        arb.upsert_interface(InterfaceCandidate::wifi(
            2,
            true,
            -55,
            PortalState::CaptivePortal {
                login_url: LoginUrl::from_str_trunc("http://portal.local"),
            },
            "CoffeeShop",
        ));
        let d3 = arb.evaluate(1_800);
        assert_eq!(d3.active_id, Some(3));
        assert!(d3.switched);
        assert_eq!(d3.reason, SwitchReason::EmergencyFailover);
    }

    #[test]
    fn hysteresis_and_dwell_prevent_wifi_flapping() {
        let mut arb = LinkArbiter::new();
        arb.set_hysteresis(50, 5_000);

        arb.upsert_interface(InterfaceCandidate::wifi(
            1,
            true,
            -60,
            PortalState::Online,
            "Office-5G",
        ));
        arb.upsert_interface(InterfaceCandidate::wifi(
            2,
            true,
            -58, // only +10 score points better -> within hysteresis margin (50)
            PortalState::Online,
            "Office-2G",
        ));

        let d0 = arb.evaluate(1_000);
        assert_eq!(d0.active_id, Some(2));

        // Interface 1 improves slightly (-54 vs -58 -> +20 pts < 50 margin) -> held by hysteresis.
        arb.upsert_interface(InterfaceCandidate::wifi(
            1,
            true,
            -54,
            PortalState::Online,
            "Office-5G",
        ));
        let d1 = arb.evaluate(10_000);
        assert_eq!(d1.active_id, Some(2));
        assert!(!d1.switched);
        assert_eq!(d1.reason, SwitchReason::HeldByHysteresis);

        // Interface 1 becomes much stronger (-40 -> +90 pts >= 50) but inside dwell window.
        arb.upsert_interface(InterfaceCandidate::wifi(
            1,
            true,
            -40,
            PortalState::Online,
            "Office-5G",
        ));
        let d2 = arb.evaluate(3_000);
        assert_eq!(d2.active_id, Some(2));
        assert!(!d2.switched);
        assert_eq!(d2.reason, SwitchReason::HeldByDwell);

        // After dwell time passes (1_000 + 5_000 = 6_000) -> switches cleanly to 1.
        let d3 = arb.evaluate(7_000);
        assert_eq!(d3.active_id, Some(1));
        assert!(d3.switched);
        assert_eq!(d3.reason, SwitchReason::HigherPriority);
    }

    #[test]
    fn trusted_ssid_profile_memory_boosts_score_and_evicts_lru() {
        let mut arb = LinkArbiter::new();
        assert!(arb.trust_ssid("HomeNet", 100));
        assert!(arb.is_trusted_ssid("HomeNet"));
        assert_eq!(arb.trusted_ssid_count(), 1);

        let trusted = InterfaceCandidate::wifi(1, true, -65, PortalState::Online, "HomeNet");
        let untrusted = InterfaceCandidate::wifi(2, true, -65, PortalState::Online, "GuestNet");
        assert!(arb.score_candidate(&trusted) > arb.score_candidate(&untrusted));

        // Fill all 16 slots and verify oldest ("HomeNet" at ts=100) is evicted on 17th insert.
        for i in 0..MAX_TRUSTED_SSIDS {
            let mut buf = [0u8; 8];
            buf[0] = b'S';
            buf[1] = b'S';
            buf[2] = b'I';
            buf[3] = b'D';
            buf[4] = b'-';
            buf[5] = b'a' + (i as u8);
            let name = core::str::from_utf8(&buf[..6]).unwrap();
            assert!(arb.trust_ssid(name, 200 + i as u64));
        }
        assert_eq!(arb.trusted_ssid_count(), MAX_TRUSTED_SSIDS);
        assert!(!arb.is_trusted_ssid("HomeNet"));
        assert!(arb.forget_ssid("SSID-a"));
        assert!(!arb.is_trusted_ssid("SSID-a"));
        assert_eq!(arb.trusted_ssid_count(), MAX_TRUSTED_SSIDS - 1);
    }
}
