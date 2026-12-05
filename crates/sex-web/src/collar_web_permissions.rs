// SPDX-License-Identifier: GPL-3.0-only
//! Collar Capability-Gated Web Permissions Broker (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`)
//! for Kaleidoscope.
//!
//! Bridges the W3C Permissions API to SexOS Collar capabilities with strict origin/tab isolation,
//! privacy-shutter enforcement (shutter state is reported by the caller), background-tab capture auto-revocation, and a
//! tamper-evident hash-chained audit ring:
//!
//! - **W3C Permissions API -> Collar Capability Mapper** ([`WebPermission`], [`CollarCapability`],
//!   [`GrantScope`], [`CollarWebToken`], [`CollarWebPermissionsBroker`]):
//!   - Maps W3C permissions (`Camera`, `Microphone`, `Geolocation`, `Notifications`,
//!     `ClipboardRead`, `ClipboardWrite`, `Usb`, `Midi`, `WebXr`, `PersistentStorage`,
//!     `ScreenWakeLock`) to SexOS Collar capabilities.
//!   - Enforces **Secure Context** (`https://` or `localhost` / loopback) unconditionally for
//!     sensitive permissions (`Camera`, `Microphone`, `Geolocation`, `ClipboardRead`, `Usb`,
//!     `WebXr`, plus screen capture).
//!   - Supports per-origin grant scopes: `AllowOnce` (single-use), `AllowSession` (pruned on
//!     tab or browser close), `AllowAlways`, `Deny`, and `Prompt`.
//!   - Mints HMAC-SHA256 signed, nonce-bound [`CollarWebToken`]s tied to `(origin, permission,
//!     tab_id)` with TTL enforcement to prevent confused-deputy token reuse across origins or tabs.
//! - **Privacy Shutter & Background-Tab Auto-Revocation** ([`PrivacyIndicatorState`],
//!   [`TabVisibility`], [`MediaStreamKind`], [`CollarWebPermissionsBroker::on_tab_visibility_change`]):
//!   - Automatically suspends active `Camera` and `Microphone` streams when a tab moves to the
//!     background (unless explicitly opted into active call mode).
//!   - Immediately cuts off all active `Camera` and `Microphone` streams and prunes active tokens
//!     when the Collar privacy shutter is reported engaged.
//!   - Exposes live [`PrivacyIndicatorState`] (`camera_active`, `mic_active`,
//!     `screen_share_active`, `active_origins`) for the Silk-Shell status bar LED pill.
//! - **Tamper-Evident Audit Ring** ([`PermissionAuditRing`], [`AuditEntry`], [`AuditAction`]):
//!   - Bounded ring buffer recording every prompt, grant (`graft`), denial, revocation (`prune`),
//!     token mint/check, stream lifecycle event, and hardware shutter change with SHA-256 hash
//!     chaining (`prev_hash -> entry_hash`) for tamper detection.

#![forbid(unsafe_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Default token time-to-live in milliseconds (5 minutes).
pub const DEFAULT_TOKEN_TTL_MS: u64 = 300_000;
/// Default maximum entries retained in [`PermissionAuditRing`].
pub const DEFAULT_AUDIT_RING_CAPACITY: usize = 256;
/// Default maximum issued token IDs tracked before oldest-first pruning.
pub const DEFAULT_MAX_TRACKED_TOKENS: usize = 4_096;
/// Genesis `prev_hash` for the first entry in [`PermissionAuditRing`].
pub const AUDIT_GENESIS_HASH: [u8; 32] = [0u8; 32];

// ============================================================================
// Pure `no_std` SHA-256 & HMAC-SHA256 (zero external deps, zero unsafe)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

const SHA256_H0: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[derive(Clone)]
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self { state: SHA256_H0, buffer: [0u8; 64], buf_len: 0, total_len: 0 }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            if data.len() < need {
                self.buffer[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buffer[self.buf_len..64].copy_from_slice(&data[..need]);
            let block = self.buffer;
            self.compress(&block);
            self.buf_len = 0;
            data = &data[need..];
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            for b in &mut self.buffer[self.buf_len..64] { *b = 0; }
            let block = self.buffer;
            self.compress(&block);
            self.buf_len = 0;
        }
        for b in &mut self.buffer[self.buf_len..56] { *b = 0; }
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(SHA256_K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }
}

fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..32 {
        ipad[i] ^= key[i];
        opad[i] ^= key[i];
    }
    let mut inner = Sha256::new();
    inner.update(&ipad);
    inner.update(msg);
    let inner_digest = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(&opad);
    outer.update(&inner_digest);
    outer.finalize()
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 { diff |= a[i] ^ b[i]; }
    diff == 0
}

// ============================================================================
// Origin Normalization & Secure Context Enforcement
// ============================================================================

/// Normalizes a web origin string to lowercase `scheme://host[:port]` without trailing slashes.
pub fn normalize_origin(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    let Some(scheme_sep) = trimmed.find("://") else {
        return trimmed.to_ascii_lowercase();
    };
    let scheme = trimmed[..scheme_sep].to_ascii_lowercase();
    let rest = &trimmed[scheme_sep + 3..];
    let auth_end = rest.find(|c| c == '/' || c == '?' || c == '#').unwrap_or(rest.len());
    let authority = rest[..auth_end].to_ascii_lowercase();
    let mut out = String::with_capacity(scheme.len() + 3 + authority.len());
    out.push_str(&scheme);
    out.push_str("://");
    out.push_str(&authority);
    out
}

/// Returns `true` if `origin` qualifies as a W3C Secure Context (`https://`, `localhost`,
/// `*.localhost`, or loopback `127.0.0.1` / `[::1]`).
pub fn is_secure_context(origin: &str) -> bool {
    let norm = normalize_origin(origin);
    let Some(scheme_sep) = norm.find("://") else { return false; };
    let scheme = &norm[..scheme_sep];
    let authority = &norm[scheme_sep + 3..];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = extract_host(authority);
    if scheme == "https" {
        return !host.is_empty();
    }
    if scheme == "http" {
        return host == "localhost"
            || host.ends_with(".localhost")
            || host == "127.0.0.1"
            || host == "[::1]";
    }
    false
}

fn extract_host(authority: &str) -> &str {
    if authority.starts_with('[') {
        if let Some(close) = authority.find(']') {
            let after = &authority[close + 1..];
            if after.is_empty() || after.starts_with(':') {
                return &authority[..=close];
            }
        }
        return "";
    }
    match authority.find(':') {
        Some(idx) => &authority[..idx],
        None => authority,
    }
}

// ============================================================================
// W3C Permissions API -> SexOS Collar Capability Types
// ============================================================================

/// W3C Permissions API permission descriptors managed by Kaleidoscope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum WebPermission {
    Camera = 1,
    Microphone = 2,
    Geolocation = 3,
    Notifications = 4,
    ClipboardRead = 5,
    ClipboardWrite = 6,
    Usb = 7,
    Midi = 8,
    WebXr = 9,
    PersistentStorage = 10,
    ScreenWakeLock = 11,
}

impl WebPermission {
    /// Returns the corresponding SexOS Collar capability for this web permission.
    pub const fn collar_capability(self) -> CollarCapability {
        match self {
            Self::Camera => CollarCapability::VideoCapture,
            Self::Microphone => CollarCapability::AudioCapture,
            Self::Geolocation => CollarCapability::LocationSensor,
            Self::Notifications => CollarCapability::NotificationBridge,
            Self::ClipboardRead => CollarCapability::ClipboardRead,
            Self::ClipboardWrite => CollarCapability::ClipboardWrite,
            Self::Usb => CollarCapability::UsbDevice,
            Self::Midi => CollarCapability::MidiDevice,
            Self::WebXr => CollarCapability::SpatialXr,
            Self::PersistentStorage => CollarCapability::PersistentQuota,
            Self::ScreenWakeLock => CollarCapability::PowerWakeLock,
        }
    }

    /// Returns `true` if this permission is sensitive and unconditionally requires a Secure
    /// Context (`https://` or `localhost`/loopback).
    pub const fn requires_secure_context(self) -> bool {
        matches!(
            self,
            Self::Camera | Self::Microphone | Self::Geolocation
                | Self::ClipboardRead | Self::Usb | Self::WebXr
        )
    }

    /// Returns `true` if this permission is gated by the hardware Collar privacy shutter.
    pub const fn gated_by_privacy_shutter(self) -> bool {
        matches!(self, Self::Camera | Self::Microphone)
    }

    /// Returns the canonical W3C permission name string.
    pub const fn as_w3c_name(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Geolocation => "geolocation",
            Self::Notifications => "notifications",
            Self::ClipboardRead => "clipboard-read",
            Self::ClipboardWrite => "clipboard-write",
            Self::Usb => "usb",
            Self::Midi => "midi",
            Self::WebXr => "xr-spatial-tracking",
            Self::PersistentStorage => "persistent-storage",
            Self::ScreenWakeLock => "screen-wake-lock",
        }
    }

    /// Parses a W3C permission descriptor name into a [`WebPermission`].
    pub fn from_w3c_name(name: &str) -> Option<Self> {
        match name {
            "camera" => Some(Self::Camera),
            "microphone" => Some(Self::Microphone),
            "geolocation" => Some(Self::Geolocation),
            "notifications" => Some(Self::Notifications),
            "clipboard-read" => Some(Self::ClipboardRead),
            "clipboard-write" => Some(Self::ClipboardWrite),
            "usb" => Some(Self::Usb),
            "midi" => Some(Self::Midi),
            "xr-spatial-tracking" | "webxr" => Some(Self::WebXr),
            "persistent-storage" => Some(Self::PersistentStorage),
            "screen-wake-lock" => Some(Self::ScreenWakeLock),
            _ => None,
        }
    }
}

/// SexOS Collar kernel/shell capability mapped from a [`WebPermission`] or capture stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum CollarCapability {
    VideoCapture = 1,
    AudioCapture = 2,
    DisplayCapture = 3,
    LocationSensor = 4,
    NotificationBridge = 5,
    ClipboardRead = 6,
    ClipboardWrite = 7,
    UsbDevice = 8,
    MidiDevice = 9,
    SpatialXr = 10,
    PersistentQuota = 11,
    PowerWakeLock = 12,
}

impl CollarCapability {
    /// Canonical SexOS Collar capability path used in policy inspection and Silk-Shell UI.
    pub const fn as_collar_path(self) -> &'static str {
        match self {
            Self::VideoCapture => "collar.media.camera",
            Self::AudioCapture => "collar.media.microphone",
            Self::DisplayCapture => "collar.media.screen_share",
            Self::LocationSensor => "collar.sensor.geolocation",
            Self::NotificationBridge => "collar.shell.notifications",
            Self::ClipboardRead => "collar.clipboard.read",
            Self::ClipboardWrite => "collar.clipboard.write",
            Self::UsbDevice => "collar.device.usb",
            Self::MidiDevice => "collar.device.midi",
            Self::SpatialXr => "collar.xr.spatial",
            Self::PersistentQuota => "collar.storage.persistent",
            Self::PowerWakeLock => "collar.power.wake_lock",
        }
    }
}

/// Per-origin grant scope in the Collar permissions store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum GrantScope {
    /// Consumed on single use (one token mint + verification, then pruned back to `Prompt`).
    AllowOnce = 1,
    /// Valid until the bound tab closes or the browser session ends.
    AllowSession = 2,
    /// Persistent origin grant until explicitly pruned by the user.
    AllowAlways = 3,
    /// Explicitly denied.
    Deny = 4,
    /// Unset / requires interactive user prompt.
    Prompt = 5,
}

/// W3C `PermissionState` surfaced to `navigator.permissions.query()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    Denied,
    Prompt,
}

/// Result of requesting a permission for `(origin, permission, tab_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionDecision {
    Granted(CollarWebToken),
    PromptRequired,
    Denied(DenyReason),
}

/// Reason a permission request or grant attempt was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DenyReason {
    InsecureContext = 1,
    ExplicitlyDenied = 2,
    HardwareShutterEngaged = 3,
}

/// Reason a permission grant or stream was pruned/revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum RevokeReason {
    AllowOnceConsumed = 1,
    TabClosed = 2,
    BrowserClosed = 3,
    TabBackgrounded = 4,
    HardwareShutterEngaged = 5,
    UserPruned = 6,
}

/// Errors returned when validating a [`CollarWebToken`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    InvalidSignature,
    OriginMismatch,
    TabMismatch,
    PermissionMismatch,
    Expired,
    Revoked,
    AlreadyConsumed,
    InsecureContext,
    HardwareShutterEngaged,
}

/// Signed, nonce-bound Collar capability token minted for a specific `(origin, permission, tab_id)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollarWebToken {
    pub token_id: u64,
    pub origin: String,
    pub permission: WebPermission,
    pub capability: CollarCapability,
    pub tab_id: u64,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub nonce: [u8; 16],
    pub single_use: bool,
    pub signature: [u8; 32],
}

impl CollarWebToken {
    fn signing_payload(&self) -> Vec<u8> {
        let origin_bytes = self.origin.as_bytes();
        let mut buf = Vec::with_capacity(64 + origin_bytes.len());
        buf.extend_from_slice(b"sexos.collar.web.token.v1");
        buf.extend_from_slice(&self.token_id.to_be_bytes());
        buf.extend_from_slice(&(origin_bytes.len() as u32).to_be_bytes());
        buf.extend_from_slice(origin_bytes);
        buf.push(self.permission as u8);
        buf.push(self.capability as u8);
        buf.extend_from_slice(&self.tab_id.to_be_bytes());
        buf.extend_from_slice(&self.issued_at_ms.to_be_bytes());
        buf.extend_from_slice(&self.expires_at_ms.to_be_bytes());
        buf.extend_from_slice(&self.nonce);
        buf.push(u8::from(self.single_use));
        buf
    }
}

// ============================================================================
// Hardware Privacy Shutter, Tab Visibility & Live Media Indicator State
// ============================================================================

/// Visibility state of a Kaleidoscope browser tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabVisibility {
    Foreground,
    Background,
}

/// Kind of live capture stream tracked for the Silk-Shell privacy LED pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum MediaStreamKind {
    Camera = 1,
    Microphone = 2,
    ScreenShare = 3,
}

impl MediaStreamKind {
    pub const fn collar_capability(self) -> CollarCapability {
        match self {
            Self::Camera => CollarCapability::VideoCapture,
            Self::Microphone => CollarCapability::AudioCapture,
            Self::ScreenShare => CollarCapability::DisplayCapture,
        }
    }

    pub const fn web_permission(self) -> Option<WebPermission> {
        match self {
            Self::Camera => Some(WebPermission::Camera),
            Self::Microphone => Some(WebPermission::Microphone),
            Self::ScreenShare => None,
        }
    }
}

/// Lifecycle state of an active media capture stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    Active,
    SuspendedBackground,
    RevokedShutter,
    Stopped,
}

/// Tracked media capture stream bound to a tab and origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMediaStream {
    pub stream_id: u64,
    pub tab_id: u64,
    pub origin: String,
    pub kind: MediaStreamKind,
    pub active_call_mode: bool,
    pub state: StreamState,
}

/// Errors when attempting to start a live media capture stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamStartError {
    InsecureContext,
    HardwareShutterEngaged,
    InvalidToken(TokenError),
    TabBackgrounded,
}

/// Live privacy indicator snapshot consumed by the Silk-Shell status bar LED pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivacyIndicatorState {
    pub camera_active: bool,
    pub mic_active: bool,
    pub screen_share_active: bool,
    pub active_origins: Vec<String>,
}

// ============================================================================
// Tamper-Evident Audit Ring (SHA-256 Hash Chain)
// ============================================================================

/// Action recorded in [`PermissionAuditRing`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditAction {
    Prompt,
    Grant { scope: GrantScope },
    Deny { reason: DenyReason },
    Revoke { reason: RevokeReason },
    TokenMint { token_id: u64 },
    TokenCheck { token_id: u64, allowed: bool },
    StreamStart { stream_id: u64, kind: MediaStreamKind },
    StreamSuspend { stream_id: u64, kind: MediaStreamKind },
    StreamRevoke { stream_id: u64, kind: MediaStreamKind },
    HardwareShutterChange { engaged: bool },
}

impl AuditAction {
    fn encode_into(&self, h: &mut Sha256) {
        match *self {
            Self::Prompt => h.update(&[1u8]),
            Self::Grant { scope } => h.update(&[2u8, scope as u8]),
            Self::Deny { reason } => h.update(&[3u8, reason as u8]),
            Self::Revoke { reason } => h.update(&[4u8, reason as u8]),
            Self::TokenMint { token_id } => {
                h.update(&[5u8]);
                h.update(&token_id.to_be_bytes());
            }
            Self::TokenCheck { token_id, allowed } => {
                h.update(&[6u8]);
                h.update(&token_id.to_be_bytes());
                h.update(&[u8::from(allowed)]);
            }
            Self::StreamStart { stream_id, kind } => {
                h.update(&[7u8]);
                h.update(&stream_id.to_be_bytes());
                h.update(&[kind as u8]);
            }
            Self::StreamSuspend { stream_id, kind } => {
                h.update(&[8u8]);
                h.update(&stream_id.to_be_bytes());
                h.update(&[kind as u8]);
            }
            Self::StreamRevoke { stream_id, kind } => {
                h.update(&[9u8]);
                h.update(&stream_id.to_be_bytes());
                h.update(&[kind as u8]);
            }
            Self::HardwareShutterChange { engaged } => h.update(&[10u8, u8::from(engaged)]),
        }
    }
}

/// Single tamper-evident entry in [`PermissionAuditRing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub origin: String,
    pub tab_id: Option<u64>,
    pub permission: Option<WebPermission>,
    pub action: AuditAction,
    pub prev_hash: [u8; 32],
    pub entry_hash: [u8; 32],
}

impl AuditEntry {
    /// Computes the canonical SHA-256 digest for this entry from `prev_hash` and all fields.
    pub fn compute_hash(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"sexos.collar.audit.v1");
        h.update(&self.prev_hash);
        h.update(&self.seq.to_be_bytes());
        h.update(&self.timestamp_ms.to_be_bytes());
        let origin_bytes = self.origin.as_bytes();
        h.update(&(origin_bytes.len() as u32).to_be_bytes());
        h.update(origin_bytes);
        match self.tab_id {
            Some(id) => { h.update(&[1u8]); h.update(&id.to_be_bytes()); }
            None => h.update(&[0u8]),
        }
        match self.permission {
            Some(p) => h.update(&[1u8, p as u8]),
            None => h.update(&[0u8]),
        }
        self.action.encode_into(&mut h);
        h.finalize()
    }
}

/// Tamper-detection failure returned by [`PermissionAuditRing::verify_chain`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditTamperError {
    BrokenChain { seq: u64 },
    HashMismatch { seq: u64 },
    SequenceGap { expected: u64, found: u64 },
}

/// Bounded ring buffer of hash-chained [`AuditEntry`] records.
#[derive(Debug, Clone)]
pub struct PermissionAuditRing {
    capacity: usize,
    entries: VecDeque<AuditEntry>,
    next_seq: u64,
    anchor_prev_hash: [u8; 32],
    last_hash: [u8; 32],
}

impl PermissionAuditRing {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: VecDeque::with_capacity(cap),
            next_seq: 1,
            anchor_prev_hash: AUDIT_GENESIS_HASH,
            last_hash: AUDIT_GENESIS_HASH,
        }
    }

    pub fn record(
        &mut self,
        timestamp_ms: u64,
        origin: &str,
        tab_id: Option<u64>,
        permission: Option<WebPermission>,
        action: AuditAction,
    ) -> &AuditEntry {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        let prev_hash = self.last_hash;
        let mut entry = AuditEntry {
            seq,
            timestamp_ms,
            origin: origin.to_string(),
            tab_id,
            permission,
            action,
            prev_hash,
            entry_hash: [0u8; 32],
        };
        entry.entry_hash = entry.compute_hash();
        self.last_hash = entry.entry_hash;
        if self.entries.len() == self.capacity {
            if let Some(evicted) = self.entries.pop_front() {
                self.anchor_prev_hash = evicted.entry_hash;
            }
        }
        self.entries.push_back(entry);
        self.entries.back().expect("ring non-empty after push")
    }

    /// Verifies the integrity of every retained entry and every `prev_hash -> entry_hash` link.
    pub fn verify_chain(&self) -> Result<(), AuditTamperError> {
        let mut expected_prev = self.anchor_prev_hash;
        let mut expected_seq: Option<u64> = None;
        for entry in &self.entries {
            if let Some(exp_seq) = expected_seq {
                if entry.seq != exp_seq {
                    return Err(AuditTamperError::SequenceGap { expected: exp_seq, found: entry.seq });
                }
            }
            if !ct_eq_32(&entry.prev_hash, &expected_prev) {
                return Err(AuditTamperError::BrokenChain { seq: entry.seq });
            }
            if !ct_eq_32(&entry.entry_hash, &entry.compute_hash()) {
                return Err(AuditTamperError::HashMismatch { seq: entry.seq });
            }
            expected_prev = entry.entry_hash;
            expected_seq = Some(entry.seq.wrapping_add(1));
        }
        if let Some(last) = self.entries.back() {
            if !ct_eq_32(&last.entry_hash, &self.last_hash) {
                return Err(AuditTamperError::HashMismatch { seq: last.seq });
            }
        }
        Ok(())
    }

    pub fn len(&self) -> usize { self.entries.len() }
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }
    pub fn capacity(&self) -> usize { self.capacity }
    pub fn iter(&self) -> impl Iterator<Item = &AuditEntry> { self.entries.iter() }
    pub fn latest(&self) -> Option<&AuditEntry> { self.entries.back() }
    pub fn head_hash(&self) -> [u8; 32] { self.last_hash }

    #[cfg(test)]
    fn entry_mut_for_test(&mut self, index: usize) -> Option<&mut AuditEntry> {
        self.entries.get_mut(index)
    }
}

// ============================================================================
// Collar Web Permissions Broker
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct GrantRecord {
    scope: GrantScope,
    bound_tab_id: Option<u64>,
    granted_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IssuedTokenMeta {
    tab_id: u64,
    permission: WebPermission,
    single_use: bool,
    consumed: bool,
    revoked: bool,
}

#[derive(Debug, Clone)]
struct NonceGenerator {
    state: u64,
}

impl NonceGenerator {
    fn new(seed_key: &[u8; 32]) -> Self {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for c in seed_key.chunks_exact(8) {
            let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
            s = (s ^ w).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        }
        Self { state: s }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_nonce(&mut self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&self.next_u64().to_be_bytes());
        out[8..].copy_from_slice(&self.next_u64().to_be_bytes());
        out
    }
}

/// Kaleidoscope's Collar Capability-Gated Web Permissions Broker.
pub struct CollarWebPermissionsBroker {
    signing_key: [u8; 32],
    nonce_gen: NonceGenerator,
    default_ttl_ms: u64,
    next_token_id: u64,
    next_stream_id: u64,
    origin_grants: BTreeMap<(String, WebPermission), GrantRecord>,
    tab_grants: BTreeMap<(u64, String, WebPermission), GrantRecord>,
    issued_tokens: BTreeMap<u64, IssuedTokenMeta>,
    token_fifo: VecDeque<u64>,
    max_tracked_tokens: usize,
    streams: BTreeMap<u64, ActiveMediaStream>,
    tab_visibility: BTreeMap<u64, TabVisibility>,
    camera_shutter_engaged: bool,
    mic_shutter_engaged: bool,
    audit_ring: PermissionAuditRing,
}

impl CollarWebPermissionsBroker {
    pub fn new(signing_key: [u8; 32]) -> Self {
        Self::with_config(
            signing_key,
            DEFAULT_TOKEN_TTL_MS,
            DEFAULT_AUDIT_RING_CAPACITY,
            DEFAULT_MAX_TRACKED_TOKENS,
        )
    }

    pub fn with_config(
        signing_key: [u8; 32],
        default_ttl_ms: u64,
        audit_capacity: usize,
        max_tracked_tokens: usize,
    ) -> Self {
        Self {
            signing_key,
            nonce_gen: NonceGenerator::new(&signing_key),
            default_ttl_ms: default_ttl_ms.max(1),
            next_token_id: 1,
            next_stream_id: 1,
            origin_grants: BTreeMap::new(),
            tab_grants: BTreeMap::new(),
            issued_tokens: BTreeMap::new(),
            token_fifo: VecDeque::new(),
            max_tracked_tokens: max_tracked_tokens.max(16),
            streams: BTreeMap::new(),
            tab_visibility: BTreeMap::new(),
            camera_shutter_engaged: false,
            mic_shutter_engaged: false,
            audit_ring: PermissionAuditRing::new(audit_capacity),
        }
    }

    pub fn audit_ring(&self) -> &PermissionAuditRing { &self.audit_ring }

    pub fn is_shutter_engaged_for(&self, permission: WebPermission) -> bool {
        match permission {
            WebPermission::Camera => self.camera_shutter_engaged,
            WebPermission::Microphone => self.mic_shutter_engaged,
            _ => false,
        }
    }

    pub fn is_hardware_shutter_engaged(&self) -> bool {
        self.camera_shutter_engaged && self.mic_shutter_engaged
    }

    /// Queries the W3C `PermissionState` for `(origin, permission, tab_id)`.
    pub fn query_permission(&self, origin: &str, permission: WebPermission, tab_id: u64) -> PermissionState {
        let norm = normalize_origin(origin);
        if (permission.requires_secure_context() && !is_secure_context(&norm))
            || self.is_shutter_engaged_for(permission)
        {
            return PermissionState::Denied;
        }
        match self.effective_scope(&norm, permission, tab_id) {
            GrantScope::AllowOnce | GrantScope::AllowSession | GrantScope::AllowAlways => PermissionState::Granted,
            GrantScope::Deny => PermissionState::Denied,
            GrantScope::Prompt => PermissionState::Prompt,
        }
    }

    /// Grafts (grants or updates) a per-origin permission scope.
    pub fn set_grant(
        &mut self,
        origin: &str,
        permission: WebPermission,
        scope: GrantScope,
        tab_id: Option<u64>,
        now_ms: u64,
    ) -> Result<(), DenyReason> {
        let norm = normalize_origin(origin);
        let is_allow = matches!(scope, GrantScope::AllowOnce | GrantScope::AllowSession | GrantScope::AllowAlways);
        if permission.requires_secure_context() && !is_secure_context(&norm) && is_allow {
            self.audit_ring.record(now_ms, &norm, tab_id, Some(permission), AuditAction::Deny { reason: DenyReason::InsecureContext });
            return Err(DenyReason::InsecureContext);
        }

        match scope {
            GrantScope::AllowOnce | GrantScope::AllowSession => {
                let rec = GrantRecord { scope, bound_tab_id: tab_id, granted_at_ms: now_ms };
                if let Some(tid) = tab_id {
                    self.tab_grants.insert((tid, norm.clone(), permission), rec);
                } else {
                    self.origin_grants.insert((norm.clone(), permission), rec);
                }
                self.audit_ring.record(now_ms, &norm, tab_id, Some(permission), AuditAction::Grant { scope });
            }
            GrantScope::AllowAlways => {
                self.origin_grants.insert((norm.clone(), permission), GrantRecord { scope, bound_tab_id: None, granted_at_ms: now_ms });
                self.audit_ring.record(now_ms, &norm, tab_id, Some(permission), AuditAction::Grant { scope });
            }
            GrantScope::Deny => {
                self.origin_grants.insert((norm.clone(), permission), GrantRecord { scope, bound_tab_id: None, granted_at_ms: now_ms });
                let keys: Vec<_> = self.tab_grants.keys().filter(|(_, o, p)| o == &norm && *p == permission).cloned().collect();
                for k in keys { self.tab_grants.remove(&k); }
                self.audit_ring.record(now_ms, &norm, tab_id, Some(permission), AuditAction::Deny { reason: DenyReason::ExplicitlyDenied });
            }
            GrantScope::Prompt => {
                self.prune_origin_permission(&norm, permission, tab_id, RevokeReason::UserPruned, now_ms);
            }
        }
        Ok(())
    }

    /// Requests a permission for `(origin, permission, tab_id)` and mints a signed [`CollarWebToken`].
    pub fn request_permission(&mut self, origin: &str, permission: WebPermission, tab_id: u64, now_ms: u64) -> PermissionDecision {
        self.request_permission_with_ttl(origin, permission, tab_id, self.default_ttl_ms, now_ms)
    }

    pub fn request_permission_with_ttl(
        &mut self,
        origin: &str,
        permission: WebPermission,
        tab_id: u64,
        ttl_ms: u64,
        now_ms: u64,
    ) -> PermissionDecision {
        let norm = normalize_origin(origin);
        if permission.requires_secure_context() && !is_secure_context(&norm) {
            self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(permission), AuditAction::Deny { reason: DenyReason::InsecureContext });
            return PermissionDecision::Denied(DenyReason::InsecureContext);
        }
        if self.is_shutter_engaged_for(permission) {
            self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(permission), AuditAction::Deny { reason: DenyReason::HardwareShutterEngaged });
            return PermissionDecision::Denied(DenyReason::HardwareShutterEngaged);
        }

        match self.effective_scope(&norm, permission, tab_id) {
            GrantScope::AllowOnce => {
                let removed_tab = self.tab_grants.remove(&(tab_id, norm.clone(), permission)).is_some();
                if !removed_tab {
                    if let Some(rec) = self.origin_grants.get(&(norm.clone(), permission)) {
                        if rec.scope == GrantScope::AllowOnce {
                            self.origin_grants.remove(&(norm.clone(), permission));
                        }
                    }
                }
                let token = self.mint_token(&norm, permission, tab_id, ttl_ms.max(1), true, now_ms);
                self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(permission), AuditAction::Revoke { reason: RevokeReason::AllowOnceConsumed });
                PermissionDecision::Granted(token)
            }
            GrantScope::AllowSession | GrantScope::AllowAlways => {
                PermissionDecision::Granted(self.mint_token(&norm, permission, tab_id, ttl_ms.max(1), false, now_ms))
            }
            GrantScope::Deny => {
                self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(permission), AuditAction::Deny { reason: DenyReason::ExplicitlyDenied });
                PermissionDecision::Denied(DenyReason::ExplicitlyDenied)
            }
            GrantScope::Prompt => {
                self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(permission), AuditAction::Prompt);
                PermissionDecision::PromptRequired
            }
        }
    }

    /// Validates a [`CollarWebToken`] against `(origin, permission, tab_id)`, HMAC signature,
    /// TTL, revocation state, single-use replay protection, and hardware privacy shutter state.
    pub fn verify_token(
        &mut self,
        token: &CollarWebToken,
        expected_origin: &str,
        expected_permission: WebPermission,
        expected_tab_id: u64,
        now_ms: u64,
    ) -> Result<(), TokenError> {
        let norm = normalize_origin(expected_origin);
        let res = self.verify_token_inner(token, &norm, expected_permission, expected_tab_id, now_ms);
        self.audit_ring.record(now_ms, &norm, Some(expected_tab_id), Some(expected_permission), AuditAction::TokenCheck { token_id: token.token_id, allowed: res.is_ok() });
        res
    }

    fn verify_token_inner(
        &mut self,
        token: &CollarWebToken,
        norm_expected: &str,
        expected_permission: WebPermission,
        expected_tab_id: u64,
        now_ms: u64,
    ) -> Result<(), TokenError> {
        let expected_sig = hmac_sha256(&self.signing_key, &token.signing_payload());
        if !ct_eq_32(&token.signature, &expected_sig) { return Err(TokenError::InvalidSignature); }
        if token.origin != norm_expected { return Err(TokenError::OriginMismatch); }
        if token.tab_id != expected_tab_id { return Err(TokenError::TabMismatch); }
        if token.permission != expected_permission || token.capability != expected_permission.collar_capability() {
            return Err(TokenError::PermissionMismatch);
        }
        if expected_permission.requires_secure_context() && !is_secure_context(norm_expected) {
            return Err(TokenError::InsecureContext);
        }
        if self.is_shutter_engaged_for(expected_permission) {
            return Err(TokenError::HardwareShutterEngaged);
        }
        if now_ms < token.issued_at_ms || now_ms >= token.expires_at_ms {
            return Err(TokenError::Expired);
        }
        let Some(meta) = self.issued_tokens.get_mut(&token.token_id) else {
            return Err(TokenError::Revoked);
        };
        if meta.revoked { return Err(TokenError::Revoked); }
        if meta.single_use {
            if meta.consumed { return Err(TokenError::AlreadyConsumed); }
            meta.consumed = true;
        }
        Ok(())
    }

    /// Starts a tracked live media capture stream (`Camera`, `Microphone`, or `ScreenShare`).
    pub fn start_media_stream(
        &mut self,
        origin: &str,
        tab_id: u64,
        kind: MediaStreamKind,
        token: Option<&CollarWebToken>,
        active_call_mode: bool,
        now_ms: u64,
    ) -> Result<u64, StreamStartError> {
        let norm = normalize_origin(origin);
        if !is_secure_context(&norm) {
            self.audit_ring.record(now_ms, &norm, Some(tab_id), kind.web_permission(), AuditAction::Deny { reason: DenyReason::InsecureContext });
            return Err(StreamStartError::InsecureContext);
        }
        if let Some(perm) = kind.web_permission() {
            if self.is_shutter_engaged_for(perm) {
                self.audit_ring.record(now_ms, &norm, Some(tab_id), Some(perm), AuditAction::Deny { reason: DenyReason::HardwareShutterEngaged });
                return Err(StreamStartError::HardwareShutterEngaged);
            }
            let Some(tok) = token else { return Err(StreamStartError::InvalidToken(TokenError::InvalidSignature)); };
            if let Err(err) = self.verify_token(tok, &norm, perm, tab_id, now_ms) {
                return Err(StreamStartError::InvalidToken(err));
            }
        }
        let vis = self.tab_visibility.get(&tab_id).copied().unwrap_or(TabVisibility::Foreground);
        if vis == TabVisibility::Background && !active_call_mode && matches!(kind, MediaStreamKind::Camera | MediaStreamKind::Microphone) {
            return Err(StreamStartError::TabBackgrounded);
        }
        let stream_id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(1);
        self.streams.insert(stream_id, ActiveMediaStream {
            stream_id, tab_id, origin: norm.clone(), kind, active_call_mode, state: StreamState::Active,
        });
        self.audit_ring.record(now_ms, &norm, Some(tab_id), kind.web_permission(), AuditAction::StreamStart { stream_id, kind });
        Ok(stream_id)
    }

    /// Explicitly stops a live media stream.
    pub fn stop_media_stream(&mut self, stream_id: u64, now_ms: u64) -> bool {
        let Some(stream) = self.streams.get_mut(&stream_id) else { return false; };
        if stream.state == StreamState::Stopped { return false; }
        stream.state = StreamState::Stopped;
        let (origin, tab_id, kind) = (stream.origin.clone(), stream.tab_id, stream.kind);
        self.audit_ring.record(now_ms, &origin, Some(tab_id), kind.web_permission(), AuditAction::StreamRevoke { stream_id, kind });
        true
    }

    /// Suspends active `Camera`/`Microphone` streams when a tab moves to background unless
    /// opted into `active_call_mode`. Returns IDs of suspended streams.
    pub fn on_tab_visibility_change(&mut self, tab_id: u64, visibility: TabVisibility, now_ms: u64) -> Vec<u64> {
        self.tab_visibility.insert(tab_id, visibility);
        if visibility == TabVisibility::Foreground { return Vec::new(); }
        let mut suspended = Vec::new();
        let mut events = Vec::new();
        for s in self.streams.values_mut() {
            if s.tab_id == tab_id && s.state == StreamState::Active && !s.active_call_mode
                && matches!(s.kind, MediaStreamKind::Camera | MediaStreamKind::Microphone)
            {
                s.state = StreamState::SuspendedBackground;
                suspended.push(s.stream_id);
                events.push((s.origin.clone(), s.stream_id, s.kind));
            }
        }
        for (origin, stream_id, kind) in events {
            self.audit_ring.record(now_ms, &origin, Some(tab_id), kind.web_permission(), AuditAction::StreamSuspend { stream_id, kind });
        }
        suspended
    }

    /// Engages or releases the hardware Collar privacy shutter for both camera and microphone.
    pub fn set_hardware_privacy_shutter(&mut self, engaged: bool, now_ms: u64) -> Vec<u64> {
        self.camera_shutter_engaged = engaged;
        self.mic_shutter_engaged = engaged;
        self.audit_ring.record(now_ms, "collar://hardware-shutter", None, None, AuditAction::HardwareShutterChange { engaged });
        if engaged { self.enforce_shutter_cutoff(true, true, now_ms) } else { Vec::new() }
    }

    /// Engages or releases the camera-only hardware privacy shutter.
    pub fn set_camera_shutter(&mut self, engaged: bool, now_ms: u64) -> Vec<u64> {
        self.camera_shutter_engaged = engaged;
        self.audit_ring.record(now_ms, "collar://hardware-shutter/camera", None, Some(WebPermission::Camera), AuditAction::HardwareShutterChange { engaged });
        if engaged { self.enforce_shutter_cutoff(true, false, now_ms) } else { Vec::new() }
    }

    /// Engages or releases the microphone-only hardware privacy shutter.
    pub fn set_microphone_shutter(&mut self, engaged: bool, now_ms: u64) -> Vec<u64> {
        self.mic_shutter_engaged = engaged;
        self.audit_ring.record(now_ms, "collar://hardware-shutter/microphone", None, Some(WebPermission::Microphone), AuditAction::HardwareShutterChange { engaged });
        if engaged { self.enforce_shutter_cutoff(false, true, now_ms) } else { Vec::new() }
    }

    fn enforce_shutter_cutoff(&mut self, cut_cam: bool, cut_mic: bool, now_ms: u64) -> Vec<u64> {
        let mut cut = Vec::new();
        let mut events = Vec::new();
        for s in self.streams.values_mut() {
            let matches_kind = (cut_cam && s.kind == MediaStreamKind::Camera)
                || (cut_mic && s.kind == MediaStreamKind::Microphone);
            if matches_kind && matches!(s.state, StreamState::Active | StreamState::SuspendedBackground) {
                s.state = StreamState::RevokedShutter;
                cut.push(s.stream_id);
                events.push((s.origin.clone(), s.tab_id, s.stream_id, s.kind));
            }
        }
        for meta in self.issued_tokens.values_mut() {
            if (cut_cam && meta.permission == WebPermission::Camera)
                || (cut_mic && meta.permission == WebPermission::Microphone)
            {
                meta.revoked = true;
            }
        }
        for (origin, tab_id, stream_id, kind) in events {
            self.audit_ring.record(now_ms, &origin, Some(tab_id), kind.web_permission(), AuditAction::StreamRevoke { stream_id, kind });
        }
        cut
    }

    /// Prunes tab-scoped grants, active streams, and tokens bound to `tab_id` on tab close.
    pub fn on_tab_closed(&mut self, tab_id: u64, now_ms: u64) {
        self.tab_visibility.remove(&tab_id);
        let tab_keys: Vec<_> = self.tab_grants.keys().filter(|(tid, _, _)| *tid == tab_id).cloned().collect();
        for key in tab_keys {
            if self.tab_grants.remove(&key).is_some() {
                self.audit_ring.record(now_ms, &key.1, Some(tab_id), Some(key.2), AuditAction::Revoke { reason: RevokeReason::TabClosed });
            }
        }
        for meta in self.issued_tokens.values_mut() {
            if meta.tab_id == tab_id { meta.revoked = true; }
        }
        let mut stopped = Vec::new();
        for s in self.streams.values_mut() {
            if s.tab_id == tab_id && s.state != StreamState::Stopped {
                s.state = StreamState::Stopped;
                stopped.push((s.origin.clone(), s.stream_id, s.kind));
            }
        }
        for (origin, stream_id, kind) in stopped {
            self.audit_ring.record(now_ms, &origin, Some(tab_id), kind.web_permission(), AuditAction::StreamRevoke { stream_id, kind });
        }
    }

    /// Prunes all session/once grants, active streams, and tokens when the browser closes.
    pub fn on_browser_close(&mut self, now_ms: u64) {
        let tab_keys: Vec<_> = self.tab_grants.keys().cloned().collect();
        for key in tab_keys {
            self.tab_grants.remove(&key);
            self.audit_ring.record(now_ms, &key.1, Some(key.0), Some(key.2), AuditAction::Revoke { reason: RevokeReason::BrowserClosed });
        }
        let session_keys: Vec<_> = self.origin_grants.iter()
            .filter(|(_, r)| matches!(r.scope, GrantScope::AllowSession | GrantScope::AllowOnce))
            .map(|(k, _)| k.clone()).collect();
        for key in session_keys {
            self.origin_grants.remove(&key);
            self.audit_ring.record(now_ms, &key.0, None, Some(key.1), AuditAction::Revoke { reason: RevokeReason::BrowserClosed });
        }
        for meta in self.issued_tokens.values_mut() { meta.revoked = true; }
        let mut stopped = Vec::new();
        for s in self.streams.values_mut() {
            if s.state != StreamState::Stopped {
                s.state = StreamState::Stopped;
                stopped.push((s.origin.clone(), s.tab_id, s.stream_id, s.kind));
            }
        }
        for (origin, tab_id, stream_id, kind) in stopped {
            self.audit_ring.record(now_ms, &origin, Some(tab_id), kind.web_permission(), AuditAction::StreamRevoke { stream_id, kind });
        }
        self.tab_visibility.clear();
    }

    /// Computes the live [`PrivacyIndicatorState`] for the Silk-Shell status bar LED pill.
    pub fn privacy_indicator_state(&self) -> PrivacyIndicatorState {
        let (mut camera_active, mut mic_active, mut screen_share_active) = (false, false, false);
        let mut origins = BTreeSet::new();
        for s in self.streams.values() {
            if s.state == StreamState::Active {
                match s.kind {
                    MediaStreamKind::Camera => camera_active = true,
                    MediaStreamKind::Microphone => mic_active = true,
                    MediaStreamKind::ScreenShare => screen_share_active = true,
                }
                origins.insert(s.origin.clone());
            }
        }
        PrivacyIndicatorState { camera_active, mic_active, screen_share_active, active_origins: origins.into_iter().collect() }
    }

    pub fn stream(&self, stream_id: u64) -> Option<&ActiveMediaStream> { self.streams.get(&stream_id) }

    pub fn prune_grant(&mut self, origin: &str, permission: WebPermission, tab_id: Option<u64>, now_ms: u64) {
        let norm = normalize_origin(origin);
        self.prune_origin_permission(&norm, permission, tab_id, RevokeReason::UserPruned, now_ms);
    }

    fn prune_origin_permission(&mut self, norm_origin: &str, permission: WebPermission, tab_id: Option<u64>, reason: RevokeReason, now_ms: u64) {
        if let Some(tid) = tab_id {
            self.tab_grants.remove(&(tid, norm_origin.to_string(), permission));
        } else {
            self.origin_grants.remove(&(norm_origin.to_string(), permission));
            let keys: Vec<_> = self.tab_grants.keys().filter(|(_, o, p)| o == norm_origin && *p == permission).cloned().collect();
            for k in keys { self.tab_grants.remove(&k); }
        }
        self.audit_ring.record(now_ms, norm_origin, tab_id, Some(permission), AuditAction::Revoke { reason });
    }

    fn effective_scope(&self, norm_origin: &str, permission: WebPermission, tab_id: u64) -> GrantScope {
        if let Some(rec) = self.tab_grants.get(&(tab_id, norm_origin.to_string(), permission)) {
            return rec.scope;
        }
        if let Some(rec) = self.origin_grants.get(&(norm_origin.to_string(), permission)) {
            return rec.scope;
        }
        GrantScope::Prompt
    }

    fn mint_token(&mut self, norm_origin: &str, permission: WebPermission, tab_id: u64, ttl_ms: u64, single_use: bool, now_ms: u64) -> CollarWebToken {
        let token_id = self.next_token_id;
        self.next_token_id = self.next_token_id.wrapping_add(1);
        let nonce = self.nonce_gen.next_nonce();
        let mut token = CollarWebToken {
            token_id,
            origin: norm_origin.to_string(),
            permission,
            capability: permission.collar_capability(),
            tab_id,
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
            nonce,
            single_use,
            signature: [0u8; 32],
        };
        token.signature = hmac_sha256(&self.signing_key, &token.signing_payload());
        if self.token_fifo.len() >= self.max_tracked_tokens {
            if let Some(oldest_id) = self.token_fifo.pop_front() {
                self.issued_tokens.remove(&oldest_id);
            }
        }
        self.token_fifo.push_back(token_id);
        self.issued_tokens.insert(token_id, IssuedTokenMeta { tab_id, permission, single_use, consumed: false, revoked: false });
        self.audit_ring.record(now_ms, norm_origin, Some(tab_id), Some(permission), AuditAction::TokenMint { token_id });
        token
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn test_key() -> [u8; 32] {
        *b"Kaleidoscope-Collar-W34-L5-Key!1"
    }

    #[test]
    fn test_insecure_http_origin_unconditionally_denied_sensitive_permissions() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let sensitive = [
            WebPermission::Camera, WebPermission::Microphone, WebPermission::Geolocation,
            WebPermission::ClipboardRead, WebPermission::Usb, WebPermission::WebXr,
        ];
        for &perm in &sensitive {
            assert_eq!(
                broker.set_grant("http://insecure.example.com", perm, GrantScope::AllowAlways, None, 1_000),
                Err(DenyReason::InsecureContext)
            );
            assert_eq!(broker.query_permission("http://insecure.example.com", perm, 1), PermissionState::Denied);
            assert_eq!(
                broker.request_permission("http://insecure.example.com", perm, 1, 1_001),
                PermissionDecision::Denied(DenyReason::InsecureContext)
            );
        }
        assert!(!is_secure_context("http://localhost.evil.example"));
        assert!(is_secure_context("http://localhost:8080"));
        assert!(is_secure_context("http://127.0.0.1:3000"));
        assert!(is_secure_context("http://[::1]:5173"));
        assert!(is_secure_context("https://meet.example.com"));
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_allow_once_single_use_consumption_and_replay_rejection() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://photo.example.com";
        broker.set_grant(origin, WebPermission::Camera, GrantScope::AllowOnce, Some(7), 2_000).unwrap();

        let token = match broker.request_permission(origin, WebPermission::Camera, 7, 2_010) {
            PermissionDecision::Granted(tok) => tok,
            other => panic!("expected Granted, got {:?}", other),
        };
        assert!(token.single_use);
        assert_eq!(token.capability, CollarCapability::VideoCapture);
        assert_eq!(broker.request_permission(origin, WebPermission::Camera, 7, 2_015), PermissionDecision::PromptRequired);
        assert_eq!(broker.verify_token(&token, origin, WebPermission::Camera, 7, 2_020), Ok(()));
        assert_eq!(broker.verify_token(&token, origin, WebPermission::Camera, 7, 2_025), Err(TokenError::AlreadyConsumed));
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_allow_session_tab_close_and_browser_close_revocation() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://docs.example.com";
        broker.set_grant(origin, WebPermission::ClipboardRead, GrantScope::AllowSession, Some(10), 3_000).unwrap();
        broker.set_grant(origin, WebPermission::Notifications, GrantScope::AllowAlways, None, 3_001).unwrap();

        let tok = match broker.request_permission(origin, WebPermission::ClipboardRead, 10, 3_010) {
            PermissionDecision::Granted(t) => t,
            other => panic!("expected Granted, got {:?}", other),
        };
        assert_eq!(broker.verify_token(&tok, origin, WebPermission::ClipboardRead, 10, 3_020), Ok(()));

        broker.on_tab_closed(10, 3_050);
        assert_eq!(broker.query_permission(origin, WebPermission::ClipboardRead, 10), PermissionState::Prompt);
        assert_eq!(broker.verify_token(&tok, origin, WebPermission::ClipboardRead, 10, 3_060), Err(TokenError::Revoked));

        broker.set_grant(origin, WebPermission::Midi, GrantScope::AllowSession, None, 3_070).unwrap();
        broker.on_browser_close(3_100);
        assert_eq!(broker.query_permission(origin, WebPermission::Midi, 11), PermissionState::Prompt);
        assert_eq!(broker.query_permission(origin, WebPermission::Notifications, 11), PermissionState::Granted);
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_cross_origin_and_cross_tab_token_rejection() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin_a = "https://app-a.example.com";
        let origin_b = "https://evil-b.example.com";
        broker.set_grant(origin_a, WebPermission::Geolocation, GrantScope::AllowSession, Some(42), 4_000).unwrap();

        let tok = match broker.request_permission(origin_a, WebPermission::Geolocation, 42, 4_010) {
            PermissionDecision::Granted(t) => t,
            other => panic!("expected Granted, got {:?}", other),
        };
        assert_eq!(broker.verify_token(&tok, origin_b, WebPermission::Geolocation, 42, 4_020), Err(TokenError::OriginMismatch));
        assert_eq!(broker.verify_token(&tok, origin_a, WebPermission::Geolocation, 99, 4_021), Err(TokenError::TabMismatch));
        assert_eq!(broker.verify_token(&tok, origin_a, WebPermission::Usb, 42, 4_022), Err(TokenError::PermissionMismatch));

        let mut tampered = tok.clone();
        tampered.tab_id = 99;
        assert_eq!(broker.verify_token(&tampered, origin_a, WebPermission::Geolocation, 99, 4_023), Err(TokenError::InvalidSignature));
        assert_eq!(broker.verify_token(&tok, origin_a, WebPermission::Geolocation, 42, 4_024), Ok(()));
    }

    #[test]
    fn test_token_ttl_expiry() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://xr.example.com";
        broker.set_grant(origin, WebPermission::WebXr, GrantScope::AllowAlways, None, 5_000).unwrap();

        let tok = match broker.request_permission_with_ttl(origin, WebPermission::WebXr, 3, 1_000, 5_000) {
            PermissionDecision::Granted(t) => t,
            other => panic!("expected Granted, got {:?}", other),
        };
        assert_eq!(broker.verify_token(&tok, origin, WebPermission::WebXr, 3, 5_999), Ok(()));
        assert_eq!(broker.verify_token(&tok, origin, WebPermission::WebXr, 3, 6_000), Err(TokenError::Expired));
        assert_eq!(broker.verify_token(&tok, origin, WebPermission::WebXr, 3, 4_999), Err(TokenError::Expired));
    }

    #[test]
    fn test_hardware_privacy_shutter_immediate_cutoff() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://call.example.com";
        broker.set_grant(origin, WebPermission::Camera, GrantScope::AllowAlways, None, 6_000).unwrap();
        broker.set_grant(origin, WebPermission::Microphone, GrantScope::AllowAlways, None, 6_000).unwrap();

        let cam_tok = match broker.request_permission(origin, WebPermission::Camera, 1, 6_010) {
            PermissionDecision::Granted(t) => t,
            _ => unreachable!(),
        };
        let mic_tok = match broker.request_permission(origin, WebPermission::Microphone, 1, 6_010) {
            PermissionDecision::Granted(t) => t,
            _ => unreachable!(),
        };

        let cam_stream = broker.start_media_stream(origin, 1, MediaStreamKind::Camera, Some(&cam_tok), true, 6_020).unwrap();
        let mic_stream = broker.start_media_stream(origin, 1, MediaStreamKind::Microphone, Some(&mic_tok), true, 6_020).unwrap();

        let cut = broker.set_hardware_privacy_shutter(true, 6_050);
        assert_eq!(cut.len(), 2);
        assert!(cut.contains(&cam_stream) && cut.contains(&mic_stream));
        assert_eq!(broker.stream(cam_stream).unwrap().state, StreamState::RevokedShutter);
        assert_eq!(broker.stream(mic_stream).unwrap().state, StreamState::RevokedShutter);

        let led = broker.privacy_indicator_state();
        assert!(!led.camera_active && !led.mic_active && led.active_origins.is_empty());
        assert_eq!(broker.request_permission(origin, WebPermission::Camera, 1, 6_060), PermissionDecision::Denied(DenyReason::HardwareShutterEngaged));
        assert_eq!(broker.verify_token(&cam_tok, origin, WebPermission::Camera, 1, 6_061), Err(TokenError::HardwareShutterEngaged));

        broker.set_hardware_privacy_shutter(false, 6_100);
        assert_eq!(broker.verify_token(&cam_tok, origin, WebPermission::Camera, 1, 6_105), Err(TokenError::Revoked));
        assert!(matches!(broker.request_permission(origin, WebPermission::Camera, 1, 6_110), PermissionDecision::Granted(_)));
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_background_tab_camera_and_mic_suspension_respects_active_call_mode() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let o_norm = "https://studio.example.com";
        let o_call = "https://meet.example.com";
        broker.set_grant(o_norm, WebPermission::Camera, GrantScope::AllowAlways, None, 7_000).unwrap();
        broker.set_grant(o_call, WebPermission::Microphone, GrantScope::AllowAlways, None, 7_000).unwrap();

        let cam_tok = match broker.request_permission(o_norm, WebPermission::Camera, 20, 7_010) {
            PermissionDecision::Granted(t) => t,
            _ => unreachable!(),
        };
        let mic_tok = match broker.request_permission(o_call, WebPermission::Microphone, 21, 7_010) {
            PermissionDecision::Granted(t) => t,
            _ => unreachable!(),
        };

        let cam_id = broker.start_media_stream(o_norm, 20, MediaStreamKind::Camera, Some(&cam_tok), false, 7_020).unwrap();
        let mic_id = broker.start_media_stream(o_call, 21, MediaStreamKind::Microphone, Some(&mic_tok), true, 7_020).unwrap();

        assert_eq!(broker.on_tab_visibility_change(20, TabVisibility::Background, 7_050), vec![cam_id]);
        assert_eq!(broker.stream(cam_id).unwrap().state, StreamState::SuspendedBackground);
        assert!(broker.on_tab_visibility_change(21, TabVisibility::Background, 7_055).is_empty());
        assert_eq!(broker.stream(mic_id).unwrap().state, StreamState::Active);
        assert_eq!(broker.start_media_stream(o_norm, 20, MediaStreamKind::Camera, Some(&cam_tok), false, 7_060), Err(StreamStartError::TabBackgrounded));
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_privacy_indicator_state_accuracy() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let o1 = "https://zeta.example.com";
        let o2 = "https://alpha.example.com";
        broker.set_grant(o1, WebPermission::Camera, GrantScope::AllowAlways, None, 8_000).unwrap();
        broker.set_grant(o2, WebPermission::Microphone, GrantScope::AllowAlways, None, 8_000).unwrap();

        let t1 = match broker.request_permission(o1, WebPermission::Camera, 1, 8_010) { PermissionDecision::Granted(t) => t, _ => unreachable!() };
        let t2 = match broker.request_permission(o2, WebPermission::Microphone, 2, 8_010) { PermissionDecision::Granted(t) => t, _ => unreachable!() };

        let s_cam = broker.start_media_stream(o1, 1, MediaStreamKind::Camera, Some(&t1), false, 8_020).unwrap();
        let s_mic = broker.start_media_stream(o2, 2, MediaStreamKind::Microphone, Some(&t2), false, 8_021).unwrap();
        let s_scr = broker.start_media_stream(o1, 1, MediaStreamKind::ScreenShare, None, false, 8_022).unwrap();

        let led = broker.privacy_indicator_state();
        assert!(led.camera_active && led.mic_active && led.screen_share_active);
        assert_eq!(led.active_origins, vec![o2.to_string(), o1.to_string()]);

        assert!(broker.stop_media_stream(s_cam, 8_050));
        assert!(broker.stop_media_stream(s_scr, 8_051));
        let led2 = broker.privacy_indicator_state();
        assert!(!led2.camera_active && led2.mic_active && !led2.screen_share_active);
        assert_eq!(led2.active_origins, vec![o2.to_string()]);

        assert!(broker.stop_media_stream(s_mic, 8_060));
        let led3 = broker.privacy_indicator_state();
        assert!(!led3.camera_active && !led3.mic_active && !led3.screen_share_active && led3.active_origins.is_empty());
    }

    #[test]
    fn test_audit_ring_hash_chain_wraparound_and_tamper_detection() {
        let mut ring = PermissionAuditRing::new(4);
        for i in 0..7u64 {
            ring.record(9_000 + i, "https://audit.example.com", Some(1), Some(WebPermission::Camera), AuditAction::Prompt);
        }
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.verify_chain(), Ok(()));

        let mut tampered_field = ring.clone();
        tampered_field.entry_mut_for_test(1).unwrap().origin = "https://forged.example.com".to_string();
        assert!(matches!(tampered_field.verify_chain(), Err(AuditTamperError::HashMismatch { .. })));

        let mut tampered_link = ring.clone();
        tampered_link.entry_mut_for_test(2).unwrap().prev_hash[0] ^= 0xff;
        assert!(matches!(tampered_link.verify_chain(), Err(AuditTamperError::BrokenChain { .. })));

        let mut tampered_seq = ring.clone();
        tampered_seq.entry_mut_for_test(2).unwrap().seq += 10;
        assert!(matches!(tampered_seq.verify_chain(), Err(AuditTamperError::SequenceGap { .. })));
    }

    #[test]
    fn test_w3c_permission_to_collar_capability_mapping_and_names() {
        let all = [
            (WebPermission::Camera, "camera", CollarCapability::VideoCapture),
            (WebPermission::Microphone, "microphone", CollarCapability::AudioCapture),
            (WebPermission::Geolocation, "geolocation", CollarCapability::LocationSensor),
            (WebPermission::Notifications, "notifications", CollarCapability::NotificationBridge),
            (WebPermission::ClipboardRead, "clipboard-read", CollarCapability::ClipboardRead),
            (WebPermission::ClipboardWrite, "clipboard-write", CollarCapability::ClipboardWrite),
            (WebPermission::Usb, "usb", CollarCapability::UsbDevice),
            (WebPermission::Midi, "midi", CollarCapability::MidiDevice),
            (WebPermission::WebXr, "xr-spatial-tracking", CollarCapability::SpatialXr),
            (WebPermission::PersistentStorage, "persistent-storage", CollarCapability::PersistentQuota),
            (WebPermission::ScreenWakeLock, "screen-wake-lock", CollarCapability::PowerWakeLock),
        ];
        for (perm, w3c_name, expected_cap) in all {
            assert_eq!(perm.as_w3c_name(), w3c_name);
            assert_eq!(WebPermission::from_w3c_name(w3c_name), Some(perm));
            assert_eq!(perm.collar_capability(), expected_cap);
            assert!(expected_cap.as_collar_path().starts_with("collar."));
        }
        assert_eq!(WebPermission::from_w3c_name("unknown-perm"), None);
    }

    #[test]
    fn test_granular_camera_vs_microphone_shutter_isolation() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://podcast.example.com";
        broker.set_grant(origin, WebPermission::Camera, GrantScope::AllowAlways, None, 10_000).unwrap();
        broker.set_grant(origin, WebPermission::Microphone, GrantScope::AllowAlways, None, 10_000).unwrap();

        let cam_tok = match broker.request_permission(origin, WebPermission::Camera, 5, 10_010) { PermissionDecision::Granted(t) => t, _ => unreachable!() };
        let mic_tok = match broker.request_permission(origin, WebPermission::Microphone, 5, 10_010) { PermissionDecision::Granted(t) => t, _ => unreachable!() };

        let cam_s = broker.start_media_stream(origin, 5, MediaStreamKind::Camera, Some(&cam_tok), true, 10_020).unwrap();
        let mic_s = broker.start_media_stream(origin, 5, MediaStreamKind::Microphone, Some(&mic_tok), true, 10_020).unwrap();

        assert_eq!(broker.set_camera_shutter(true, 10_050), vec![cam_s]);
        assert_eq!(broker.stream(cam_s).unwrap().state, StreamState::RevokedShutter);
        assert_eq!(broker.stream(mic_s).unwrap().state, StreamState::Active);
        let led = broker.privacy_indicator_state();
        assert!(!led.camera_active && led.mic_active && led.active_origins == vec![origin.to_string()]);
        assert!(broker.audit_ring().verify_chain().is_ok());
    }

    #[test]
    fn test_explicit_deny_overrides_and_prunes_tab_grants() {
        let mut broker = CollarWebPermissionsBroker::new(test_key());
        let origin = "https://tracker.example.com";
        broker.set_grant(origin, WebPermission::Geolocation, GrantScope::AllowSession, Some(3), 11_000).unwrap();
        assert_eq!(broker.query_permission(origin, WebPermission::Geolocation, 3), PermissionState::Granted);

        broker.set_grant(origin, WebPermission::Geolocation, GrantScope::Deny, None, 11_010).unwrap();
        assert_eq!(broker.query_permission(origin, WebPermission::Geolocation, 3), PermissionState::Denied);
        assert_eq!(broker.request_permission(origin, WebPermission::Geolocation, 3, 11_020), PermissionDecision::Denied(DenyReason::ExplicitlyDenied));
        assert!(broker.audit_ring().verify_chain().is_ok());
    }
}
