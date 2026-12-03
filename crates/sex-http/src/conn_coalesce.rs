// SPDX-License-Identifier: GPL-3.0-only
//! RFC 9113 §9.1.1 / RFC 9114 §3.3 HTTP/2 & HTTP/3 Connection Coalescer.
//!
//! Pure `#![no_std]` + `alloc` sans-I/O connection pooling & coalescing engine:
//! - Matches candidate HTTPS origins against active TLS connections by shared
//!   resolved IP address (`IPv4` / `IPv6`) and X.509 Subject Alternative Name (SAN)
//!   exact or single-label wildcard match (e.g. `*.cdn.example.com`).
//! - Respects `421 Misdirected Request` origin blacklisting per connection so
//!   misdirected origins split cleanly onto a dedicated connection.
//! - Isolates connections with client certificates or distinct credential partitions.
//! - Tracks handshakes-saved and coalescing telemetry.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

/// Transport protocol of an active multiplexed TLS connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CoalesceProtocol {
    /// HTTP/2 over TLS (RFC 9113 §9.1.1).
    H2,
    /// HTTP/3 over QUIC / TLS 1.3 (RFC 9114 §3.3).
    H3,
}

/// Resolved peer IP address (`#![no_std]`-portable IPv4/IPv6 representation).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResolvedIp {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl ResolvedIp {
    /// Convenience constructor for an IPv4 address.
    #[inline]
    pub const fn v4(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self::V4([a, b, c, d])
    }

    /// Convenience constructor for an IPv6 address.
    #[inline]
    pub const fn v6(octets: [u8; 16]) -> Self {
        Self::V6(octets)
    }
}

/// Normalized HTTP origin `(scheme, host, port)`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl Origin {
    /// Creates a normalized origin (lowercase ASCII scheme and host, trailing dot stripped).
    pub fn new(scheme: &str, host: &str, port: u16) -> Self {
        let norm_scheme = scheme.to_ascii_lowercase();
        let trimmed_host = host.trim_end_matches('.');
        let norm_host = trimmed_host.to_ascii_lowercase();
        Self {
            scheme: norm_scheme,
            host: norm_host,
            port,
        }
    }

    /// Creates an `https` origin on the given host and port.
    pub fn https(host: &str, port: u16) -> Self {
        Self::new("https", host, port)
    }

    /// Returns `true` if this origin uses the `https` scheme.
    #[inline]
    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }
}

/// Verified TLS certificate identity metadata for an active connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsCertInfo {
    /// DNS Subject Alternative Names (exact hosts or single-label wildcards like `*.cdn.example.com`).
    pub san_dns: Vec<String>,
    /// IP Subject Alternative Names (for direct IP origins).
    pub san_ips: Vec<ResolvedIp>,
    /// True if TLS client authentication (mTLS) was negotiated on this connection.
    pub has_client_cert: bool,
}

impl TlsCertInfo {
    /// Creates certificate metadata with the given DNS SAN entries and no client certificate.
    pub fn from_dns_sans(sans: &[&str]) -> Self {
        Self {
            san_dns: sans.iter().map(|s| s.to_ascii_lowercase()).collect(),
            san_ips: Vec::new(),
            has_client_cert: false,
        }
    }

    /// Returns `true` if any DNS SAN entry authorizes `host`.
    pub fn covers_host(&self, host: &str) -> bool {
        self.san_dns.iter().any(|san| san_matches_host(san, host))
    }

    /// Returns `true` if any IP SAN entry matches `ip`.
    pub fn covers_ip(&self, ip: ResolvedIp) -> bool {
        self.san_ips.contains(&ip)
    }
}

/// Returns `true` if `host` looks like a raw IPv4 or bracketed/unbracketed IPv6 literal.
fn is_ip_literal(host: &str) -> bool {
    if host.contains(':') {
        return true;
    }
    let mut parts = 0usize;
    for part in host.split('.') {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        parts += 1;
    }
    parts == 4
}

/// Validates RFC 6125 / RFC 9113 §9.1.1 DNS SAN matching (exact or single-label leftmost wildcard).
///
/// Rules enforced:
/// - Matching is ASCII case-insensitive; optional trailing root dot is stripped.
/// - Exact match: `san` equals `host`.
/// - Wildcard match: `san` must be of the form `*.<suffix>` where `<suffix>` contains
///   at least two non-empty labels (rejects `*` and `*.com`), `host` is not an IP literal,
///   and `host` has exactly one non-empty label preceding `.<suffix>`.
///   - `*.cdn.example.com` matches `img.cdn.example.com` and `a.cdn.example.com`.
///   - `*.cdn.example.com` does NOT match `cdn.example.com` or `a.b.cdn.example.com`.
pub fn san_matches_host(san: &str, host: &str) -> bool {
    let san = san.trim_end_matches('.');
    let host = host.trim_end_matches('.');

    if san.is_empty() || host.is_empty() {
        return false;
    }

    if let Some(suffix) = san.strip_prefix("*.") {
        // Wildcards never match raw IP literals.
        if is_ip_literal(host) {
            return false;
        }
        // Reject overly broad wildcards such as `*.com` or `*..example.com`.
        let mut suffix_labels = 0usize;
        for label in suffix.split('.') {
            if label.is_empty() || label.contains('*') {
                return false;
            }
            suffix_labels += 1;
        }
        if suffix_labels < 2 {
            return false;
        }

        // Host must end with `.<suffix>` and have exactly one non-empty leftmost label.
        if host.len() <= suffix.len() + 1 {
            return false;
        }
        let split_at = host.len() - suffix.len();
        if !host.is_char_boundary(split_at) {
            return false;
        }
        let (prefix_with_dot, host_suffix) = host.split_at(split_at);
        if !host_suffix.eq_ignore_ascii_case(suffix) {
            return false;
        }
        let Some(left_label) = prefix_with_dot.strip_suffix('.') else {
            return false;
        };
        !left_label.is_empty() && !left_label.contains('.')
    } else {
        // Reject partial/embedded wildcards like `a*.example.com` or `foo.*.example.com`.
        if san.contains('*') {
            return false;
        }
        san.eq_ignore_ascii_case(host)
    }
}

/// Active TLS connection tracked by [`ConnCoalescer`].
#[derive(Clone, Debug)]
pub struct ActiveTlsConn {
    pub id: u64,
    pub protocol: CoalesceProtocol,
    pub primary_origin: Origin,
    pub peer_ip: ResolvedIp,
    pub cert: TlsCertInfo,
    /// Credential/privacy partition key (e.g. anonymous vs credentialed mode).
    pub credentials_partition: u64,
    /// True once `GOAWAY` or graceful shutdown has started; draining connections do not accept new origins.
    pub draining: bool,
    /// Origins explicitly rejected with `421 Misdirected Request` on this connection.
    blacklisted_origins: BTreeSet<Origin>,
    /// Non-primary origins that have been coalesced onto this connection.
    coalesced_origins: BTreeSet<Origin>,
}

impl ActiveTlsConn {
    /// Returns the set of origins blacklisted via `421 Misdirected Request` on this connection.
    pub fn blacklisted_origins(&self) -> &BTreeSet<Origin> {
        &self.blacklisted_origins
    }

    /// Returns the set of non-primary origins currently coalesced onto this connection.
    pub fn coalesced_origins(&self) -> &BTreeSet<Origin> {
        &self.coalesced_origins
    }
}

/// Reason why a candidate origin could not reuse or coalesce onto an existing connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoCoalesceReason {
    /// Origin scheme is not `https` (cleartext origins must not coalesce across hosts).
    NotHttps,
    /// No active non-draining connection exists for the requested protocol & port.
    NoActiveConnection,
    /// Candidate resolved IPs did not intersect any active connection's peer IP.
    NoSharedIp,
    /// Shared IP existed, but certificate SAN did not authorize the candidate origin.
    SanMismatch,
    /// Candidate connection was blacklisted due to a prior `421 Misdirected Request`.
    MisdirectedBlacklisted,
    /// Candidate connection had mTLS client-cert or credential-partition isolation.
    CredentialsIsolated,
}

/// Outcome of [`ConnCoalescer::select_connection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoalesceDecision {
    /// Reused an active connection whose primary origin matches the candidate.
    ReusePrimary { conn_id: u64 },
    /// Coalesced a different origin onto an existing active connection (TLS/QUIC handshake saved!).
    Coalesced { conn_id: u64 },
    /// No eligible connection found; caller must open a new TLS/QUIC connection.
    NewConnection { reason: NoCoalesceReason },
}

/// Telemetry counters tracked by [`ConnCoalescer`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoalescerTelemetry {
    /// Total TLS/QUIC handshakes avoided by coalescing a distinct origin onto an existing connection.
    pub handshakes_saved: u64,
    /// Total lookups that reused an existing connection's primary origin.
    pub same_origin_reuses: u64,
    /// Total lookups that required opening a new connection.
    pub new_connections: u64,
    /// Total `421 Misdirected Request` origin-connection blacklistings recorded.
    pub misdirected_421_splits: u64,
    /// Total candidate checks rejected due to certificate SAN mismatch despite shared IP.
    pub san_mismatches: u64,
}

/// RFC 9113 §9.1.1 / RFC 9114 §3.3 HTTP/2 & HTTP/3 Connection Coalescer.
#[derive(Clone, Debug, Default)]
pub struct ConnCoalescer {
    connections: BTreeMap<u64, ActiveTlsConn>,
    /// Global pair blacklist `(primary_origin, misdirected_origin)` for connections that returned 421,
    /// preventing re-coalescing onto a replacement connection to the same primary origin.
    misdirected_pairs: BTreeSet<(Origin, Origin)>,
    telemetry: CoalescerTelemetry,
}

impl ConnCoalescer {
    /// Creates an empty connection coalescer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an active TLS HTTP/2 or HTTP/3 connection.
    pub fn register_connection(
        &mut self,
        id: u64,
        protocol: CoalesceProtocol,
        primary_origin: Origin,
        peer_ip: ResolvedIp,
        cert: TlsCertInfo,
    ) {
        self.register_connection_with_partition(id, protocol, primary_origin, peer_ip, cert, 0);
    }

    /// Registers an active TLS connection with an explicit credentials partition key.
    pub fn register_connection_with_partition(
        &mut self,
        id: u64,
        protocol: CoalesceProtocol,
        primary_origin: Origin,
        peer_ip: ResolvedIp,
        cert: TlsCertInfo,
        credentials_partition: u64,
    ) {
        let conn = ActiveTlsConn {
            id,
            protocol,
            primary_origin,
            peer_ip,
            cert,
            credentials_partition,
            draining: false,
            blacklisted_origins: BTreeSet::new(),
            coalesced_origins: BTreeSet::new(),
        };
        self.connections.insert(id, conn);
    }

    /// Marks a connection as draining (e.g. after receiving `GOAWAY`).
    pub fn mark_draining(&mut self, conn_id: u64) -> bool {
        if let Some(conn) = self.connections.get_mut(&conn_id) {
            conn.draining = true;
            true
        } else {
            false
        }
    }

    /// Removes a closed connection from the pool.
    pub fn remove_connection(&mut self, conn_id: u64) -> Option<ActiveTlsConn> {
        self.connections.remove(&conn_id)
    }

    /// Returns a reference to an active connection by ID.
    pub fn get_connection(&self, conn_id: u64) -> Option<&ActiveTlsConn> {
        self.connections.get(&conn_id)
    }

    /// Number of tracked connections.
    pub fn active_count(&self) -> usize {
        self.connections.values().filter(|c| !c.draining).count()
    }

    /// Returns current coalescing telemetry counters.
    #[inline]
    pub fn telemetry(&self) -> CoalescerTelemetry {
        self.telemetry
    }

    /// Records a `421 Misdirected Request` response for `origin` on `conn_id`.
    ///
    /// Blacklists `origin` on `conn_id` (and against `conn.primary_origin`) so subsequent
    /// requests for `origin` will not coalesce onto `conn_id` and instead split to a dedicated
    /// connection.
    pub fn record_misdirected_421(&mut self, conn_id: u64, origin: &Origin) -> bool {
        let Some(conn) = self.connections.get_mut(&conn_id) else {
            return false;
        };
        conn.coalesced_origins.remove(origin);
        let inserted = conn.blacklisted_origins.insert(origin.clone());
        self.misdirected_pairs
            .insert((conn.primary_origin.clone(), origin.clone()));
        if inserted {
            self.telemetry.misdirected_421_splits =
                self.telemetry.misdirected_421_splits.saturating_add(1);
        }
        true
    }

    /// Selects an existing connection (same-origin reuse or RFC 9113/9114 coalescing) for
    /// `candidate_origin` given its resolved IP addresses, using default credential partition `0`.
    pub fn select_connection(
        &mut self,
        protocol: CoalesceProtocol,
        candidate_origin: &Origin,
        resolved_ips: &[ResolvedIp],
    ) -> CoalesceDecision {
        self.select_connection_with_partition(protocol, candidate_origin, resolved_ips, 0)
    }

    /// Selects an existing connection for `candidate_origin` within `credentials_partition`.
    pub fn select_connection_with_partition(
        &mut self,
        protocol: CoalesceProtocol,
        candidate_origin: &Origin,
        resolved_ips: &[ResolvedIp],
        credentials_partition: u64,
    ) -> CoalesceDecision {
        // Pass 1: exact primary-origin match (works even if DNS returns a different CDN edge IP,
        // provided the connection is active, same protocol/partition, and not 421-blacklisted).
        for conn in self.connections.values() {
            if conn.draining
                || conn.protocol != protocol
                || conn.credentials_partition != credentials_partition
            {
                continue;
            }
            if conn.primary_origin == *candidate_origin
                && !conn.blacklisted_origins.contains(candidate_origin)
            {
                self.telemetry.same_origin_reuses =
                    self.telemetry.same_origin_reuses.saturating_add(1);
                return CoalesceDecision::ReusePrimary { conn_id: conn.id };
            }
        }

        // Cross-origin coalescing requires HTTPS (TLS certificate authority).
        if !candidate_origin.is_https() {
            self.telemetry.new_connections = self.telemetry.new_connections.saturating_add(1);
            return CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::NotHttps,
            };
        }

        // Pass 2: cross-origin coalescing (RFC 9113 §9.1.1 / RFC 9114 §3.3).
        let mut saw_active_same_port = false;
        let mut saw_shared_ip = false;
        let mut saw_san_mismatch = false;
        let mut saw_blacklisted = false;
        let mut saw_isolated = false;
        let mut chosen_conn_id: Option<u64> = None;

        for conn in self.connections.values() {
            if conn.draining || conn.protocol != protocol {
                continue;
            }
            if !conn.primary_origin.is_https() || conn.primary_origin.port != candidate_origin.port
            {
                continue;
            }
            saw_active_same_port = true;

            if conn.credentials_partition != credentials_partition || conn.cert.has_client_cert {
                saw_isolated = true;
                continue;
            }

            // Must share at least one resolved IP address.
            if !resolved_ips.contains(&conn.peer_ip) {
                continue;
            }
            saw_shared_ip = true;

            // Respect 421 Misdirected Request blacklisting.
            if conn.blacklisted_origins.contains(candidate_origin)
                || self
                    .misdirected_pairs
                    .contains(&(conn.primary_origin.clone(), candidate_origin.clone()))
            {
                saw_blacklisted = true;
                continue;
            }

            // Certificate SAN must cover the candidate host.
            if !conn.cert.covers_host(&candidate_origin.host) {
                saw_san_mismatch = true;
                self.telemetry.san_mismatches = self.telemetry.san_mismatches.saturating_add(1);
                continue;
            }

            chosen_conn_id = Some(conn.id);
            break;
        }

        if let Some(conn_id) = chosen_conn_id {
            if let Some(conn) = self.connections.get_mut(&conn_id) {
                conn.coalesced_origins.insert(candidate_origin.clone());
            }
            self.telemetry.handshakes_saved = self.telemetry.handshakes_saved.saturating_add(1);
            return CoalesceDecision::Coalesced { conn_id };
        }

        self.telemetry.new_connections = self.telemetry.new_connections.saturating_add(1);
        let reason = if saw_blacklisted {
            NoCoalesceReason::MisdirectedBlacklisted
        } else if saw_san_mismatch {
            NoCoalesceReason::SanMismatch
        } else if saw_isolated && !saw_shared_ip {
            NoCoalesceReason::CredentialsIsolated
        } else if saw_active_same_port {
            NoCoalesceReason::NoSharedIp
        } else {
            NoCoalesceReason::NoActiveConnection
        };

        CoalesceDecision::NewConnection { reason }
    }

    /// Formats a compact human-readable telemetry summary string.
    pub fn telemetry_summary(&self) -> String {
        alloc::format!(
            "handshakes_saved={} same_origin={} new_conns={} splits_421={} san_mismatches={}",
            self.telemetry.handshakes_saved,
            self.telemetry.same_origin_reuses,
            self.telemetry.new_connections,
            self.telemetry.misdirected_421_splits,
            self.telemetry.san_mismatches,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn san_wildcard_and_exact_matching_rules() {
        // Exact matches (case-insensitive, trailing dot allowed).
        assert!(san_matches_host("example.com", "example.com"));
        assert!(san_matches_host("Example.COM", "example.com."));
        assert!(!san_matches_host("example.com", "sub.example.com"));

        // Single-label wildcard matches.
        assert!(san_matches_host("*.cdn.example.com", "img.cdn.example.com"));
        assert!(san_matches_host("*.cdn.example.com", "API.CDN.EXAMPLE.COM"));

        // Wildcard must NOT match apex or multi-level subdomains.
        assert!(!san_matches_host("*.cdn.example.com", "cdn.example.com"));
        assert!(!san_matches_host(
            "*.cdn.example.com",
            "a.b.cdn.example.com"
        ));

        // Overly broad or malformed wildcards must be rejected.
        assert!(!san_matches_host("*", "example.com"));
        assert!(!san_matches_host("*.com", "example.com"));
        assert!(!san_matches_host("a*.cdn.example.com", "ab.cdn.example.com"));
        assert!(!san_matches_host("*.1.2.3", "4.1.2.3"));
    }

    #[test]
    fn coalesces_h2_and_h3_origins_with_shared_ip_and_san_wildcard() {
        let mut coalescer = ConnCoalescer::new();
        let edge_ip = ResolvedIp::v4(203, 0, 113, 10);
        let other_ip = ResolvedIp::v4(203, 0, 113, 99);

        let cert = TlsCertInfo::from_dns_sans(&["cdn.example.com", "*.cdn.example.com"]);
        coalescer.register_connection(
            1,
            CoalesceProtocol::H2,
            Origin::https("cdn.example.com", 443),
            edge_ip,
            cert.clone(),
        );
        coalescer.register_connection(
            2,
            CoalesceProtocol::H3,
            Origin::https("cdn.example.com", 443),
            edge_ip,
            cert,
        );

        // Candidate origin sharing edge IP and covered by `*.cdn.example.com` coalesces on H2.
        let img_origin = Origin::https("img.cdn.example.com", 443);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &img_origin, &[other_ip, edge_ip]),
            CoalesceDecision::Coalesced { conn_id: 1 }
        );

        // Same origin on H3 coalesces onto H3 connection 2.
        let video_origin = Origin::https("video.cdn.example.com", 443);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H3, &video_origin, &[edge_ip]),
            CoalesceDecision::Coalesced { conn_id: 2 }
        );

        // Primary origin reuse increments same_origin_reuses, not handshakes_saved.
        assert_eq!(
            coalescer.select_connection(
                CoalesceProtocol::H2,
                &Origin::https("cdn.example.com", 443),
                &[edge_ip]
            ),
            CoalesceDecision::ReusePrimary { conn_id: 1 }
        );

        // Unrelated host sharing IP fails SAN check.
        let unrelated = Origin::https("evil.other.net", 443);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &unrelated, &[edge_ip]),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::SanMismatch
            }
        );

        // Matching SAN but disjoint resolved IPs fails IP check.
        let static_origin = Origin::https("static.cdn.example.com", 443);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &static_origin, &[other_ip]),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::NoSharedIp
            }
        );

        let stats = coalescer.telemetry();
        assert_eq!(stats.handshakes_saved, 2);
        assert_eq!(stats.same_origin_reuses, 1);
        assert_eq!(stats.new_connections, 2);
        assert_eq!(stats.san_mismatches, 1);
        assert!(coalescer.telemetry_summary().contains("handshakes_saved=2"));
    }

    #[test]
    fn misdirected_421_blacklists_origin_and_forces_connection_split() {
        let mut coalescer = ConnCoalescer::new();
        let edge_ip = ResolvedIp::v6([0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let cert = TlsCertInfo::from_dns_sans(&["*.cdn.example.com"]);

        coalescer.register_connection(
            10,
            CoalesceProtocol::H2,
            Origin::https("a.cdn.example.com", 443),
            edge_ip,
            cert.clone(),
        );

        let b_origin = Origin::https("b.cdn.example.com", 443);
        // Initially coalesces onto connection 10.
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &b_origin, &[edge_ip]),
            CoalesceDecision::Coalesced { conn_id: 10 }
        );
        assert_eq!(coalescer.telemetry().handshakes_saved, 1);

        // Server responds with 421 Misdirected Request for b.cdn.example.com on conn 10.
        assert!(coalescer.record_misdirected_421(10, &b_origin));
        assert_eq!(coalescer.telemetry().misdirected_421_splits, 1);

        // Subsequent lookup for b.cdn.example.com MUST NOT coalesce onto conn 10.
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &b_origin, &[edge_ip]),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::MisdirectedBlacklisted
            }
        );

        // Other sibling origin c.cdn.example.com can still coalesce onto conn 10.
        let c_origin = Origin::https("c.cdn.example.com", 443);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &c_origin, &[edge_ip]),
            CoalesceDecision::Coalesced { conn_id: 10 }
        );

        // Once b.cdn.example.com opens its own dedicated connection 11, it reuses conn 11.
        coalescer.register_connection(11, CoalesceProtocol::H2, b_origin.clone(), edge_ip, cert);
        assert_eq!(
            coalescer.select_connection(CoalesceProtocol::H2, &b_origin, &[edge_ip]),
            CoalesceDecision::ReusePrimary { conn_id: 11 }
        );
    }

    #[test]
    fn non_https_draining_and_client_cert_connections_do_not_coalesce() {
        let mut coalescer = ConnCoalescer::new();
        let ip = ResolvedIp::v4(198, 51, 100, 7);

        let mut mtls_cert = TlsCertInfo::from_dns_sans(&["*.corp.example.com"]);
        mtls_cert.has_client_cert = true;
        coalescer.register_connection(
            1,
            CoalesceProtocol::H2,
            Origin::https("a.corp.example.com", 443),
            ip,
            mtls_cert,
        );

        // Cleartext HTTP never coalesces.
        assert_eq!(
            coalescer.select_connection(
                CoalesceProtocol::H2,
                &Origin::new("http", "b.corp.example.com", 80),
                &[ip]
            ),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::NotHttps
            }
        );

        // mTLS client-cert connection does not coalesce cross-origin.
        assert_eq!(
            coalescer.select_connection(
                CoalesceProtocol::H2,
                &Origin::https("b.corp.example.com", 443),
                &[ip]
            ),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::CredentialsIsolated
            }
        );

        // Remove mTLS connection, then verify a draining connection is skipped.
        assert!(coalescer.remove_connection(1).is_some());
        coalescer.register_connection(
            2,
            CoalesceProtocol::H2,
            Origin::https("a.cdn.example.com", 443),
            ip,
            TlsCertInfo::from_dns_sans(&["*.cdn.example.com"]),
        );
        assert!(coalescer.mark_draining(2));
        assert_eq!(coalescer.active_count(), 0);
        assert_eq!(
            coalescer.select_connection(
                CoalesceProtocol::H2,
                &Origin::https("b.cdn.example.com", 443),
                &[ip]
            ),
            CoalesceDecision::NewConnection {
                reason: NoCoalesceReason::NoActiveConnection
            }
        );
    }
}
