// SPDX-License-Identifier: GPL-3.0-only
//! Live `SexNet` -> Kaleidoscope HTTP/2 & HTTP/3 Transport Bridge.
//!
//! Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero external crate
//! dependencies, integer-only math (`+soft-float` safe):
//! - **DoH / DoQ DNS Resolution Cache** ([`DnsCache`], [`DnsResolution`]):
//!   TTL-bounded positive and negative (NXDOMAIN) caching with deterministic
//!   eviction.
//! - **Collar Egress Allowlist & SSRF Guard** ([`CollarEgressPolicy`]):
//!   Blocks loopback (`127.0.0.0/8`, `::1`), RFC 1918 private networks
//!   (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), link-local / cloud
//!   metadata (`169.254.0.0/16`, `169.254.169.254`, `fe80::/10`, `fd00:ec2::254`),
//!   IPv4-mapped IPv6 bypasses (`::ffff:127.0.0.1`), and CGNAT (`100.64.0.0/10`)
//!   for untrusted web origins while honoring explicit Collar allowlists.
//! - **Per-Origin H2/H3 Connection Pooling & Coalescing** ([`OriginPool`],
//!   [`PooledConnection`], [`TlsAlpnState`]): Enforces per-origin connection
//!   caps, TLS 1.3 ALPN negotiation (`h3` / `h2` / `http/1.1`), stream
//!   multiplexing, and cross-origin H2/H3 connection coalescing when IP + port
//!   and SAN allowlist match.
//! - **QoS Priority & CoDel/DRR Scheduling** ([`TransportQoSClass`],
//!   [`BridgeQoSScheduler`]): Strict priority for `InteractiveDocument`,
//!   weighted Deficit Round Robin (DRR) for `Subresource` > `Media4K60` >
//!   `BackgroundFetch`, plus integer CoDel sojourn-time protection.
//! - **Bounded Send/Recv Flow-Control Windows** ([`SocketStream`]): Enforces
//!   per-stream and per-connection windows, surfacing explicit backpressure
//!   when windows hit zero and replenishing on `WINDOW_UPDATE` / `MAX_STREAM_DATA`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Default maximum concurrent connections per origin.
pub const DEFAULT_MAX_CONNS_PER_ORIGIN: usize = 6;
/// Default maximum concurrent multiplexed streams per H2/H3 connection.
pub const DEFAULT_MAX_STREAMS_PER_CONN: u32 = 100;
/// Default initial HTTP/2 / HTTP/3 per-stream flow-control window (64 KiB).
pub const DEFAULT_STREAM_WINDOW_BYTES: u32 = 65_535;
/// Default initial connection-level flow-control window (256 KiB).
pub const DEFAULT_CONN_WINDOW_BYTES: u32 = 256 * 1024;
/// RFC 9113 maximum flow-control window size (`2^31 - 1`).
pub const MAX_FLOW_CONTROL_WINDOW: u32 = 0x7FFF_FFFF;
/// Default DNS cache entry cap.
pub const DEFAULT_DNS_CACHE_CAPACITY: usize = 256;
/// Default negative DNS cache TTL (30 seconds).
pub const DEFAULT_NEGATIVE_DNS_TTL_MS: u64 = 30_000;
/// Default idle pooled connection timeout (60 seconds).
pub const DEFAULT_IDLE_CONN_TIMEOUT_MS: u64 = 60_000;
/// CoDel observation interval (100 ms in microseconds).
pub const CODEL_INTERVAL_US: u64 = 100_000;

/// IP address representation (`no_std`, no external crate dependencies).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IpAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl IpAddr {
    /// Constructs an IPv4 address from 4 octets.
    #[inline]
    pub const fn v4(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self::V4([a, b, c, d])
    }

    /// Constructs an IPv6 address from 16 octets.
    #[inline]
    pub const fn v6(octets: [u8; 16]) -> Self {
        Self::V6(octets)
    }

    /// Extracts an embedded IPv4 address if this is an IPv4-mapped IPv6 address
    /// (`::ffff:a.b.c.d`).
    pub const fn to_ipv4_mapped(&self) -> Option<[u8; 4]> {
        match *self {
            Self::V6(b) => {
                if b[0] == 0
                    && b[1] == 0
                    && b[2] == 0
                    && b[3] == 0
                    && b[4] == 0
                    && b[5] == 0
                    && b[6] == 0
                    && b[7] == 0
                    && b[8] == 0
                    && b[9] == 0
                    && b[10] == 0xFF
                    && b[11] == 0xFF
                {
                    Some([b[12], b[13], b[14], b[15]])
                } else {
                    None
                }
            }
            Self::V4(_) => None,
        }
    }

    /// Returns `true` if the address is loopback (`127.0.0.0/8` or `::1`).
    pub const fn is_loopback(&self) -> bool {
        match *self {
            Self::V4([a, _, _, _]) => a == 127,
            Self::V6(b) => {
                if let Some([a, _, _, _]) = self.to_ipv4_mapped() {
                    return a == 127;
                }
                b[0] == 0
                    && b[1] == 0
                    && b[2] == 0
                    && b[3] == 0
                    && b[4] == 0
                    && b[5] == 0
                    && b[6] == 0
                    && b[7] == 0
                    && b[8] == 0
                    && b[9] == 0
                    && b[10] == 0
                    && b[11] == 0
                    && b[12] == 0
                    && b[13] == 0
                    && b[14] == 0
                    && b[15] == 1
            }
        }
    }

    /// Returns `true` if the address is unspecified (`0.0.0.0` or `::`).
    pub const fn is_unspecified(&self) -> bool {
        match *self {
            Self::V4([0, 0, 0, 0]) => true,
            Self::V4(_) => false,
            Self::V6(b) => {
                if let Some([0, 0, 0, 0]) = self.to_ipv4_mapped() {
                    return true;
                }
                b[0] == 0
                    && b[1] == 0
                    && b[2] == 0
                    && b[3] == 0
                    && b[4] == 0
                    && b[5] == 0
                    && b[6] == 0
                    && b[7] == 0
                    && b[8] == 0
                    && b[9] == 0
                    && b[10] == 0
                    && b[11] == 0
                    && b[12] == 0
                    && b[13] == 0
                    && b[14] == 0
                    && b[15] == 0
            }
        }
    }

    /// Returns `true` if the address is a cloud instance metadata endpoint
    /// (`169.254.169.254`, `100.100.100.200`, or AWS IPv6 `fd00:ec2::254`).
    pub const fn is_cloud_metadata(&self) -> bool {
        match *self {
            Self::V4([169, 254, 169, 254]) | Self::V4([100, 100, 100, 200]) => true,
            Self::V4(_) => false,
            Self::V6(b) => {
                if let Some(v4) = self.to_ipv4_mapped() {
                    return Self::V4(v4).is_cloud_metadata();
                }
                // fd00:0ec2::0254
                b[0] == 0xFD
                    && b[1] == 0x00
                    && b[2] == 0x0E
                    && b[3] == 0xC2
                    && b[4] == 0
                    && b[5] == 0
                    && b[6] == 0
                    && b[7] == 0
                    && b[8] == 0
                    && b[9] == 0
                    && b[10] == 0
                    && b[11] == 0
                    && b[12] == 0
                    && b[13] == 0
                    && b[14] == 0x02
                    && b[15] == 0x54
            }
        }
    }

    /// Returns `true` if the address is link-local (`169.254.0.0/16` or `fe80::/10`).
    pub const fn is_link_local(&self) -> bool {
        match *self {
            Self::V4([169, 254, _, _]) => true,
            Self::V4(_) => false,
            Self::V6(b) => {
                if let Some(v4) = self.to_ipv4_mapped() {
                    return Self::V4(v4).is_link_local();
                }
                b[0] == 0xFE && (b[1] & 0xC0) == 0x80
            }
        }
    }

    /// Returns `true` if the address is RFC 1918 private (`10.0.0.0/8`,
    /// `172.16.0.0/12`, `192.168.0.0/16`), RFC 6598 CGNAT (`100.64.0.0/10`),
    /// or IPv6 Unique Local (`fc00::/7`).
    pub const fn is_private_or_internal(&self) -> bool {
        match *self {
            Self::V4([10, _, _, _]) => true,
            Self::V4([172, b, _, _]) if b >= 16 && b <= 31 => true,
            Self::V4([192, 168, _, _]) => true,
            Self::V4([100, b, _, _]) if b >= 64 && b <= 127 => true,
            Self::V4(_) => false,
            Self::V6(b) => {
                if let Some(v4) = self.to_ipv4_mapped() {
                    return Self::V4(v4).is_private_or_internal();
                }
                (b[0] & 0xFE) == 0xFC
            }
        }
    }

    /// Returns `true` if an untrusted web origin MUST be blocked from connecting
    /// to this IP under SSRF protection rules.
    pub const fn is_ssrf_blocked(&self) -> bool {
        self.is_cloud_metadata()
            || self.is_loopback()
            || self.is_unspecified()
            || self.is_link_local()
            || self.is_private_or_internal()
    }
}

/// Trust classification of the Kaleidoscope requesting origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginTrust {
    /// Standard web origin: strictly blocked from loopback, RFC 1918 private,
    /// link-local, and cloud metadata IPs unless explicitly Collar-allowlisted.
    UntrustedWeb,
    /// Explicitly granted Collar capability for private/LAN egress (cloud
    /// metadata IPs remain blocked unless `block_metadata_always == false`).
    CollarAllowlisted,
}

/// Collar egress allowlist and SSRF protection policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollarEgressPolicy {
    /// Hostnames explicitly allowlisted by Collar for private-IP egress.
    pub allowlisted_hosts: Vec<String>,
    /// Specific IPs explicitly allowlisted by Collar.
    pub allowlisted_ips: Vec<IpAddr>,
    /// Always block cloud metadata IPs (`169.254.169.254`, etc.) even for
    /// allowlisted origins.
    pub block_metadata_always: bool,
}

impl Default for CollarEgressPolicy {
    fn default() -> Self {
        Self {
            allowlisted_hosts: Vec::new(),
            allowlisted_ips: Vec::new(),
            block_metadata_always: true,
        }
    }
}

impl CollarEgressPolicy {
    /// Creates a strict default Collar egress policy.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a hostname to the Collar private-egress allowlist.
    pub fn allow_host(&mut self, host: &str) {
        let lower = host.to_ascii_lowercase();
        if !self.allowlisted_hosts.iter().any(|h| h == &lower) {
            self.allowlisted_hosts.push(lower);
        }
    }

    /// Adds a specific IP address to the Collar egress allowlist.
    pub fn allow_ip(&mut self, ip: IpAddr) {
        if !self.allowlisted_ips.contains(&ip) {
            self.allowlisted_ips.push(ip);
        }
    }

    /// Validates whether `host` resolving to `ip` is allowed for `trust`.
    pub fn check_egress(
        &self,
        host: &str,
        ip: IpAddr,
        trust: OriginTrust,
    ) -> Result<(), TransportError> {
        if self.block_metadata_always && ip.is_cloud_metadata() {
            return Err(TransportError::SsrfMetadataBlocked(ip));
        }

        if !ip.is_ssrf_blocked() {
            return Ok(());
        }

        match trust {
            OriginTrust::CollarAllowlisted => Ok(()),
            OriginTrust::UntrustedWeb => {
                let lower = host.to_ascii_lowercase();
                if self.allowlisted_hosts.iter().any(|h| h == &lower)
                    || self.allowlisted_ips.contains(&ip)
                {
                    Ok(())
                } else if ip.is_cloud_metadata() {
                    Err(TransportError::SsrfMetadataBlocked(ip))
                } else {
                    Err(TransportError::SsrfPrivateIpBlocked(ip))
                }
            }
        }
    }
}

/// Encrypted DNS transport protocol used to populate [`DnsResolution`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsProtocol {
    /// RFC 8484 DNS-over-HTTPS.
    DoH,
    /// RFC 9250 DNS-over-QUIC.
    DoQ,
}

/// Cached DNS resolution record produced by `SexNet`'s DoH/DoQ resolver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DnsResolution {
    pub host: String,
    pub addresses: Vec<IpAddr>,
    pub protocol: DnsProtocol,
    pub resolved_at_ms: u64,
    pub ttl_ms: u64,
    /// `true` when this entry caches a negative response (NXDOMAIN / NODATA).
    pub negative: bool,
}

impl DnsResolution {
    /// Returns `true` if this cache entry has expired at `now_ms`.
    #[inline]
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.resolved_at_ms) >= self.ttl_ms
    }

    /// Remaining TTL in milliseconds at `now_ms` (0 if expired).
    #[inline]
    pub fn remaining_ttl_ms(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.resolved_at_ms);
        self.ttl_ms.saturating_sub(elapsed)
    }
}

/// TTL-aware DoH/DoQ DNS cache supporting both positive and negative caching.
#[derive(Clone, Debug)]
pub struct DnsCache {
    entries: BTreeMap<String, DnsResolution>,
    max_entries: usize,
    default_negative_ttl_ms: u64,
    pub hits: u64,
    pub misses: u64,
    pub negative_hits: u64,
    pub expirations: u64,
}

impl DnsCache {
    /// Creates a new DNS cache with `max_entries` capacity.
    pub fn new(max_entries: usize, default_negative_ttl_ms: u64) -> Self {
        Self {
            entries: BTreeMap::new(),
            max_entries: max_entries.max(1),
            default_negative_ttl_ms: default_negative_ttl_ms.max(1_000),
            hits: 0,
            misses: 0,
            negative_hits: 0,
            expirations: 0,
        }
    }

    /// Inserts a positive DNS resolution with explicit `ttl_ms`.
    pub fn insert_positive(
        &mut self,
        host: &str,
        addresses: Vec<IpAddr>,
        protocol: DnsProtocol,
        ttl_ms: u64,
        now_ms: u64,
    ) {
        let key = host.to_ascii_lowercase();
        self.evict_if_full(&key);
        self.entries.insert(
            key.clone(),
            DnsResolution {
                host: key,
                addresses,
                protocol,
                resolved_at_ms: now_ms,
                ttl_ms: ttl_ms.max(1),
                negative: false,
            },
        );
    }

    /// Inserts a negative (NXDOMAIN / NODATA) cache entry.
    pub fn insert_negative(
        &mut self,
        host: &str,
        protocol: DnsProtocol,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) {
        let key = host.to_ascii_lowercase();
        self.evict_if_full(&key);
        self.entries.insert(
            key.clone(),
            DnsResolution {
                host: key,
                addresses: Vec::new(),
                protocol,
                resolved_at_ms: now_ms,
                ttl_ms: ttl_ms.unwrap_or(self.default_negative_ttl_ms).max(1),
                negative: true,
            },
        );
    }

    /// Looks up `host` at `now_ms`, purging expired entries on demand.
    pub fn lookup(&mut self, host: &str, now_ms: u64) -> Option<DnsResolution> {
        let key = host.to_ascii_lowercase();
        if let Some(entry) = self.entries.get(&key) {
            if entry.is_expired(now_ms) {
                self.entries.remove(&key);
                self.expirations = self.expirations.saturating_add(1);
                self.misses = self.misses.saturating_add(1);
                return None;
            }
            if entry.negative {
                self.negative_hits = self.negative_hits.saturating_add(1);
            } else {
                self.hits = self.hits.saturating_add(1);
            }
            return Some(entry.clone());
        }
        self.misses = self.misses.saturating_add(1);
        None
    }

    /// Purges all entries expired at `now_ms`, returning the count removed.
    pub fn purge_expired(&mut self, now_ms: u64) -> usize {
        let expired_keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, v)| v.is_expired(now_ms))
            .map(|(k, _)| k.clone())
            .collect();
        let count = expired_keys.len();
        for k in expired_keys {
            self.entries.remove(&k);
        }
        self.expirations = self.expirations.saturating_add(count as u64);
        count
    }

    /// Number of entries currently stored in the cache.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the cache is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn evict_if_full(&mut self, incoming_key: &str) {
        if self.entries.contains_key(incoming_key) || self.entries.len() < self.max_entries {
            return;
        }
        if let Some(oldest_key) = self
            .entries
            .iter()
            .min_by_key(|(_, v)| v.resolved_at_ms)
            .map(|(k, _)| k.clone())
        {
            self.entries.remove(&oldest_key);
        }
    }
}

/// Canonical web origin tuple `(scheme, host, port)` used for connection pooling.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OriginKey {
    pub scheme: String,
    pub host: String,
    pub port: u16,
}

impl OriginKey {
    /// Creates a normalized lowercase [`OriginKey`].
    pub fn new(scheme: &str, host: &str, port: u16) -> Self {
        Self {
            scheme: scheme.to_ascii_lowercase(),
            host: host.to_ascii_lowercase(),
            port,
        }
    }

    /// Convenience constructor for `https://<host>:443`.
    pub fn https(host: &str) -> Self {
        Self::new("https", host, 443)
    }
}

/// Negotiated HTTP application-layer protocol via TLS 1.3 ALPN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlpnProtocol {
    /// HTTP/3 over QUIC (`"h3"`).
    Http3,
    /// HTTP/2 over TLS 1.3 (`"h2"`).
    Http2,
    /// HTTP/1.1 fallback (`"http/1.1"`).
    Http11,
}

impl AlpnProtocol {
    /// Wire ALPN token bytes.
    pub const fn wire_token(&self) -> &'static [u8] {
        match self {
            Self::Http3 => b"h3",
            Self::Http2 => b"h2",
            Self::Http11 => b"http/1.1",
        }
    }

    /// Returns `true` if this protocol supports multiplexed streams & coalescing.
    pub const fn supports_multiplexing(&self) -> bool {
        matches!(self, Self::Http3 | Self::Http2)
    }
}

/// TLS 1.3 ALPN negotiation state machine for a pooled connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TlsAlpnState {
    /// Connection allocated; ClientHello not yet sent.
    Pending,
    /// TLS 1.3 handshake in flight with offered ALPN list.
    HandshakeInFlight {
        offered: Vec<AlpnProtocol>,
        sni: String,
        started_at_ms: u64,
    },
    /// TLS 1.3 handshake completed with a selected ALPN protocol.
    Negotiated {
        protocol: AlpnProtocol,
        sni: String,
        zero_rtt_accepted: bool,
        completed_at_ms: u64,
    },
    /// TLS handshake or certificate verification failed.
    Failed { reason: &'static str },
}

/// Kaleidoscope -> `SexNet` QoS priority class.
///
/// Ordering: `InteractiveDocument` > `Subresource` > `Media4K60` > `BackgroundFetch`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportQoSClass {
    /// Main-frame HTML navigation, critical CSS/JS, and user-initiated RPCs.
    /// Strict-priority ahead of all other classes.
    InteractiveDocument = 0,
    /// Images, fonts, async scripts, and subresource fetches.
    Subresource = 1,
    /// High-bitrate 4K60 video/audio streaming segments.
    Media4K60 = 2,
    /// Prefetch, service-worker background sync, and telemetry beacons.
    BackgroundFetch = 3,
}

impl TransportQoSClass {
    /// Number of QoS classes.
    pub const COUNT: usize = 4;

    /// Zero-based priority rank (lower value = higher priority).
    #[inline]
    pub const fn priority_rank(&self) -> u8 {
        *self as u8
    }

    /// Zero-based queue index.
    #[inline]
    pub const fn index(&self) -> usize {
        *self as usize
    }

    /// DRR quantum in bytes for non-strict-priority classes.
    #[inline]
    pub const fn drr_quantum_bytes(&self) -> u32 {
        match self {
            Self::InteractiveDocument => 16_384,
            Self::Subresource => 8_192,
            Self::Media4K60 => 6_144,
            Self::BackgroundFetch => 2_048,
        }
    }

    /// CoDel target queue sojourn time in microseconds.
    #[inline]
    pub const fn codel_target_us(&self) -> u64 {
        match self {
            Self::InteractiveDocument => 5_000,
            Self::Subresource => 10_000,
            Self::Media4K60 => 15_000,
            Self::BackgroundFetch => 25_000,
        }
    }
}

/// Lifecycle state of a multiplexed HTTP/2 or HTTP/3 [`SocketStream`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamState {
    Open,
    HalfClosedLocal,
    HalfClosedRemote,
    Closed,
    Reset(u32),
}

/// Multiplexed transport stream with bounded send/recv flow-control windows.
#[derive(Clone, Debug)]
pub struct SocketStream {
    pub stream_id: u64,
    pub conn_id: u64,
    pub origin: OriginKey,
    pub qos_class: TransportQoSClass,
    pub state: StreamState,
    /// Remaining outbound flow-control budget (0 = backpressure active).
    pub send_window: u32,
    pub max_send_window: u32,
    /// Remaining inbound flow-control budget advertised to peer.
    pub recv_window: u32,
    pub max_recv_window: u32,
    recv_buffer: VecDeque<u8>,
    pub bytes_sent: u64,
    pub bytes_received: u64,
    pub backpressure_events: u64,
}

impl SocketStream {
    /// Allocates a new open stream with bounded flow-control windows.
    pub fn new(
        stream_id: u64,
        conn_id: u64,
        origin: OriginKey,
        qos_class: TransportQoSClass,
        initial_window: u32,
    ) -> Self {
        let win = initial_window.clamp(1, MAX_FLOW_CONTROL_WINDOW);
        Self {
            stream_id,
            conn_id,
            origin,
            qos_class,
            state: StreamState::Open,
            send_window: win,
            max_send_window: win,
            recv_window: win,
            max_recv_window: win,
            recv_buffer: VecDeque::new(),
            bytes_sent: 0,
            bytes_received: 0,
            backpressure_events: 0,
        }
    }

    /// Returns `true` if the stream can still transmit outbound payload frames.
    #[inline]
    pub const fn can_send(&self) -> bool {
        matches!(self.state, StreamState::Open | StreamState::HalfClosedRemote)
    }

    /// Returns `true` if the stream can still accept inbound payload frames.
    #[inline]
    pub const fn can_recv(&self) -> bool {
        matches!(self.state, StreamState::Open | StreamState::HalfClosedLocal)
    }

    /// Returns `true` if the stream is completely torn down.
    #[inline]
    pub const fn is_closed(&self) -> bool {
        matches!(self.state, StreamState::Closed | StreamState::Reset(_))
    }

    /// Reserves outbound send-window budget for up to `requested_len` bytes.
    ///
    /// Returns `Err(TransportError::FlowControlBackpressure)` when `send_window == 0`.
    pub fn reserve_send(&mut self, requested_len: usize) -> Result<usize, TransportError> {
        if !self.can_send() {
            return Err(TransportError::StreamClosed(self.stream_id));
        }
        if requested_len == 0 {
            return Ok(0);
        }
        if self.send_window == 0 {
            self.backpressure_events = self.backpressure_events.saturating_add(1);
            return Err(TransportError::FlowControlBackpressure {
                stream_id: self.stream_id,
                conn_id: self.conn_id,
            });
        }
        let granted = requested_len.min(self.send_window as usize);
        self.send_window -= granted as u32;
        self.bytes_sent = self.bytes_sent.saturating_add(granted as u64);
        Ok(granted)
    }

    /// Applies an inbound peer `WINDOW_UPDATE` / `MAX_STREAM_DATA` increment.
    pub fn apply_send_window_update(&mut self, increment: u32) -> Result<u32, TransportError> {
        if increment == 0 {
            return Err(TransportError::InvalidWindowUpdate);
        }
        let next = self.send_window.saturating_add(increment);
        if next > MAX_FLOW_CONTROL_WINDOW {
            return Err(TransportError::FlowControlWindowOverflow);
        }
        self.send_window = next.min(self.max_send_window.max(next));
        Ok(self.send_window)
    }

    /// Delivers inbound bytes from the transport into the stream's bounded
    /// receive buffer, enforcing `recv_window`.
    pub fn deliver_recv(&mut self, data: &[u8]) -> Result<usize, TransportError> {
        if !self.can_recv() {
            return Err(TransportError::StreamClosed(self.stream_id));
        }
        if data.len() > self.recv_window as usize {
            return Err(TransportError::RecvWindowExceeded {
                stream_id: self.stream_id,
                available: self.recv_window,
                incoming: data.len(),
            });
        }
        self.recv_window -= data.len() as u32;
        self.recv_buffer.extend(data.iter().copied());
        self.bytes_received = self.bytes_received.saturating_add(data.len() as u64);
        Ok(data.len())
    }

    /// Reads up to `max_bytes` from the receive buffer and returns
    /// `(bytes, window_update_increment)` to replenish peer flow control.
    pub fn consume_recv(&mut self, max_bytes: usize) -> (Vec<u8>, u32) {
        let take = max_bytes.min(self.recv_buffer.len());
        let mut out = Vec::with_capacity(take);
        for _ in 0..take {
            if let Some(b) = self.recv_buffer.pop_front() {
                out.push(b);
            }
        }
        let increment = take as u32;
        self.recv_window = self
            .recv_window
            .saturating_add(increment)
            .min(self.max_recv_window);
        (out, increment)
    }

    /// Sends FIN on the local side (`Open` -> `HalfClosedLocal`,
    /// `HalfClosedRemote` -> `Closed`).
    pub fn close_local(&mut self) {
        self.state = match self.state {
            StreamState::Open => StreamState::HalfClosedLocal,
            StreamState::HalfClosedRemote => StreamState::Closed,
            other => other,
        };
    }

    /// Processes remote FIN (`Open` -> `HalfClosedRemote`,
    /// `HalfClosedLocal` -> `Closed`).
    pub fn close_remote(&mut self) {
        self.state = match self.state {
            StreamState::Open => StreamState::HalfClosedRemote,
            StreamState::HalfClosedLocal => StreamState::Closed,
            other => other,
        };
    }

    /// Immediately resets the stream with an HTTP/2 or HTTP/3 error code.
    pub fn reset(&mut self, error_code: u32) {
        self.state = StreamState::Reset(error_code);
        self.recv_buffer.clear();
    }
}

/// Pooled HTTP/2 or HTTP/3 connection entry inside an [`OriginPool`].
#[derive(Clone, Debug)]
pub struct PooledConnection {
    pub conn_id: u64,
    pub origin: OriginKey,
    pub remote_ip: IpAddr,
    pub alpn_state: TlsAlpnState,
    /// Additional hostnames authorized by the peer certificate SAN for H2/H3
    /// connection coalescing.
    pub coalesced_hosts: Vec<String>,
    pub active_streams: Vec<u64>,
    pub max_concurrent_streams: u32,
    pub conn_send_window: u32,
    pub max_conn_send_window: u32,
    pub created_at_ms: u64,
    pub last_used_ms: u64,
    pub goaway_received: bool,
}

impl PooledConnection {
    /// Returns the negotiated ALPN protocol if TLS 1.3 handshake is complete.
    pub fn negotiated_protocol(&self) -> Option<AlpnProtocol> {
        match self.alpn_state {
            TlsAlpnState::Negotiated { protocol, .. } => Some(protocol),
            _ => None,
        }
    }

    /// Returns `true` if this connection can accept another stream.
    pub fn can_accept_stream(&self) -> bool {
        if self.goaway_received {
            return false;
        }
        match self.alpn_state {
            TlsAlpnState::Negotiated { protocol, .. } => {
                if protocol.supports_multiplexing() {
                    (self.active_streams.len() as u32) < self.max_concurrent_streams
                } else {
                    self.active_streams.is_empty()
                }
            }
            TlsAlpnState::HandshakeInFlight { .. } => {
                // Allow early stream queuing while handshake completes (e.g. 0-RTT).
                (self.active_streams.len() as u32) < self.max_concurrent_streams
            }
            TlsAlpnState::Pending | TlsAlpnState::Failed { .. } => false,
        }
    }

    /// Returns `true` if this connection can coalesce a request for `target_origin`
    /// resolving to `target_ip` (RFC 9113 Section 9.1.1 / RFC 9114 Section 3.3).
    pub fn can_coalesce(&self, target_origin: &OriginKey, target_ip: IpAddr) -> bool {
        if !self.can_accept_stream() {
            return false;
        }
        let Some(proto) = self.negotiated_protocol() else {
            return false;
        };
        if !proto.supports_multiplexing() {
            return false;
        }
        if self.remote_ip != target_ip
            || self.origin.port != target_origin.port
            || self.origin.scheme != target_origin.scheme
        {
            return false;
        }
        self.origin.host == target_origin.host
            || self
                .coalesced_hosts
                .iter()
                .any(|h| h == &target_origin.host)
    }

    /// Authorizes an additional SAN hostname for H2/H3 connection coalescing.
    pub fn authorize_coalesced_host(&mut self, host: &str) {
        let lower = host.to_ascii_lowercase();
        if lower != self.origin.host && !self.coalesced_hosts.iter().any(|h| h == &lower) {
            self.coalesced_hosts.push(lower);
        }
    }
}

/// Per-origin HTTP/2 & HTTP/3 connection pool enforcing `max_conns_per_origin`.
#[derive(Clone, Debug)]
pub struct OriginPool {
    pub origin: OriginKey,
    pub connections: Vec<PooledConnection>,
    pub max_conns_per_origin: usize,
    pub idle_timeout_ms: u64,
    pub created_count: u64,
    pub reused_count: u64,
}

impl OriginPool {
    /// Creates a new connection pool for `origin`.
    pub fn new(origin: OriginKey, max_conns_per_origin: usize, idle_timeout_ms: u64) -> Self {
        Self {
            origin,
            connections: Vec::new(),
            max_conns_per_origin: max_conns_per_origin.max(1),
            idle_timeout_ms,
            created_count: 0,
            reused_count: 0,
        }
    }

    /// Finds the least-loaded reusable connection in this pool (preferring H3 over H2).
    pub fn find_reusable_conn(&self) -> Option<u64> {
        self.connections
            .iter()
            .filter(|c| c.can_accept_stream())
            .min_by_key(|c| {
                let proto_rank = match c.negotiated_protocol() {
                    Some(AlpnProtocol::Http3) => 0u8,
                    Some(AlpnProtocol::Http2) => 1u8,
                    Some(AlpnProtocol::Http11) => 2u8,
                    None => 3u8,
                };
                (proto_rank, c.active_streams.len())
            })
            .map(|c| c.conn_id)
    }

    /// Returns `true` if the pool can open an additional connection.
    #[inline]
    pub fn can_open_new_conn(&self) -> bool {
        self.connections.len() < self.max_conns_per_origin
    }

    /// Adds a newly opened connection to the pool if under `max_conns_per_origin`.
    pub fn add_connection(&mut self, conn: PooledConnection) -> Result<u64, TransportError> {
        if !self.can_open_new_conn() {
            return Err(TransportError::MaxConnsPerOriginReached {
                host: self.origin.host.clone(),
                limit: self.max_conns_per_origin,
            });
        }
        let id = conn.conn_id;
        self.connections.push(conn);
        self.created_count = self.created_count.saturating_add(1);
        Ok(id)
    }

    /// Looks up a mutable connection by `conn_id`.
    pub fn get_conn_mut(&mut self, conn_id: u64) -> Option<&mut PooledConnection> {
        self.connections.iter_mut().find(|c| c.conn_id == conn_id)
    }

    /// Looks up an immutable connection by `conn_id`.
    pub fn get_conn(&self, conn_id: u64) -> Option<&PooledConnection> {
        self.connections.iter().find(|c| c.conn_id == conn_id)
    }

    /// Evicts idle connections with zero active streams that exceeded
    /// `idle_timeout_ms` or received GOAWAY.
    pub fn evict_idle(&mut self, now_ms: u64) -> usize {
        let before = self.connections.len();
        let timeout = self.idle_timeout_ms;
        self.connections.retain(|c| {
            if !c.active_streams.is_empty() {
                return true;
            }
            if c.goaway_received {
                return false;
            }
            now_ms.saturating_sub(c.last_used_ms) < timeout
        });
        before - self.connections.len()
    }
}

/// Outbound frame queued inside [`BridgeQoSScheduler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduledFrame {
    pub stream_id: u64,
    pub conn_id: u64,
    pub qos_class: TransportQoSClass,
    pub payload: Vec<u8>,
    pub enqueued_at_us: u64,
}

#[derive(Clone, Debug, Default)]
struct ClassQueue {
    frames: VecDeque<ScheduledFrame>,
    deficit_bytes: u32,
    first_above_us: Option<u64>,
    codel_drops: u64,
}

/// Strict-priority (`InteractiveDocument`) + weighted DRR (`Subresource` >
/// `Media4K60` > `BackgroundFetch`) + integer CoDel egress scheduler.
#[derive(Clone, Debug)]
pub struct BridgeQoSScheduler {
    queues: [ClassQueue; TransportQoSClass::COUNT],
    drr_cursor: usize,
    pub total_codel_drops: u64,
}

impl Default for BridgeQoSScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl BridgeQoSScheduler {
    /// Creates an empty QoS scheduler.
    pub fn new() -> Self {
        Self {
            queues: [
                ClassQueue::default(),
                ClassQueue::default(),
                ClassQueue::default(),
                ClassQueue::default(),
            ],
            drr_cursor: 1, // DRR cycles across indices 1, 2, 3
            total_codel_drops: 0,
        }
    }

    /// Enqueues an outbound frame into its QoS class queue.
    pub fn enqueue(&mut self, frame: ScheduledFrame) {
        let idx = frame.qos_class.index();
        self.queues[idx].frames.push_back(frame);
    }

    /// Total queued frames across all classes.
    pub fn pending_count(&self) -> usize {
        self.queues.iter().map(|q| q.frames.len()).sum()
    }

    /// Dequeues the next frame according to:
    /// 1. Strict priority for [`TransportQoSClass::InteractiveDocument`].
    /// 2. Weighted DRR across `Subresource` -> `Media4K60` -> `BackgroundFetch`,
    ///    applying integer CoDel sojourn-time protection on `BackgroundFetch`.
    pub fn dequeue(&mut self, now_us: u64) -> Option<ScheduledFrame> {
        // 1. Strict priority for InteractiveDocument.
        if let Some(frame) = self.queues[TransportQoSClass::InteractiveDocument.index()]
            .frames
            .pop_front()
        {
            return Some(frame);
        }

        // 2. Weighted DRR across Subresource (1), Media4K60 (2), BackgroundFetch (3).
        let drr_classes = [
            TransportQoSClass::Subresource,
            TransportQoSClass::Media4K60,
            TransportQoSClass::BackgroundFetch,
        ];

        // Up to 2 full rounds to handle deficit accumulation when a frame is larger than 1 quantum.
        for _round in 0..8 {
            let mut any_non_empty = false;
            for offset in 0..drr_classes.len() {
                let slot = (self.drr_cursor - 1 + offset) % drr_classes.len();
                let cls = drr_classes[slot];
                let idx = cls.index();

                if self.queues[idx].frames.is_empty() {
                    self.queues[idx].deficit_bytes = 0;
                    self.queues[idx].first_above_us = None;
                    continue;
                }
                any_non_empty = true;

                // Apply CoDel sojourn drop on BackgroundFetch when queue sojourn
                // persistently exceeds target for CODEL_INTERVAL_US.
                if cls == TransportQoSClass::BackgroundFetch {
                    self.apply_codel_drop(idx, cls.codel_target_us(), now_us);
                    if self.queues[idx].frames.is_empty() {
                        self.queues[idx].deficit_bytes = 0;
                        continue;
                    }
                }

                let quantum = cls.drr_quantum_bytes();
                self.queues[idx].deficit_bytes =
                    self.queues[idx].deficit_bytes.saturating_add(quantum);

                let front_len = self.queues[idx]
                    .frames
                    .front()
                    .map(|f| f.payload.len().max(1) as u32)
                    .unwrap_or(1);

                if self.queues[idx].deficit_bytes >= front_len {
                    self.queues[idx].deficit_bytes -= front_len;
                    let frame = self.queues[idx].frames.pop_front();
                    self.drr_cursor = 1 + ((slot + 1) % drr_classes.len());
                    return frame;
                }
            }
            if !any_non_empty {
                break;
            }
        }
        None
    }

    fn apply_codel_drop(&mut self, idx: usize, target_us: u64, now_us: u64) {
        while let Some(front) = self.queues[idx].frames.front() {
            let sojourn = now_us.saturating_sub(front.enqueued_at_us);
            if sojourn < target_us {
                self.queues[idx].first_above_us = None;
                break;
            }
            match self.queues[idx].first_above_us {
                None => {
                    self.queues[idx].first_above_us = Some(now_us);
                    break;
                }
                Some(first) => {
                    if now_us.saturating_sub(first) >= CODEL_INTERVAL_US
                        && self.queues[idx].frames.len() > 1
                    {
                        self.queues[idx].frames.pop_front();
                        self.queues[idx].codel_drops =
                            self.queues[idx].codel_drops.saturating_add(1);
                        self.total_codel_drops = self.total_codel_drops.saturating_add(1);
                    } else {
                        break;
                    }
                }
            }
        }
    }
}

/// Errors produced by [`KaleidoscopeNetBridge`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportError {
    /// Host is not present in the DoH/DoQ DNS cache (or its TTL expired).
    DnsCacheMiss(String),
    /// Host is negatively cached (NXDOMAIN / NODATA).
    DnsNegativeCached(String),
    /// Collar SSRF guard blocked a cloud metadata IP (`169.254.169.254`, etc.).
    SsrfMetadataBlocked(IpAddr),
    /// Collar SSRF guard blocked a loopback, link-local, or private IP.
    SsrfPrivateIpBlocked(IpAddr),
    /// Origin pool hit `max_conns_per_origin` and all existing connections are
    /// saturated or unable to accept new streams.
    MaxConnsPerOriginReached { host: String, limit: usize },
    /// Referenced connection ID does not exist.
    UnknownConnection(u64),
    /// Referenced stream ID does not exist.
    UnknownStream(u64),
    /// Stream is closed or reset and cannot perform the requested operation.
    StreamClosed(u64),
    /// Stream or connection send flow-control window is 0 (backpressure active).
    FlowControlBackpressure { stream_id: u64, conn_id: u64 },
    /// Inbound data exceeded the stream's advertised receive window.
    RecvWindowExceeded {
        stream_id: u64,
        available: u32,
        incoming: usize,
    },
    /// Zero-byte `WINDOW_UPDATE` increment (protocol error per RFC 9113).
    InvalidWindowUpdate,
    /// Flow-control window exceeded `2^31 - 1`.
    FlowControlWindowOverflow,
}

/// Aggregate telemetry snapshot for [`KaleidoscopeNetBridge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BridgeStats {
    pub dns_cache_hits: u64,
    pub dns_cache_misses: u64,
    pub dns_negative_hits: u64,
    pub connections_opened: u64,
    pub connections_reused: u64,
    pub connections_coalesced: u64,
    pub streams_opened: u64,
    pub streams_closed: u64,
    pub streams_reset: u64,
    pub ssrf_blocked: u64,
    pub backpressure_stalls: u64,
    pub codel_drops: u64,
    pub frames_scheduled: u64,
    pub bytes_scheduled: u64,
}

/// Live `SexNet` -> Kaleidoscope HTTP/2 & HTTP/3 Transport Bridge.
#[derive(Clone, Debug)]
pub struct KaleidoscopeNetBridge {
    pub dns_cache: DnsCache,
    pub egress_policy: CollarEgressPolicy,
    pub origin_pools: BTreeMap<OriginKey, OriginPool>,
    pub streams: BTreeMap<u64, SocketStream>,
    pub scheduler: BridgeQoSScheduler,
    pub max_conns_per_origin: usize,
    pub max_streams_per_conn: u32,
    pub default_stream_window: u32,
    pub default_conn_window: u32,
    pub idle_conn_timeout_ms: u64,
    next_conn_id: u64,
    next_stream_id: u64,
    stats: BridgeStats,
}

impl Default for KaleidoscopeNetBridge {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_CONNS_PER_ORIGIN, DEFAULT_STREAM_WINDOW_BYTES)
    }
}

impl KaleidoscopeNetBridge {
    /// Creates a new transport bridge with configurable per-origin connection
    /// cap and per-stream flow-control window.
    pub fn new(max_conns_per_origin: usize, default_stream_window: u32) -> Self {
        Self {
            dns_cache: DnsCache::new(DEFAULT_DNS_CACHE_CAPACITY, DEFAULT_NEGATIVE_DNS_TTL_MS),
            egress_policy: CollarEgressPolicy::new(),
            origin_pools: BTreeMap::new(),
            streams: BTreeMap::new(),
            scheduler: BridgeQoSScheduler::new(),
            max_conns_per_origin: max_conns_per_origin.max(1),
            max_streams_per_conn: DEFAULT_MAX_STREAMS_PER_CONN,
            default_stream_window: default_stream_window.clamp(1, MAX_FLOW_CONTROL_WINDOW),
            default_conn_window: DEFAULT_CONN_WINDOW_BYTES,
            idle_conn_timeout_ms: DEFAULT_IDLE_CONN_TIMEOUT_MS,
            next_conn_id: 1,
            next_stream_id: 1,
            stats: BridgeStats::default(),
        }
    }

    /// Returns a live telemetry snapshot synchronized with DNS cache and scheduler counters.
    pub fn stats(&self) -> BridgeStats {
        let mut s = self.stats;
        s.dns_cache_hits = self.dns_cache.hits;
        s.dns_cache_misses = self.dns_cache.misses;
        s.dns_negative_hits = self.dns_cache.negative_hits;
        s.codel_drops = self.scheduler.total_codel_drops;
        s
    }

    /// Populates the DoH/DoQ DNS cache with a positive answer.
    pub fn cache_dns_positive(
        &mut self,
        host: &str,
        addresses: Vec<IpAddr>,
        protocol: DnsProtocol,
        ttl_ms: u64,
        now_ms: u64,
    ) {
        self.dns_cache
            .insert_positive(host, addresses, protocol, ttl_ms, now_ms);
    }

    /// Populates the DoH/DoQ DNS cache with a negative (NXDOMAIN) answer.
    pub fn cache_dns_negative(
        &mut self,
        host: &str,
        protocol: DnsProtocol,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) {
        self.dns_cache
            .insert_negative(host, protocol, ttl_ms, now_ms);
    }

    /// Looks up a cached DNS resolution for `host` at `now_ms`.
    pub fn resolve_cached(
        &mut self,
        host: &str,
        now_ms: u64,
    ) -> Result<DnsResolution, TransportError> {
        match self.dns_cache.lookup(host, now_ms) {
            Some(res) if res.negative || res.addresses.is_empty() => {
                Err(TransportError::DnsNegativeCached(res.host))
            }
            Some(res) => Ok(res),
            None => Err(TransportError::DnsCacheMiss(host.to_ascii_lowercase())),
        }
    }

    /// Opens an HTTP/2 or HTTP/3 [`SocketStream`] to `origin`, enforcing:
    /// 1. DoH/DoQ DNS cache lookup (TTL + negative cache).
    /// 2. Collar egress allowlist / SSRF protection across ALL resolved IPs.
    /// 3. Per-origin connection reuse, or cross-origin H2/H3 coalescing.
    /// 4. Per-origin connection ceiling (`max_conns_per_origin`) and TLS 1.3 ALPN state.
    pub fn open_stream(
        &mut self,
        origin: OriginKey,
        trust: OriginTrust,
        qos_class: TransportQoSClass,
        preferred_alpn: AlpnProtocol,
        now_ms: u64,
    ) -> Result<u64, TransportError> {
        let resolution = self.resolve_cached(&origin.host, now_ms)?;

        // Enforce Collar egress & SSRF policy on every resolved IP address.
        for &ip in &resolution.addresses {
            if let Err(e) = self.egress_policy.check_egress(&origin.host, ip, trust) {
                self.stats.ssrf_blocked = self.stats.ssrf_blocked.saturating_add(1);
                return Err(e);
            }
        }
        let target_ip = resolution.addresses[0];

        // 1. Try reusing an existing connection in this origin's pool.
        let reused_conn_id = self
            .origin_pools
            .get(&origin)
            .and_then(|pool| pool.find_reusable_conn());

        let conn_id = if let Some(cid) = reused_conn_id {
            if let Some(pool) = self.origin_pools.get_mut(&origin) {
                pool.reused_count = pool.reused_count.saturating_add(1);
                if let Some(conn) = pool.get_conn_mut(cid) {
                    conn.last_used_ms = now_ms;
                }
            }
            self.stats.connections_reused = self.stats.connections_reused.saturating_add(1);
            cid
        } else if let Some((coalesce_origin, cid)) = self.find_coalescable_conn(&origin, target_ip)
        {
            // 2. Coalesce onto an existing H2/H3 connection with matching IP, port, and SAN.
            if let Some(pool) = self.origin_pools.get_mut(&coalesce_origin) {
                if let Some(conn) = pool.get_conn_mut(cid) {
                    conn.last_used_ms = now_ms;
                }
            }
            self.stats.connections_coalesced = self.stats.connections_coalesced.saturating_add(1);
            cid
        } else {
            // 3. Open a new connection inside the origin's pool (enforcing cap).
            let max_conns = self.max_conns_per_origin;
            let idle_timeout = self.idle_conn_timeout_ms;
            let pool = self
                .origin_pools
                .entry(origin.clone())
                .or_insert_with(|| OriginPool::new(origin.clone(), max_conns, idle_timeout));

            if !pool.can_open_new_conn() {
                return Err(TransportError::MaxConnsPerOriginReached {
                    host: origin.host,
                    limit: max_conns,
                });
            }

            let cid = self.next_conn_id;
            self.next_conn_id = self.next_conn_id.saturating_add(1);

            let conn = PooledConnection {
                conn_id: cid,
                origin: origin.clone(),
                remote_ip: target_ip,
                alpn_state: TlsAlpnState::Negotiated {
                    protocol: preferred_alpn,
                    sni: origin.host.clone(),
                    zero_rtt_accepted: preferred_alpn == AlpnProtocol::Http3,
                    completed_at_ms: now_ms,
                },
                coalesced_hosts: Vec::new(),
                active_streams: Vec::new(),
                max_concurrent_streams: self.max_streams_per_conn,
                conn_send_window: self.default_conn_window,
                max_conn_send_window: self.default_conn_window,
                created_at_ms: now_ms,
                last_used_ms: now_ms,
                goaway_received: false,
            };
            pool.add_connection(conn)?;
            self.stats.connections_opened = self.stats.connections_opened.saturating_add(1);
            cid
        };

        // Allocate stream and attach to the chosen connection.
        let sid = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.saturating_add(1);

        let stream = SocketStream::new(sid, conn_id, origin, qos_class, self.default_stream_window);
        self.attach_stream_to_conn(conn_id, sid)?;
        self.streams.insert(sid, stream);
        self.stats.streams_opened = self.stats.streams_opened.saturating_add(1);
        Ok(sid)
    }

    /// Authorizes `san_host` for H2/H3 connection coalescing on `conn_id`.
    pub fn authorize_coalescing(
        &mut self,
        conn_id: u64,
        san_host: &str,
    ) -> Result<(), TransportError> {
        let conn = self
            .find_conn_mut(conn_id)
            .ok_or(TransportError::UnknownConnection(conn_id))?;
        conn.authorize_coalesced_host(san_host);
        Ok(())
    }

    /// Updates TLS 1.3 ALPN negotiation state on an existing connection.
    pub fn set_alpn_state(
        &mut self,
        conn_id: u64,
        state: TlsAlpnState,
    ) -> Result<(), TransportError> {
        let conn = self
            .find_conn_mut(conn_id)
            .ok_or(TransportError::UnknownConnection(conn_id))?;
        conn.alpn_state = state;
        Ok(())
    }

    /// Sends `data` on `stream_id`, enforcing both stream-level and
    /// connection-level send flow-control windows and queueing the resulting
    /// frame in [`BridgeQoSScheduler`].
    pub fn send_on_stream(
        &mut self,
        stream_id: u64,
        data: &[u8],
        now_us: u64,
    ) -> Result<usize, TransportError> {
        let (conn_id, qos_class, stream_win, can_send) = {
            let s = self
                .streams
                .get(&stream_id)
                .ok_or(TransportError::UnknownStream(stream_id))?;
            (s.conn_id, s.qos_class, s.send_window, s.can_send())
        };

        if !can_send {
            return Err(TransportError::StreamClosed(stream_id));
        }
        if data.is_empty() {
            return Ok(0);
        }

        let conn_win = self
            .find_conn(conn_id)
            .ok_or(TransportError::UnknownConnection(conn_id))?
            .conn_send_window;

        let effective_win = stream_win.min(conn_win);
        if effective_win == 0 {
            if let Some(s) = self.streams.get_mut(&stream_id) {
                s.backpressure_events = s.backpressure_events.saturating_add(1);
            }
            self.stats.backpressure_stalls = self.stats.backpressure_stalls.saturating_add(1);
            return Err(TransportError::FlowControlBackpressure { stream_id, conn_id });
        }

        let to_send = data.len().min(effective_win as usize);
        let stream = self
            .streams
            .get_mut(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?;
        let reserved = stream.reserve_send(to_send)?;

        if let Some(conn) = self.find_conn_mut(conn_id) {
            conn.conn_send_window = conn.conn_send_window.saturating_sub(reserved as u32);
        }

        self.scheduler.enqueue(ScheduledFrame {
            stream_id,
            conn_id,
            qos_class,
            payload: data[..reserved].to_vec(),
            enqueued_at_us: now_us,
        });
        Ok(reserved)
    }

    /// Applies a `WINDOW_UPDATE` / `MAX_STREAM_DATA` credit to `stream_id` and
    /// its underlying connection.
    pub fn grant_send_window(
        &mut self,
        stream_id: u64,
        increment: u32,
    ) -> Result<u32, TransportError> {
        let conn_id = self
            .streams
            .get(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?
            .conn_id;

        let new_stream_win = self
            .streams
            .get_mut(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?
            .apply_send_window_update(increment)?;

        if let Some(conn) = self.find_conn_mut(conn_id) {
            let next = conn.conn_send_window.saturating_add(increment);
            conn.conn_send_window = next.min(MAX_FLOW_CONTROL_WINDOW);
        }
        Ok(new_stream_win)
    }

    /// Dequeues the next outbound frame from [`BridgeQoSScheduler`].
    pub fn poll_next_egress_frame(&mut self, now_us: u64) -> Option<ScheduledFrame> {
        let frame = self.scheduler.dequeue(now_us)?;
        self.stats.frames_scheduled = self.stats.frames_scheduled.saturating_add(1);
        self.stats.bytes_scheduled = self
            .stats
            .bytes_scheduled
            .saturating_add(frame.payload.len() as u64);
        Some(frame)
    }

    /// Delivers inbound bytes to `stream_id`, enforcing its bounded receive window.
    pub fn deliver_inbound(&mut self, stream_id: u64, data: &[u8]) -> Result<usize, TransportError> {
        let stream = self
            .streams
            .get_mut(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?;
        stream.deliver_recv(data)
    }

    /// Reads up to `max_bytes` from `stream_id` and returns `(bytes, recv_window_increment)`.
    pub fn read_stream(&mut self, stream_id: u64, max_bytes: usize) -> Result<(Vec<u8>, u32), TransportError> {
        let stream = self
            .streams
            .get_mut(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?;
        Ok(stream.consume_recv(max_bytes))
    }

    /// Performs a clean graceful teardown of `stream_id` (both halves closed),
    /// detaching it from its pooled connection so the connection slot is freed
    /// for reuse.
    pub fn close_stream(&mut self, stream_id: u64, now_ms: u64) -> Result<(), TransportError> {
        let mut stream = self
            .streams
            .remove(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?;
        stream.close_local();
        stream.close_remote();
        self.detach_stream_from_conn(stream.conn_id, stream_id, now_ms);
        self.stats.streams_closed = self.stats.streams_closed.saturating_add(1);
        Ok(())
    }

    /// Resets `stream_id` with an HTTP/2 or HTTP/3 error code and detaches it
    /// from its pooled connection.
    pub fn reset_stream(
        &mut self,
        stream_id: u64,
        error_code: u32,
        now_ms: u64,
    ) -> Result<(), TransportError> {
        let mut stream = self
            .streams
            .remove(&stream_id)
            .ok_or(TransportError::UnknownStream(stream_id))?;
        stream.reset(error_code);
        self.detach_stream_from_conn(stream.conn_id, stream_id, now_ms);
        self.stats.streams_reset = self.stats.streams_reset.saturating_add(1);
        Ok(())
    }

    /// Evicts idle pooled connections across all origins at `now_ms`.
    pub fn evict_idle_connections(&mut self, now_ms: u64) -> usize {
        let mut evicted = 0usize;
        for pool in self.origin_pools.values_mut() {
            evicted = evicted.saturating_add(pool.evict_idle(now_ms));
        }
        evicted
    }

    /// Looks up an immutable [`PooledConnection`] by `conn_id`.
    pub fn find_conn(&self, conn_id: u64) -> Option<&PooledConnection> {
        for pool in self.origin_pools.values() {
            if let Some(c) = pool.get_conn(conn_id) {
                return Some(c);
            }
        }
        None
    }

    /// Looks up a mutable [`PooledConnection`] by `conn_id`.
    pub fn find_conn_mut(&mut self, conn_id: u64) -> Option<&mut PooledConnection> {
        for pool in self.origin_pools.values_mut() {
            if let Some(c) = pool.get_conn_mut(conn_id) {
                return Some(c);
            }
        }
        None
    }

    fn find_coalescable_conn(
        &self,
        target_origin: &OriginKey,
        target_ip: IpAddr,
    ) -> Option<(OriginKey, u64)> {
        for (origin_key, pool) in &self.origin_pools {
            for conn in &pool.connections {
                if conn.can_coalesce(target_origin, target_ip) {
                    return Some((origin_key.clone(), conn.conn_id));
                }
            }
        }
        None
    }

    fn attach_stream_to_conn(&mut self, conn_id: u64, stream_id: u64) -> Result<(), TransportError> {
        let conn = self
            .find_conn_mut(conn_id)
            .ok_or(TransportError::UnknownConnection(conn_id))?;
        conn.active_streams.push(stream_id);
        Ok(())
    }

    fn detach_stream_from_conn(&mut self, conn_id: u64, stream_id: u64, now_ms: u64) {
        if let Some(conn) = self.find_conn_mut(conn_id) {
            conn.active_streams.retain(|&id| id != stream_id);
            conn.last_used_ms = now_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn doh_doq_dns_cache_hit_negative_and_ttl_expiry() {
        let mut bridge = KaleidoscopeNetBridge::default();

        // Populate positive DoQ entry with 5s TTL and negative DoH entry with 2s TTL.
        bridge.cache_dns_positive(
            "Example.COM",
            vec![IpAddr::v4(93, 184, 216, 34)],
            DnsProtocol::DoQ,
            5_000,
            1_000,
        );
        bridge.cache_dns_negative("nx.example.com", DnsProtocol::DoH, Some(2_000), 1_000);

        // Positive cache hit before TTL expiry (case-insensitive lookup).
        let hit = bridge.resolve_cached("example.com", 4_500).unwrap();
        assert_eq!(hit.protocol, DnsProtocol::DoQ);
        assert_eq!(hit.addresses, vec![IpAddr::v4(93, 184, 216, 34)]);
        assert_eq!(hit.remaining_ttl_ms(4_500), 1_500);

        // Negative cache hit before expiry returns DnsNegativeCached.
        assert_eq!(
            bridge.resolve_cached("nx.example.com", 2_500).unwrap_err(),
            TransportError::DnsNegativeCached("nx.example.com".to_string())
        );

        // At t=6_000ms, positive entry (resolved at 1_000 + 5_000 TTL) is expired -> miss.
        assert_eq!(
            bridge.resolve_cached("example.com", 6_000).unwrap_err(),
            TransportError::DnsCacheMiss("example.com".to_string())
        );
        // At t=3_000ms, negative entry expired -> miss.
        assert_eq!(
            bridge.resolve_cached("nx.example.com", 3_000).unwrap_err(),
            TransportError::DnsCacheMiss("nx.example.com".to_string())
        );

        let st = bridge.stats();
        assert_eq!(st.dns_cache_hits, 1);
        assert_eq!(st.dns_negative_hits, 1);
        assert_eq!(st.dns_cache_misses, 2);
    }

    #[test]
    fn per_origin_h3_connection_reuse_and_max_conns_cap() {
        let mut bridge = KaleidoscopeNetBridge::new(2, DEFAULT_STREAM_WINDOW_BYTES);
        bridge.max_streams_per_conn = 2;

        let origin = OriginKey::https("kaleidoscope.sexos.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(198, 51, 100, 42)],
            DnsProtocol::DoH,
            60_000,
            1_000,
        );

        // Streams 1 and 2 multiplex onto connection #1 (reused once).
        let s1 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                1_100,
            )
            .unwrap();
        let s2 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                1_200,
            )
            .unwrap();
        assert_eq!(bridge.streams[&s1].conn_id, bridge.streams[&s2].conn_id);

        // Connection #1 is now at max_streams_per_conn (2), so streams 3 & 4 open connection #2.
        let s3 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http2,
                1_300,
            )
            .unwrap();
        let s4 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::BackgroundFetch,
                AlpnProtocol::Http2,
                1_400,
            )
            .unwrap();
        assert_ne!(bridge.streams[&s1].conn_id, bridge.streams[&s3].conn_id);
        assert_eq!(bridge.streams[&s3].conn_id, bridge.streams[&s4].conn_id);

        // Both connections in the pool are saturated and max_conns_per_origin == 2 -> cap enforced!
        let err = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::BackgroundFetch,
                AlpnProtocol::Http3,
                1_500,
            )
            .unwrap_err();
        assert_eq!(
            err,
            TransportError::MaxConnsPerOriginReached {
                host: "kaleidoscope.sexos.org".to_string(),
                limit: 2,
            }
        );

        let st = bridge.stats();
        assert_eq!(st.connections_opened, 2);
        assert_eq!(st.connections_reused, 2);
    }

    #[test]
    fn h2_h3_connection_coalescing_across_san_origins() {
        let mut bridge = KaleidoscopeNetBridge::default();
        let shared_ip = IpAddr::v4(203, 0, 113, 77);

        bridge.cache_dns_positive("app.example.net", vec![shared_ip], DnsProtocol::DoQ, 60_000, 100);
        bridge.cache_dns_positive("cdn.example.net", vec![shared_ip], DnsProtocol::DoQ, 60_000, 100);

        let s1 = bridge
            .open_stream(
                OriginKey::https("app.example.net"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                200,
            )
            .unwrap();
        let conn_id = bridge.streams[&s1].conn_id;

        // Peer TLS 1.3 cert includes SAN `cdn.example.net`.
        bridge.authorize_coalescing(conn_id, "cdn.example.net").unwrap();

        let s2 = bridge
            .open_stream(
                OriginKey::https("cdn.example.net"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                250,
            )
            .unwrap();

        assert_eq!(bridge.streams[&s2].conn_id, conn_id);
        assert_eq!(bridge.stats().connections_opened, 1);
        assert_eq!(bridge.stats().connections_coalesced, 1);
    }

    #[test]
    fn qos_priority_scheduling_interactive_first_and_drr_weights() {
        let mut bridge = KaleidoscopeNetBridge::default();
        let origin = OriginKey::https("media.example.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(198, 51, 100, 99)],
            DnsProtocol::DoH,
            60_000,
            1_000,
        );

        let s_bg = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::BackgroundFetch,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let s_media = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Media4K60,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let s_sub = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let s_doc = bridge
            .open_stream(
                origin,
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();

        // Enqueue lowest priority first, highest priority last.
        bridge.send_on_stream(s_bg, b"bg-chunk", 10_000).unwrap();
        bridge.send_on_stream(s_media, b"4k60-frame", 10_100).unwrap();
        bridge.send_on_stream(s_sub, b"subresource-css", 10_200).unwrap();
        bridge.send_on_stream(s_doc, b"html-doc-head", 10_300).unwrap();

        // 1st dequeue MUST be strict-priority InteractiveDocument.
        let f1 = bridge.poll_next_egress_frame(10_400).unwrap();
        assert_eq!(f1.qos_class, TransportQoSClass::InteractiveDocument);
        assert_eq!(f1.payload, b"html-doc-head");

        // Remaining dequeue in DRR order: Subresource -> Media4K60 -> BackgroundFetch.
        let f2 = bridge.poll_next_egress_frame(10_500).unwrap();
        assert_eq!(f2.qos_class, TransportQoSClass::Subresource);

        let f3 = bridge.poll_next_egress_frame(10_600).unwrap();
        assert_eq!(f3.qos_class, TransportQoSClass::Media4K60);

        let f4 = bridge.poll_next_egress_frame(10_700).unwrap();
        assert_eq!(f4.qos_class, TransportQoSClass::BackgroundFetch);

        assert!(bridge.poll_next_egress_frame(10_800).is_none());
        assert_eq!(bridge.stats().frames_scheduled, 4);
    }

    #[test]
    fn flow_control_send_backpressure_and_window_update_recovery() {
        // Tiny 16-byte stream send window to exercise exact backpressure boundary.
        let mut bridge = KaleidoscopeNetBridge::new(4, 16);
        let origin = OriginKey::https("upload.example.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(203, 0, 113, 12)],
            DnsProtocol::DoH,
            60_000,
            1_000,
        );

        let sid = bridge
            .open_stream(
                origin,
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http2,
                1_000,
            )
            .unwrap();

        // First send of 24 bytes is clamped to the 16-byte window.
        let sent = bridge.send_on_stream(sid, &[0xAB; 24], 5_000).unwrap();
        assert_eq!(sent, 16);
        assert_eq!(bridge.streams[&sid].send_window, 0);

        // Next send MUST fail with FlowControlBackpressure because window == 0.
        let err = bridge.send_on_stream(sid, &[0xCD; 8], 5_100).unwrap_err();
        assert!(matches!(
            err,
            TransportError::FlowControlBackpressure { stream_id, .. } if stream_id == sid
        ));
        assert_eq!(bridge.stats().backpressure_stalls, 1);

        // Peer sends WINDOW_UPDATE(+12) -> stream unblocks and sends remaining 8 bytes.
        let new_win = bridge.grant_send_window(sid, 12).unwrap();
        assert_eq!(new_win, 12);

        let sent2 = bridge.send_on_stream(sid, &[0xCD; 8], 5_200).unwrap();
        assert_eq!(sent2, 8);
        assert_eq!(bridge.streams[&sid].send_window, 4);
    }

    #[test]
    fn recv_flow_control_window_enforcement_and_replenishment() {
        let mut bridge = KaleidoscopeNetBridge::new(4, 10);
        let origin = OriginKey::https("download.example.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(198, 51, 100, 20)],
            DnsProtocol::DoQ,
            60_000,
            1_000,
        );

        let sid = bridge
            .open_stream(
                origin,
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Media4K60,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();

        assert_eq!(bridge.deliver_inbound(sid, b"123456").unwrap(), 6);
        // Remaining recv_window is 4; delivering 5 bytes MUST fail.
        assert_eq!(
            bridge.deliver_inbound(sid, b"78901").unwrap_err(),
            TransportError::RecvWindowExceeded {
                stream_id: sid,
                available: 4,
                incoming: 5,
            }
        );

        // Consuming 6 bytes replenishes 6 bytes of recv_window (4 -> 10).
        let (data, inc) = bridge.read_stream(sid, 16).unwrap();
        assert_eq!(data, b"123456");
        assert_eq!(inc, 6);
        assert_eq!(bridge.deliver_inbound(sid, b"78901").unwrap(), 5);
    }

    #[test]
    fn ssrf_blocks_loopback_private_and_metadata_ips_for_untrusted_web() {
        let mut bridge = KaleidoscopeNetBridge::default();

        let blocked_targets = [
            ("loopback.evil", IpAddr::v4(127, 0, 0, 1)),
            ("rfc1918-10.evil", IpAddr::v4(10, 0, 0, 42)),
            ("rfc1918-172.evil", IpAddr::v4(172, 16, 5, 1)),
            ("rfc1918-192.evil", IpAddr::v4(192, 168, 1, 10)),
            ("metadata.evil", IpAddr::v4(169, 254, 169, 254)),
            (
                "v4mapped-loopback.evil",
                IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 127, 0, 0, 1]),
            ),
        ];

        for (host, ip) in blocked_targets {
            bridge.cache_dns_positive(host, vec![ip], DnsProtocol::DoH, 60_000, 1_000);
            let res = bridge.open_stream(
                OriginKey::https(host),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http2,
                1_100,
            );
            assert!(
                matches!(
                    res,
                    Err(TransportError::SsrfPrivateIpBlocked(_))
                        | Err(TransportError::SsrfMetadataBlocked(_))
                ),
                "expected SSRF block for {host} ({ip:?}), got {res:?}"
            );
        }

        assert_eq!(bridge.stats().ssrf_blocked, blocked_targets.len() as u64);

        // Collar allowlisting permits a private LAN host, while cloud metadata
        // remains strictly blocked even for CollarAllowlisted origins.
        bridge.egress_policy.allow_host("rfc1918-10.evil");
        assert!(bridge
            .open_stream(
                OriginKey::https("rfc1918-10.evil"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http2,
                1_200,
            )
            .is_ok());

        assert_eq!(
            bridge
                .open_stream(
                    OriginKey::https("metadata.evil"),
                    OriginTrust::CollarAllowlisted,
                    TransportQoSClass::InteractiveDocument,
                    AlpnProtocol::Http2,
                    1_200,
                )
                .unwrap_err(),
            TransportError::SsrfMetadataBlocked(IpAddr::v4(169, 254, 169, 254))
        );
    }

    #[test]
    fn clean_stream_teardown_and_idle_connection_eviction() {
        let mut bridge = KaleidoscopeNetBridge::new(1, DEFAULT_STREAM_WINDOW_BYTES);
        bridge.max_streams_per_conn = 1;
        bridge.idle_conn_timeout_ms = 10_000;

        let origin = OriginKey::https("teardown.example.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(203, 0, 113, 55)],
            DnsProtocol::DoQ,
            120_000,
            1_000,
        );

        let s1 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let cid = bridge.streams[&s1].conn_id;

        // While s1 is open, pool is full (1 conn, 1 stream cap).
        assert!(matches!(
            bridge.open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                1_100,
            ),
            Err(TransportError::MaxConnsPerOriginReached { .. })
        ));

        // Clean teardown of s1 frees the connection slot for reuse.
        bridge.close_stream(s1, 2_000).unwrap();
        assert!(!bridge.streams.contains_key(&s1));
        assert!(bridge.find_conn(cid).unwrap().active_streams.is_empty());

        // Opening s2 reuses the exact same connection.
        let s2 = bridge
            .open_stream(
                origin.clone(),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                2_500,
            )
            .unwrap();
        assert_eq!(bridge.streams[&s2].conn_id, cid);

        // Reset s2 and advance clock past idle_conn_timeout_ms -> connection evicted.
        bridge.reset_stream(s2, 0x08, 3_000).unwrap();
        assert_eq!(bridge.evict_idle_connections(12_999), 0);
        assert_eq!(bridge.evict_idle_connections(13_000), 1);
        assert!(bridge.find_conn(cid).is_none());

        let st = bridge.stats();
        assert_eq!(st.streams_opened, 2);
        assert_eq!(st.streams_closed, 1);
        assert_eq!(st.streams_reset, 1);
        assert_eq!(st.connections_reused, 1);
    }

    #[test]
    fn tls_alpn_state_transitions_and_codel_background_sojourn_drop() {
        let mut bridge = KaleidoscopeNetBridge::default();
        let origin = OriginKey::https("alpn.example.org");
        bridge.cache_dns_positive(
            &origin.host,
            vec![IpAddr::v4(198, 51, 100, 88)],
            DnsProtocol::DoH,
            60_000,
            1_000,
        );

        let s_bg = bridge
            .open_stream(
                origin,
                OriginTrust::UntrustedWeb,
                TransportQoSClass::BackgroundFetch,
                AlpnProtocol::Http2,
                1_000,
            )
            .unwrap();
        let cid = bridge.streams[&s_bg].conn_id;

        // Verify TLS 1.3 ALPN transition to Failed prevents further stream reuse.
        bridge
            .set_alpn_state(
                cid,
                TlsAlpnState::Failed {
                    reason: "alpn_mismatch",
                },
            )
            .unwrap();
        assert!(!bridge.find_conn(cid).unwrap().can_accept_stream());

        // Queue two background frames and let sojourn exceed target + CODEL_INTERVAL_US.
        bridge.send_on_stream(s_bg, b"stale-bg-1", 10_000).unwrap();
        bridge.send_on_stream(s_bg, b"fresh-bg-2", 200_000).unwrap();

        // First poll at 100_000us records first_above_us (sojourn 90ms > 25ms target).
        // Add a third frame so queue length > 1 when second poll fires past interval.
        bridge.send_on_stream(s_bg, b"fresh-bg-3", 210_000).unwrap();
        let _ = bridge.poll_next_egress_frame(100_000);
        // Enqueue two more stale frames at t=100_000 and poll at t=250_000 (>100ms later).
        bridge.send_on_stream(s_bg, b"stale-bg-4", 100_000).unwrap();
        bridge.send_on_stream(s_bg, b"stale-bg-5", 100_000).unwrap();
        let _ = bridge.poll_next_egress_frame(250_000);

        assert!(bridge.stats().codel_drops >= 1);
    }
}
