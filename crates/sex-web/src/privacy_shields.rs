// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope Privacy Shields v2 (`#![no_std]` + `alloc`):
//! - Configurable [`ShieldLevel`] (`Standard`, `Strict`, `Custom`) with per-site overrides
//! - CNAME-cloaked tracker unwrapping detector backed by [`DomainBlocker`]
//! - Deterministic per-`eTLD+1`-session [`FingerprintGuard`] farbling/jitter for Canvas,
//!   WebGL, and AudioContext readbacks (breaks cross-site fingerprinting without breaking layout)
//! - Stateful bounce-tracking redirect chain detector & ephemeral storage purge queue
//! - `Sec-GPC: 1` Global Privacy Control header policy

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::blocker::{extract_host, BlockDecision, DomainBlocker};
use crate::downloads::Sha256Hasher;

/// Global Privacy Control HTTP request header name (W3C GPC).
pub const SEC_GPC_HEADER_NAME: &str = "Sec-GPC";
/// Global Privacy Control HTTP request header value.
pub const SEC_GPC_HEADER_VALUE: &str = "1";

/// Default bounce-tracker storage purge grace window in Standard mode (1 hour).
pub const DEFAULT_BOUNCE_GRACE_MS: u64 = 3_600_000;

/// Additional known CNAME-cloaking tracker target domains layered atop [`crate::blocker::DEFAULT_TRACKER_RULES`].
pub const DEFAULT_CNAME_TRACKER_RULES: &[&str] = &[
    "eulerian.net",
    "at-o.net",
    "dnsdelegation.io",
    "pardot.com",
    "2o7.net",
    "data.adobedc.net",
    "keyade.com",
    "tagcommander.com",
    "webtrekk.net",
    "ingenious.cloud",
    "storetail.io",
    "actonsoftware.com",
];

/// Fine-grained privacy shield controls used by [`ShieldLevel`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShieldConfig {
    /// Block known tracker/ad domains via [`DomainBlocker`].
    pub block_trackers: bool,
    /// Unwrap DNS CNAME chains to catch first-party cloaked trackers.
    pub unwrap_cname_cloaking: bool,
    /// Apply deterministic per-`eTLD+1`-session farbling to Canvas/WebGL/AudioContext readbacks.
    pub farble_fingerprinting: bool,
    /// Increase farbling coverage density (still layout-preserving and sub-perceptual).
    pub strict_farbling: bool,
    /// Detect stateful bounce-tracking redirect chains and schedule ephemeral storage purges.
    pub bounce_tracking_mitigation: bool,
    /// Grace period in milliseconds before a flagged bounce tracker's storage is purged.
    pub bounce_grace_ms: u64,
    /// Emit the `Sec-GPC: 1` Global Privacy Control header.
    pub send_gpc_header: bool,
    /// Upgrade insecure `http://` subresources/navigations to `https://`.
    pub upgrade_https: bool,
    /// Block third-party cookies across cross-site requests.
    pub block_third_party_cookies: bool,
}

impl ShieldConfig {
    /// Balanced default protection: blocks trackers & CNAME cloaks, farbles readbacks,
    /// mitigates bounce tracking, and sends `Sec-GPC: 1`.
    pub const fn standard() -> Self {
        Self {
            block_trackers: true,
            unwrap_cname_cloaking: true,
            farble_fingerprinting: true,
            strict_farbling: false,
            bounce_tracking_mitigation: true,
            bounce_grace_ms: DEFAULT_BOUNCE_GRACE_MS,
            send_gpc_header: true,
            upgrade_https: false,
            block_third_party_cookies: true,
        }
    }

    /// Maximum privacy protection: strict farbling, immediate bounce-tracker purge (`0ms` grace),
    /// HTTPS upgrades, and 3P cookie blocking.
    pub const fn strict() -> Self {
        Self {
            block_trackers: true,
            unwrap_cname_cloaking: true,
            farble_fingerprinting: true,
            strict_farbling: true,
            bounce_tracking_mitigation: true,
            bounce_grace_ms: 0,
            send_gpc_header: true,
            upgrade_https: true,
            block_third_party_cookies: true,
        }
    }
}

impl Default for ShieldConfig {
    fn default() -> Self {
        Self::standard()
    }
}

/// Top-level Kaleidoscope Privacy Shields v2 operating mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldLevel {
    Standard,
    Strict,
    Custom(ShieldConfig),
}

impl ShieldLevel {
    /// Resolves this shield level into its concrete [`ShieldConfig`].
    pub const fn config(self) -> ShieldConfig {
        match self {
            Self::Standard => ShieldConfig::standard(),
            Self::Strict => ShieldConfig::strict(),
            Self::Custom(cfg) => cfg,
        }
    }
}

/// Extracts the registrable domain (`eTLD+1`, lowercase ASCII) from a URL or hostname.
///
/// Handles common multi-label public suffixes (`co.uk`, `com.au`, `co.jp`, `github.io`, etc.)
/// without requiring heap-heavy PSL tables.
pub fn etld_plus_one(input: &str) -> String {
    let host = extract_host(input).to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') {
        return host;
    }
    // IPv6 literals or IPv4 addresses are returned as-is.
    if host.contains(':')
        || host
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.')
    {
        return host;
    }

    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        return labels.join(".");
    }

    let last_two = alloc::format!("{}.{}", labels[labels.len() - 2], labels[labels.len() - 1]);
    const MULTI_LABEL_PUBLIC_SUFFIXES: &[&str] = &[
        "co.uk", "org.uk", "gov.uk", "ac.uk", "net.uk",
        "com.au", "net.au", "org.au", "edu.au", "gov.au",
        "co.jp", "ne.jp", "or.jp", "ac.jp", "go.jp",
        "com.br", "net.br", "org.br",
        "co.nz", "co.in", "com.cn", "com.mx", "com.sg",
        "github.io", "pages.dev", "vercel.app", "netlify.app",
    ];
    if MULTI_LABEL_PUBLIC_SUFFIXES.contains(&last_two.as_str()) {
        if labels.len() >= 3 {
            return alloc::format!(
                "{}.{}",
                labels[labels.len() - 3],
                last_two
            );
        }
        return last_two;
    }

    last_two
}

/// Browser readback surface protected by [`FingerprintGuard`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FingerprintSurface {
    Canvas2d,
    WebGl,
    AudioContext,
}

impl FingerprintSurface {
    const fn domain_tag(self) -> &'static [u8] {
        match self {
            Self::Canvas2d => b"kaleidoscope:fp:canvas2d:v2",
            Self::WebGl => b"kaleidoscope:fp:webgl:v2",
            Self::AudioContext => b"kaleidoscope:fp:audiocontext:v2",
        }
    }
}

/// Deterministic per-`eTLD+1`-session farbling / micro-jitter generator for Canvas, WebGL,
/// and AudioContext readbacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FingerprintGuard {
    session_secret: [u8; 32],
}

impl FingerprintGuard {
    /// Creates a new guard keyed by `session_secret` (rotated per browser session / private window).
    pub const fn new(session_secret: [u8; 32]) -> Self {
        Self { session_secret }
    }

    /// Replaces the session secret (e.g., on new private session or manual session reset).
    pub fn rotate_session(&mut self, new_secret: [u8; 32]) {
        self.session_secret = new_secret;
    }

    /// Derives a cryptographically unlinkable, deterministic 64-bit seed for `(session, eTLD+1, surface)`.
    ///
    /// Subdomains of the same `eTLD+1` (e.g. `a.example.com` and `b.example.com`) receive the exact
    /// same seed within a session, whereas distinct `eTLD+1`s receive independent seeds.
    pub fn derive_seed(&self, site: &str, surface: FingerprintSurface) -> u64 {
        let etld = etld_plus_one(site);
        let mut hasher = Sha256Hasher::new();
        hasher.update(&self.session_secret);
        hasher.update(b"|");
        hasher.update(surface.domain_tag());
        hasher.update(b"|");
        hasher.update(etld.as_bytes());
        let digest = hasher.finish();
        u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ])
    }

    /// Deterministically farbles a small subset of RGB LSBs (`±1`) in a Canvas 2D RGBA buffer.
    ///
    /// Alpha channels and image dimensions are never modified, preserving layout and visual fidelity.
    /// Returns the number of color channels perturbed.
    pub fn farble_canvas_rgba(
        &self,
        site: &str,
        rgba: &mut [u8],
        width: u32,
        height: u32,
        strict: bool,
    ) -> usize {
        let pixel_count = (rgba.len() / 4).min((width as usize).saturating_mul(height as usize));
        if pixel_count == 0 {
            return 0;
        }
        let seed = self.derive_seed(site, FingerprintSurface::Canvas2d)
            ^ ((width as u64) << 32)
            ^ (height as u64);
        farble_rgba_buffer(seed, &mut rgba[..pixel_count * 4], strict)
    }

    /// Deterministically farbles a WebGL `readPixels` RGBA buffer (`±1` on selected RGB LSBs).
    /// Returns the number of color channels perturbed.
    pub fn farble_webgl_readback(&self, site: &str, rgba: &mut [u8], strict: bool) -> usize {
        let pixel_count = rgba.len() / 4;
        if pixel_count == 0 {
            return 0;
        }
        let seed = self.derive_seed(site, FingerprintSurface::WebGl) ^ (pixel_count as u64);
        farble_rgba_buffer(seed, &mut rgba[..pixel_count * 4], strict)
    }

    /// Deterministically adds sub-audible micro-jitter (`±1e-6` scale) to AudioContext readback
    /// float samples (`getChannelData` / `getFloatFrequencyData`), clamped to `[-1.0, 1.0]`.
    /// Returns the number of samples perturbed.
    pub fn farble_audio_samples(&self, site: &str, samples: &mut [f32], strict: bool) -> usize {
        if samples.is_empty() {
            return 0;
        }
        let mut state = self.derive_seed(site, FingerprintSurface::AudioContext);
        let stride = if strict { 8 } else { 32 };
        let mut perturbed = 0usize;
        let mut idx = (splitmix64(&mut state) as usize) % stride.min(samples.len());
        while idx < samples.len() {
            let r = splitmix64(&mut state);
            // Signed delta in [-1.0e-6, +1.0e-6], guaranteed non-zero.
            let mag = (((r & 0x3FF) as f32) + 1.0) * 1.0e-9;
            let signed = if (r >> 63) == 0 { mag } else { -mag };
            let next = (samples[idx] + signed).clamp(-1.0, 1.0);
            samples[idx] = next;
            perturbed += 1;
            idx = idx.saturating_add(stride);
        }
        perturbed
    }
}

#[inline]
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn farble_rgba_buffer(seed: u64, rgba: &mut [u8], strict: bool) -> usize {
    let pixel_count = rgba.len() / 4;
    if pixel_count == 0 {
        return 0;
    }
    let mut state = seed;
    let target_pixels = if strict {
        (pixel_count / 16).clamp(1, 64)
    } else {
        (pixel_count / 64).clamp(1, 16)
    };
    let mut perturbed = 0usize;
    for _ in 0..target_pixels {
        let r = splitmix64(&mut state);
        let px = (r as usize) % pixel_count;
        let channel = ((r >> 32) as usize) % 3; // R, G, or B only (never Alpha)
        let offset = px * 4 + channel;
        let val = rgba[offset];
        let delta_up = ((r >> 40) & 1) == 1;
        rgba[offset] = if delta_up {
            if val < 255 { val + 1 } else { val - 1 }
        } else if val > 0 {
            val - 1
        } else {
            val + 1
        };
        perturbed += 1;
    }
    perturbed
}

/// Decision returned by [`PrivacyShields::check_request_with_cname`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShieldRequestDecision {
    Allow,
    AllowByException,
    BlockedTracker,
    BlockedCnameCloak {
        request_host: String,
        cloaked_target: String,
    },
}

impl ShieldRequestDecision {
    #[inline]
    pub const fn is_blocked(&self) -> bool {
        matches!(
            self,
            Self::BlockedTracker | Self::BlockedCnameCloak { .. }
        )
    }
}

/// One hop in a top-level navigation redirect chain inspected for stateful bounce tracking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedirectHop {
    pub host: String,
    pub had_storage_access: bool,
    pub had_user_interaction: bool,
}

/// Scheduled ephemeral storage purge for a detected bounce-tracking `eTLD+1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BouncePurgeEntry {
    pub site: String,
    pub detected_at_ms: u64,
    pub purge_after_ms: u64,
}

/// Live telemetry counters for [`PrivacyShields`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ShieldStats {
    pub requests_checked: u64,
    pub trackers_blocked: u64,
    pub cname_cloaks_blocked: u64,
    pub bounce_trackers_detected: u64,
    pub storage_purges_executed: u64,
    pub gpc_headers_sent: u64,
}

/// Kaleidoscope Privacy Shields v2 coordinator.
#[derive(Debug, Clone)]
pub struct PrivacyShields {
    default_level: ShieldLevel,
    site_levels: BTreeMap<String, ShieldLevel>,
    blocker: DomainBlocker,
    fingerprint_guard: FingerprintGuard,
    user_interacted_sites: BTreeMap<String, u64>,
    pending_purges: BTreeMap<String, BouncePurgeEntry>,
    stats: ShieldStats,
}

impl PrivacyShields {
    /// Creates Privacy Shields v2 with `default_level`, `session_secret`, and the built-in
    /// tracker + CNAME-cloaking blocklists.
    pub fn new(default_level: ShieldLevel, session_secret: [u8; 32]) -> Self {
        let mut blocker = DomainBlocker::with_default_rules();
        blocker.add_rules(DEFAULT_CNAME_TRACKER_RULES.iter().copied());
        Self {
            default_level,
            site_levels: BTreeMap::new(),
            blocker,
            fingerprint_guard: FingerprintGuard::new(session_secret),
            user_interacted_sites: BTreeMap::new(),
            pending_purges: BTreeMap::new(),
            stats: ShieldStats::default(),
        }
    }

    #[inline]
    pub const fn default_level(&self) -> ShieldLevel {
        self.default_level
    }

    #[inline]
    pub fn set_default_level(&mut self, level: ShieldLevel) {
        self.default_level = level;
    }

    /// Sets a per-`eTLD+1` shield level override.
    pub fn set_site_level(&mut self, site: &str, level: ShieldLevel) {
        let key = etld_plus_one(site);
        if !key.is_empty() {
            self.site_levels.insert(key, level);
        }
    }

    /// Clears any per-`eTLD+1` shield level override.
    pub fn clear_site_level(&mut self, site: &str) -> bool {
        let key = etld_plus_one(site);
        self.site_levels.remove(&key).is_some()
    }

    /// Returns the effective [`ShieldConfig`] for `site` (or default if `None`).
    pub fn effective_config(&self, site: Option<&str>) -> ShieldConfig {
        if let Some(s) = site {
            let key = etld_plus_one(s);
            if let Some(level) = self.site_levels.get(&key) {
                return level.config();
            }
        }
        self.default_level.config()
    }

    #[inline]
    pub fn blocker(&self) -> &DomainBlocker {
        &self.blocker
    }

    #[inline]
    pub fn blocker_mut(&mut self) -> &mut DomainBlocker {
        &mut self.blocker
    }

    #[inline]
    pub fn fingerprint_guard(&self) -> &FingerprintGuard {
        &self.fingerprint_guard
    }

    #[inline]
    pub fn fingerprint_guard_mut(&mut self) -> &mut FingerprintGuard {
        &mut self.fingerprint_guard
    }

    #[inline]
    pub const fn stats(&self) -> ShieldStats {
        self.stats
    }

    /// Evaluates a network request and its resolved DNS `cname_chain` against Privacy Shields v2.
    ///
    /// Catches both direct tracker hosts and first-party CNAME-cloaked trackers where a first-party
    /// subdomain (e.g. `metrics.shop.example`) resolves via CNAME to a third-party tracker domain
    /// (e.g. `shop.eulerian.net`).
    pub fn check_request_with_cname(
        &mut self,
        request: &str,
        cname_chain: &[&str],
        page_site: Option<&str>,
    ) -> ShieldRequestDecision {
        self.stats.requests_checked = self.stats.requests_checked.saturating_add(1);
        let cfg = self.effective_config(page_site);
        if !cfg.block_trackers {
            return ShieldRequestDecision::Allow;
        }

        // 1. Direct host check via DomainBlocker.
        match self.blocker.check(request, page_site) {
            BlockDecision::Block => {
                self.stats.trackers_blocked = self.stats.trackers_blocked.saturating_add(1);
                return ShieldRequestDecision::BlockedTracker;
            }
            BlockDecision::AllowByException => {
                return ShieldRequestDecision::AllowByException;
            }
            BlockDecision::Allow => {}
        }

        // 2. CNAME-cloaking unwrap check across resolved CNAME targets.
        if cfg.unwrap_cname_cloaking && !cname_chain.is_empty() {
            let req_host = extract_host(request).to_ascii_lowercase();
            let req_etld = etld_plus_one(&req_host);
            for &raw_target in cname_chain {
                let target_host = extract_host(raw_target).to_ascii_lowercase();
                if target_host.is_empty() {
                    continue;
                }
                let target_etld = etld_plus_one(&target_host);
                // Only treat as CNAME cloaking when the CNAME crosses to a different registrable domain.
                if target_etld == req_etld {
                    continue;
                }
                match self.blocker.check(&target_host, page_site) {
                    BlockDecision::Block => {
                        self.stats.trackers_blocked = self.stats.trackers_blocked.saturating_add(1);
                        self.stats.cname_cloaks_blocked =
                            self.stats.cname_cloaks_blocked.saturating_add(1);
                        return ShieldRequestDecision::BlockedCnameCloak {
                            request_host: req_host,
                            cloaked_target: target_host,
                        };
                    }
                    BlockDecision::AllowByException => {
                        return ShieldRequestDecision::AllowByException;
                    }
                    BlockDecision::Allow => {}
                }
            }
        }

        ShieldRequestDecision::Allow
    }

    /// Records a direct user interaction on `site`, exempting its `eTLD+1` from bounce-tracking
    /// storage purges and clearing any pending purge entry.
    pub fn record_user_interaction(&mut self, site: &str, now_ms: u64) {
        let etld = etld_plus_one(site);
        if etld.is_empty() {
            return;
        }
        self.user_interacted_sites.insert(etld.clone(), now_ms);
        self.pending_purges.remove(&etld);
    }

    /// Inspects a top-level navigation redirect chain (`hops[0] -> ... -> hops[n-1]`) for
    /// stateful bounce trackers.
    ///
    /// An intermediate hop is flagged when:
    /// - its `eTLD+1` differs from both the initial and final navigation destinations,
    /// - it accessed storage/cookies (`had_storage_access == true`), and
    /// - it had no user interaction (`!had_user_interaction` and not in `user_interacted_sites`).
    ///
    /// Returns the list of newly flagged bounce-tracker `eTLD+1`s.
    pub fn inspect_redirect_chain(&mut self, hops: &[RedirectHop], now_ms: u64) -> Vec<String> {
        if hops.len() < 3 {
            return Vec::new();
        }
        let final_site = etld_plus_one(&hops[hops.len() - 1].host);
        let cfg = self.effective_config(Some(&final_site));
        if !cfg.bounce_tracking_mitigation {
            return Vec::new();
        }

        let start_site = etld_plus_one(&hops[0].host);
        let mut flagged = Vec::new();

        for hop in &hops[1..hops.len() - 1] {
            let hop_site = etld_plus_one(&hop.host);
            if hop_site.is_empty() || hop_site == start_site || hop_site == final_site {
                continue;
            }
            if hop.had_user_interaction {
                self.record_user_interaction(&hop_site, now_ms);
                continue;
            }
            if !hop.had_storage_access || self.user_interacted_sites.contains_key(&hop_site) {
                continue;
            }
            let purge_after_ms = now_ms.saturating_add(cfg.bounce_grace_ms);
            let is_new = !self.pending_purges.contains_key(&hop_site);
            self.pending_purges
                .entry(hop_site.clone())
                .and_modify(|e| {
                    if purge_after_ms < e.purge_after_ms {
                        e.purge_after_ms = purge_after_ms;
                    }
                })
                .or_insert(BouncePurgeEntry {
                    site: hop_site.clone(),
                    detected_at_ms: now_ms,
                    purge_after_ms,
                });
            if is_new {
                self.stats.bounce_trackers_detected =
                    self.stats.bounce_trackers_detected.saturating_add(1);
                flagged.push(hop_site);
            }
        }

        flagged
    }

    /// Returns all currently queued bounce-tracker ephemeral storage purges.
    pub fn pending_storage_purges(&self) -> Vec<&BouncePurgeEntry> {
        self.pending_purges.values().collect()
    }

    /// Drains and returns all bounce-tracker `eTLD+1`s whose grace window has elapsed by `now_ms`.
    pub fn collect_due_storage_purges(&mut self, now_ms: u64) -> Vec<String> {
        let due: Vec<String> = self
            .pending_purges
            .iter()
            .filter(|(_, entry)| entry.purge_after_ms <= now_ms)
            .map(|(site, _)| site.clone())
            .collect();
        for site in &due {
            self.pending_purges.remove(site);
        }
        self.stats.storage_purges_executed = self
            .stats
            .storage_purges_executed
            .saturating_add(due.len() as u64);
        due
    }

    /// Returns `Some(("Sec-GPC", "1"))` if Global Privacy Control is active for `site`.
    pub fn gpc_header_for_site(&self, site: &str) -> Option<(&'static str, &'static str)> {
        let cfg = self.effective_config(Some(site));
        if cfg.send_gpc_header {
            Some((SEC_GPC_HEADER_NAME, SEC_GPC_HEADER_VALUE))
        } else {
            None
        }
    }

    /// Appends `Sec-GPC: 1` to `headers` when enabled for `site` (without duplicating an existing
    /// `Sec-GPC` header) and updates telemetry.
    pub fn apply_privacy_headers(&mut self, site: &str, headers: &mut Vec<(String, String)>) {
        if let Some((name, val)) = self.gpc_header_for_site(site) {
            let already_present = headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case(name));
            if !already_present {
                headers.push((name.to_string(), val.to_string()));
                self.stats.gpc_headers_sent = self.stats.gpc_headers_sent.saturating_add(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_secret(byte: u8) -> [u8; 32] {
        [byte; 32]
    }

    #[test]
    fn cname_cloaking_unwrapping_detects_first_party_cloaked_trackers() {
        let mut shields = PrivacyShields::new(ShieldLevel::Standard, test_secret(0xA1));

        // First-party host `metrics.shop.example` looks benign, but its CNAME resolves to `eulerian.net`.
        let decision = shields.check_request_with_cname(
            "https://metrics.shop.example/collect",
            &["shop.metrics.eulerian.net"],
            Some("https://www.shop.example/product"),
        );
        assert_eq!(
            decision,
            ShieldRequestDecision::BlockedCnameCloak {
                request_host: "metrics.shop.example".into(),
                cloaked_target: "shop.metrics.eulerian.net".into(),
            }
        );
        assert!(decision.is_blocked());
        assert_eq!(shields.stats().cname_cloaks_blocked, 1);
        assert_eq!(shields.stats().trackers_blocked, 1);

        // Same-eTLD+1 CNAME (e.g. `cdn.shop.example` -> `assets.shop.example`) is NOT cloaking.
        let same_site = shields.check_request_with_cname(
            "https://cdn.shop.example/app.js",
            &["assets.shop.example"],
            Some("https://www.shop.example/"),
        );
        assert_eq!(same_site, ShieldRequestDecision::Allow);

        // Direct tracker host is still caught as BlockedTracker.
        let direct = shields.check_request_with_cname(
            "https://www.google-analytics.com/g/collect",
            &[],
            Some("https://www.shop.example/"),
        );
        assert_eq!(direct, ShieldRequestDecision::BlockedTracker);

        // Custom per-site override disabling CNAME unwrapping permits the cloaked request.
        let mut custom = ShieldConfig::standard();
        custom.unwrap_cname_cloaking = false;
        shields.set_site_level("shop.example", ShieldLevel::Custom(custom));
        let allowed = shields.check_request_with_cname(
            "https://metrics.shop.example/collect",
            &["shop.metrics.eulerian.net"],
            Some("https://www.shop.example/product"),
        );
        assert_eq!(allowed, ShieldRequestDecision::Allow);
    }

    #[test]
    fn fingerprint_guard_is_deterministic_per_etld_and_unlinkable_across_origins_and_sessions() {
        let mut guard = FingerprintGuard::new(test_secret(0x5A));

        // Same eTLD+1 subdomains share the exact same seed within a session.
        let s1 = guard.derive_seed("https://a.example.co.uk/page", FingerprintSurface::Canvas2d);
        let s2 = guard.derive_seed("https://b.example.co.uk/other", FingerprintSurface::Canvas2d);
        assert_eq!(s1, s2);

        // Distinct eTLD+1s produce independent seeds.
        let s_other = guard.derive_seed("https://tracker.other.co.uk/", FingerprintSurface::Canvas2d);
        assert_ne!(s1, s_other);

        // Distinct surfaces on the same eTLD+1 produce independent seeds.
        let s_webgl = guard.derive_seed("https://a.example.co.uk/page", FingerprintSurface::WebGl);
        let s_audio =
            guard.derive_seed("https://a.example.co.uk/page", FingerprintSurface::AudioContext);
        assert_ne!(s1, s_webgl);
        assert_ne!(s1, s_audio);
        assert_ne!(s_webgl, s_audio);

        // Canvas RGBA farbling is deterministic, perturbs only RGB by ±1, and never touches Alpha.
        let orig = alloc::vec![128u8; 32 * 32 * 4];
        let mut buf_a = orig.clone();
        let mut buf_b = orig.clone();
        let mut buf_other = orig.clone();

        let n_a = guard.farble_canvas_rgba("https://a.example.com", &mut buf_a, 32, 32, false);
        let n_b = guard.farble_canvas_rgba("https://sub.example.com", &mut buf_b, 32, 32, false);
        let n_o = guard.farble_canvas_rgba("https://different.org", &mut buf_other, 32, 32, false);
        assert!(n_a > 0 && n_a == n_b && n_o > 0);
        assert_eq!(buf_a, buf_b);
        assert_ne!(buf_a, orig);
        assert_ne!(buf_a, buf_other);
        for px in 0..(32 * 32) {
            let base = px * 4;
            for ch in 0..3 {
                assert!(buf_a[base + ch].abs_diff(orig[base + ch]) <= 1);
            }
            // Alpha untouched.
            assert_eq!(buf_a[base + 3], orig[base + 3]);
        }

        // WebGL readback and AudioContext sample farbling are deterministic and bounded.
        let mut gl_a = orig.clone();
        let mut gl_b = orig.clone();
        assert!(guard.farble_webgl_readback("https://example.com", &mut gl_a, true) > 0);
        assert!(guard.farble_webgl_readback("https://example.com", &mut gl_b, true) > 0);
        assert_eq!(gl_a, gl_b);
        assert_ne!(gl_a, orig);

        let mut audio_a = alloc::vec![0.25f32; 128];
        let mut audio_b = alloc::vec![0.25f32; 128];
        assert!(guard.farble_audio_samples("https://example.com", &mut audio_a, false) > 0);
        assert!(guard.farble_audio_samples("https://example.com", &mut audio_b, false) > 0);
        assert_eq!(audio_a, audio_b);
        for &v in &audio_a {
            assert!((v - 0.25).abs() <= 2.0e-6);
        }

        // Rotating session secret changes derived seed.
        guard.rotate_session(test_secret(0x99));
        let s1_rotated =
            guard.derive_seed("https://a.example.co.uk/page", FingerprintSurface::Canvas2d);
        assert_ne!(s1, s1_rotated);
    }

    #[test]
    fn bounce_tracking_redirect_chain_and_ephemeral_storage_purge() {
        let mut shields = PrivacyShields::new(ShieldLevel::Standard, test_secret(0x11));

        // User previously interacted with `sso.trusted-auth.example` (e.g. OAuth login).
        shields.record_user_interaction("https://sso.trusted-auth.example/login", 1_000);

        let chain = alloc::vec![
            RedirectHop {
                host: "news.publisher.com".into(),
                had_storage_access: true,
                had_user_interaction: true,
            },
            // Stateful bounce tracker without interaction -> MUST be flagged.
            RedirectHop {
                host: "click.bouncetracker.net".into(),
                had_storage_access: true,
                had_user_interaction: false,
            },
            // Stateless redirector (no storage access) -> NOT flagged.
            RedirectHop {
                host: "short.stateless.io".into(),
                had_storage_access: false,
                had_user_interaction: false,
            },
            // Prior user-interacted SSO provider -> NOT flagged.
            RedirectHop {
                host: "sso.trusted-auth.example".into(),
                had_storage_access: true,
                had_user_interaction: false,
            },
            RedirectHop {
                host: "shop.destination.com".into(),
                had_storage_access: true,
                had_user_interaction: false,
            },
        ];

        let flagged = shields.inspect_redirect_chain(&chain, 10_000);
        assert_eq!(flagged, alloc::vec!["bouncetracker.net".to_string()]);
        assert_eq!(shields.pending_storage_purges().len(), 1);
        assert_eq!(shields.stats().bounce_trackers_detected, 1);

        // Before Standard grace period elapses, nothing is due yet.
        assert!(shields.collect_due_storage_purges(10_000 + 1_000).is_empty());

        // After Standard grace period elapses, `bouncetracker.net` is purged.
        let due = shields.collect_due_storage_purges(10_000 + DEFAULT_BOUNCE_GRACE_MS);
        assert_eq!(due, alloc::vec!["bouncetracker.net".to_string()]);
        assert!(shields.pending_storage_purges().is_empty());
        assert_eq!(shields.stats().storage_purges_executed, 1);

        // Strict mode purges immediately (`bounce_grace_ms == 0`).
        shields.set_default_level(ShieldLevel::Strict);
        let flagged_strict = shields.inspect_redirect_chain(&chain, 50_000);
        assert_eq!(flagged_strict, alloc::vec!["bouncetracker.net".to_string()]);
        let immediate = shields.collect_due_storage_purges(50_000);
        assert_eq!(immediate, alloc::vec!["bouncetracker.net".to_string()]);
    }

    #[test]
    fn sec_gpc_header_policy_respects_shield_config() {
        let mut shields = PrivacyShields::new(ShieldLevel::Standard, test_secret(0x22));
        let mut headers = Vec::new();
        shields.apply_privacy_headers("https://example.com", &mut headers);
        // Second call is idempotent.
        shields.apply_privacy_headers("https://example.com", &mut headers);
        assert_eq!(
            headers,
            alloc::vec![("Sec-GPC".to_string(), "1".to_string())]
        );
        assert_eq!(shields.stats().gpc_headers_sent, 1);

        // Custom per-site config disabling GPC suppresses header for that site only.
        let mut no_gpc = ShieldConfig::standard();
        no_gpc.send_gpc_header = false;
        shields.set_site_level("nogpc.example", ShieldLevel::Custom(no_gpc));
        assert_eq!(shields.gpc_header_for_site("https://sub.nogpc.example"), None);
        assert_eq!(
            shields.gpc_header_for_site("https://other.example"),
            Some(("Sec-GPC", "1"))
        );
    }
}
