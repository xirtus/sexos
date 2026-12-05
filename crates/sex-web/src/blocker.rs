// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` zero-overhead domain & tracker privacy blocker.
//!
//! Uses 64-bit FNV-1a hashed suffix-label matching (`a.b.c` -> `b.c` -> `c`)
//! in O(labels) per lookup with zero regex overhead and zero heap allocations
//! on the hot check path. Supports per-site allowlist exceptions, global
//! domain exceptions, scoped `(site, target)` exceptions, a built-in starter
//! tracker/ad ruleset, and live [`BlockStats`].

use alloc::collections::BTreeSet;

/// FNV-1a 64-bit offset basis.
const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64-bit prime.
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Built-in starter tracker and ad-network domain ruleset.
pub const DEFAULT_TRACKER_RULES: &[&str] = &[
    // Major ad networks
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "amazon-adsystem.com",
    "adnxs.com",
    "criteo.com",
    "criteo.net",
    "outbrain.com",
    "taboola.com",
    "rubiconproject.com",
    "pubmatic.com",
    "openx.net",
    "casalemedia.com",
    "advertising.com",
    "adsrvr.org",
    "media.net",
    "sharethrough.com",
    "smartadserver.com",
    "yieldmo.com",
    "moatads.com",
    // Analytics & telemetry
    "google-analytics.com",
    "googletagmanager.com",
    "analytics.google.com",
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "mixpanel.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "fullstory.com",
    "clarity.ms",
    "newrelic.com",
    "nr-data.net",
    "omtrdc.net",
    "demdex.net",
    "krxd.net",
    "bluekai.com",
    "chartbeat.com",
    "chartbeat.net",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    // Social tracking pixels
    "connect.facebook.net",
    "pixel.facebook.com",
    "ads.twitter.com",
    "ads-twitter.com",
    "analytics.twitter.com",
    "analytics.tiktok.com",
    "ads.linkedin.com",
    "px.ads.linkedin.com",
    "bat.bing.com",
    "tr.snapchat.com",
    "ct.pinterest.com",
];

/// Computes the lowercase ASCII 64-bit FNV-1a hash of `bytes`.
#[inline]
pub const fn fnv1a_lower_bytes(bytes: &[u8]) -> u64 {
    let mut hash = FNV1A_OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i].to_ascii_lowercase();
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV1A_PRIME);
        i += 1;
    }
    hash
}

/// Computes the 64-bit FNV-1a hash of a normalized domain name (ASCII-lowercased,
/// leading/trailing dots stripped).
#[inline]
pub fn fnv1a_domain(input: &str) -> u64 {
    fnv1a_lower_bytes(extract_host(input).as_bytes())
}

/// Combines two 64-bit hashes (site + target) into a single scoped key.
#[inline]
const fn combine_pair(site_hash: u64, target_hash: u64) -> u64 {
    let mut h = FNV1A_OFFSET_BASIS;
    let s = site_hash.to_le_bytes();
    let t = target_hash.to_le_bytes();
    let mut i = 0;
    while i < 8 {
        h ^= s[i] as u64;
        h = h.wrapping_mul(FNV1A_PRIME);
        i += 1;
    }
    h ^= b'|' as u64;
    h = h.wrapping_mul(FNV1A_PRIME);
    let mut j = 0;
    while j < 8 {
        h ^= t[j] as u64;
        h = h.wrapping_mul(FNV1A_PRIME);
        j += 1;
    }
    h
}

/// Extracts the bare host slice from a URL or hostname without allocating.
///
/// Strips whitespace, optional scheme (`https://`, `//`), credentials (`user@`),
/// path/query/fragment (`/`, `?`, `#`), optional `:port`, and leading/trailing `.`.
pub fn extract_host(input: &str) -> &str {
    let mut s = input.trim();
    if let Some(pos) = s.find("://") {
        s = &s[pos + 3..];
    } else if let Some(rest) = s.strip_prefix("//") {
        s = rest;
    }
    // Cut at path, query, or fragment.
    if let Some(pos) = s.find(['/', '?', '#']) {
        s = &s[..pos];
    }
    // Strip userinfo if present.
    if let Some(pos) = s.rfind('@') {
        s = &s[pos + 1..];
    }
    // Handle bracketed IPv6 literals like `[::1]:8080`.
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            return &rest[..end];
        }
    }
    // Strip `:port` for standard hostnames / IPv4.
    if let Some(pos) = s.rfind(':') {
        s = &s[..pos];
    }
    s.trim_matches('.')
}

/// Returns `true` if any suffix label (`a.b.c`, `b.c`, `c`) of `host` is in `set`.
///
/// Runs in O(labels) lookups with zero heap allocations.
fn matches_suffix_set(set: &BTreeSet<u64>, host: &str) -> bool {
    if host.is_empty() || set.is_empty() {
        return false;
    }
    let bytes = host.as_bytes();
    let mut start = 0usize;
    loop {
        if start < bytes.len() && bytes[start] != b'.' {
            let h = fnv1a_lower_bytes(&bytes[start..]);
            if set.contains(&h) {
                return true;
            }
        }
        match bytes[start..].iter().position(|&b| b == b'.') {
            Some(rel) => {
                start += rel + 1;
                if start >= bytes.len() {
                    break;
                }
            }
            None => break,
        }
    }
    false
}

/// Returns `true` if any `(site_suffix, target_suffix)` pair is in `scoped`.
fn matches_scoped_set(scoped: &BTreeSet<u64>, site: &str, target: &str) -> bool {
    if site.is_empty() || target.is_empty() || scoped.is_empty() {
        return false;
    }
    let site_bytes = site.as_bytes();
    let target_bytes = target.as_bytes();
    let mut s_start = 0usize;
    loop {
        if s_start < site_bytes.len() && site_bytes[s_start] != b'.' {
            let s_hash = fnv1a_lower_bytes(&site_bytes[s_start..]);
            let mut t_start = 0usize;
            loop {
                if t_start < target_bytes.len() && target_bytes[t_start] != b'.' {
                    let t_hash = fnv1a_lower_bytes(&target_bytes[t_start..]);
                    if scoped.contains(&combine_pair(s_hash, t_hash)) {
                        return true;
                    }
                }
                match target_bytes[t_start..].iter().position(|&b| b == b'.') {
                    Some(rel) => {
                        t_start += rel + 1;
                        if t_start >= target_bytes.len() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
        match site_bytes[s_start..].iter().position(|&b| b == b'.') {
            Some(rel) => {
                s_start += rel + 1;
                if s_start >= site_bytes.len() {
                    break;
                }
            }
            None => break,
        }
    }
    false
}

/// Decision returned by [`DomainBlocker::check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockDecision {
    /// Request did not match any block rule (or blocker is disabled).
    Allow,
    /// Request matched a block rule and was blocked.
    Block,
    /// Request matched a block rule, but was allowed by an allowlist exception.
    AllowByException,
}

impl BlockDecision {
    #[inline]
    pub const fn is_blocked(self) -> bool {
        matches!(self, BlockDecision::Block)
    }
}

/// Live request-filtering counters for [`DomainBlocker`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockStats {
    pub checked: u64,
    pub blocked: u64,
    pub allowed_by_exception: u64,
}

impl BlockStats {
    /// Percentage of checked requests blocked, in permille (`0..=1000`).
    #[inline]
    pub const fn blocked_permille(&self) -> u32 {
        if self.checked == 0 {
            return 0;
        }
        ((self.blocked as u128 * 1000) / self.checked as u128) as u32
    }
}

/// Zero-overhead FNV-1a suffix-label domain & tracker blocker.
#[derive(Clone, Debug)]
pub struct DomainBlocker {
    blocked: BTreeSet<u64>,
    site_exceptions: BTreeSet<u64>,
    domain_exceptions: BTreeSet<u64>,
    scoped_exceptions: BTreeSet<u64>,
    enabled: bool,
    stats: BlockStats,
}

impl Default for DomainBlocker {
    fn default() -> Self {
        Self::new()
    }
}

impl DomainBlocker {
    /// Creates an empty, enabled blocker with no rules.
    pub fn new() -> Self {
        Self {
            blocked: BTreeSet::new(),
            site_exceptions: BTreeSet::new(),
            domain_exceptions: BTreeSet::new(),
            scoped_exceptions: BTreeSet::new(),
            enabled: true,
            stats: BlockStats::default(),
        }
    }

    /// Creates an enabled blocker preloaded with [`DEFAULT_TRACKER_RULES`].
    pub fn with_default_rules() -> Self {
        let mut blocker = Self::new();
        blocker.add_rules(DEFAULT_TRACKER_RULES.iter().copied());
        blocker
    }

    /// Enables or disables blocking globally.
    #[inline]
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Returns whether blocking is currently enabled.
    #[inline]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Number of distinct hashed domain rules currently loaded.
    #[inline]
    pub fn rule_count(&self) -> usize {
        self.blocked.len()
    }

    /// Adds a domain (and implicitly all its subdomains) to the blocklist.
    /// Returns `true` if the rule was newly inserted.
    pub fn add_rule(&mut self, domain: &str) -> bool {
        let host = extract_host(domain);
        if host.is_empty() {
            return false;
        }
        self.blocked.insert(fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Removes a domain rule from the blocklist.
    pub fn remove_rule(&mut self, domain: &str) -> bool {
        let host = extract_host(domain);
        if host.is_empty() {
            return false;
        }
        self.blocked.remove(&fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Bulk-inserts domain rules from an iterator.
    pub fn add_rules<'a>(&mut self, domains: impl IntoIterator<Item = &'a str>) {
        for d in domains {
            self.add_rule(d);
        }
    }

    /// Adds a per-site allowlist exception: when the top-level page matches
    /// `site_domain` (or a subdomain of it), requests are not blocked.
    pub fn add_site_exception(&mut self, site_domain: &str) -> bool {
        let host = extract_host(site_domain);
        if host.is_empty() {
            return false;
        }
        self.site_exceptions.insert(fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Removes a per-site allowlist exception.
    pub fn remove_site_exception(&mut self, site_domain: &str) -> bool {
        let host = extract_host(site_domain);
        if host.is_empty() {
            return false;
        }
        self.site_exceptions.remove(&fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Adds a global target-domain allowlist exception (exempts `domain` and
    /// its subdomains across all pages).
    pub fn add_domain_exception(&mut self, domain: &str) -> bool {
        let host = extract_host(domain);
        if host.is_empty() {
            return false;
        }
        self.domain_exceptions.insert(fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Removes a global target-domain allowlist exception.
    pub fn remove_domain_exception(&mut self, domain: &str) -> bool {
        let host = extract_host(domain);
        if host.is_empty() {
            return false;
        }
        self.domain_exceptions.remove(&fnv1a_lower_bytes(host.as_bytes()))
    }

    /// Adds a scoped exception allowing `target_domain` specifically when
    /// browsing `site_domain`.
    pub fn add_scoped_exception(&mut self, site_domain: &str, target_domain: &str) -> bool {
        let site = extract_host(site_domain);
        let target = extract_host(target_domain);
        if site.is_empty() || target.is_empty() {
            return false;
        }
        let key = combine_pair(
            fnv1a_lower_bytes(site.as_bytes()),
            fnv1a_lower_bytes(target.as_bytes()),
        );
        self.scoped_exceptions.insert(key)
    }

    /// Removes a scoped `(site_domain, target_domain)` exception.
    pub fn remove_scoped_exception(&mut self, site_domain: &str, target_domain: &str) -> bool {
        let site = extract_host(site_domain);
        let target = extract_host(target_domain);
        if site.is_empty() || target.is_empty() {
            return false;
        }
        let key = combine_pair(
            fnv1a_lower_bytes(site.as_bytes()),
            fnv1a_lower_bytes(target.as_bytes()),
        );
        self.scoped_exceptions.remove(&key)
    }

    /// Pure read-only check: returns `true` if `request` matches any blocklist
    /// rule, ignoring exceptions and without mutating [`BlockStats`].
    pub fn matches_blocklist(&self, request: &str) -> bool {
        let host = extract_host(request);
        matches_suffix_set(&self.blocked, host)
    }

    /// Evaluates `request` (hostname or full URL) loaded by optional top-level
    /// `page_site` (hostname or full URL), updating live [`BlockStats`].
    pub fn check(&mut self, request: &str, page_site: Option<&str>) -> BlockDecision {
        self.stats.checked = self.stats.checked.saturating_add(1);
        if !self.enabled {
            return BlockDecision::Allow;
        }
        let target = extract_host(request);
        if !matches_suffix_set(&self.blocked, target) {
            return BlockDecision::Allow;
        }
        if matches_suffix_set(&self.domain_exceptions, target) {
            self.stats.allowed_by_exception = self.stats.allowed_by_exception.saturating_add(1);
            return BlockDecision::AllowByException;
        }
        if let Some(site_raw) = page_site {
            let site = extract_host(site_raw);
            if matches_suffix_set(&self.site_exceptions, site)
                || matches_scoped_set(&self.scoped_exceptions, site, target)
            {
                self.stats.allowed_by_exception = self.stats.allowed_by_exception.saturating_add(1);
                return BlockDecision::AllowByException;
            }
        }
        self.stats.blocked = self.stats.blocked.saturating_add(1);
        BlockDecision::Block
    }

    /// Convenience wrapper around [`Self::check`] returning `true` if blocked.
    #[inline]
    pub fn should_block(&mut self, request: &str, page_site: Option<&str>) -> bool {
        self.check(request, page_site).is_blocked()
    }

    /// Returns a snapshot of live [`BlockStats`].
    #[inline]
    pub const fn stats(&self) -> BlockStats {
        self.stats
    }

    /// Resets all [`BlockStats`] counters to zero.
    #[inline]
    pub fn reset_stats(&mut self) {
        self.stats = BlockStats::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_host_handles_urls_ports_and_dots() {
        assert_eq!(extract_host("https://Sub.DoubleClick.NET:443/ads?x=1#top"), "Sub.DoubleClick.NET");
        assert_eq!(extract_host("//cdn.taboola.com/libtrc/impl.js"), "cdn.taboola.com");
        assert_eq!(extract_host("user:pass@tracker.example.org:8443/p"), "tracker.example.org");
        assert_eq!(extract_host(".ads.example.com."), "ads.example.com");
        assert_eq!(extract_host("http://[::1]:8080/test"), "::1");
        assert_eq!(extract_host("   "), "");
    }

    #[test]
    fn suffix_label_matching_is_exact_and_case_insensitive() {
        let mut blocker = DomainBlocker::new();
        assert!(blocker.add_rule("doubleclick.net"));
        assert!(!blocker.add_rule("DOUBLECLICK.NET")); // duplicate after lowercase

        // Exact domain and arbitrary subdomains match.
        assert_eq!(blocker.check("doubleclick.net", None), BlockDecision::Block);
        assert_eq!(blocker.check("ad.g.doubleclick.net", None), BlockDecision::Block);
        assert_eq!(blocker.check("https://PUBADS.G.DOUBLECLICK.NET/gampad", None), BlockDecision::Block);

        // Partial label prefix must NOT match (not a subdomain boundary).
        assert_eq!(blocker.check("notdoubleclick.net", None), BlockDecision::Allow);
        assert_eq!(blocker.check("doubleclick.net.example.org", None), BlockDecision::Allow);
        assert_eq!(blocker.check("example.com", None), BlockDecision::Allow);

        let st = blocker.stats();
        assert_eq!(st.checked, 6);
        assert_eq!(st.blocked, 3);
        assert_eq!(st.allowed_by_exception, 0);
        assert_eq!(st.blocked_permille(), 500);
    }

    #[test]
    fn per_site_and_scoped_exceptions_track_stats() {
        let mut blocker = DomainBlocker::with_default_rules();
        assert!(blocker.rule_count() >= 40);

        // Blocked on regular site.
        assert_eq!(
            blocker.check("https://www.google-analytics.com/g/collect", Some("https://news.example.com/article")),
            BlockDecision::Block
        );

        // Allowlist the entire site `trusted.example`.
        assert!(blocker.add_site_exception("trusted.example"));
        assert_eq!(
            blocker.check("https://www.google-analytics.com/g/collect", Some("https://shop.trusted.example/cart")),
            BlockDecision::AllowByException
        );
        // Benign request on allowlisted site is plain Allow, not AllowByException.
        assert_eq!(
            blocker.check("https://cdn.trusted.example/app.js", Some("https://shop.trusted.example/cart")),
            BlockDecision::Allow
        );

        // Scoped exception: allow only `hotjar.com` on `app.example.org`.
        assert!(blocker.add_scoped_exception("app.example.org", "hotjar.com"));
        assert_eq!(
            blocker.check("static.hotjar.com", Some("https://app.example.org/dashboard")),
            BlockDecision::AllowByException
        );
        // Other trackers on `app.example.org` are still blocked.
        assert_eq!(
            blocker.check("cdn.taboola.com", Some("https://app.example.org/dashboard")),
            BlockDecision::Block
        );

        // Global domain exception overrides blocklist everywhere.
        assert!(blocker.add_domain_exception("clarity.ms"));
        assert_eq!(
            blocker.check("www.clarity.ms", Some("https://other.example.net")),
            BlockDecision::AllowByException
        );

        let st = blocker.stats();
        assert_eq!(st.checked, 6);
        assert_eq!(st.blocked, 2);
        assert_eq!(st.allowed_by_exception, 3);
    }

    #[test]
    fn disable_toggle_and_rule_removal() {
        let mut blocker = DomainBlocker::with_default_rules();
        assert!(blocker.should_block("pixel.facebook.com", None));

        blocker.set_enabled(false);
        assert!(!blocker.should_block("pixel.facebook.com", None));
        blocker.set_enabled(true);

        assert!(blocker.remove_rule("pixel.facebook.com"));
        assert!(!blocker.should_block("pixel.facebook.com", None));

        blocker.reset_stats();
        assert_eq!(blocker.stats(), BlockStats::default());
    }
}
