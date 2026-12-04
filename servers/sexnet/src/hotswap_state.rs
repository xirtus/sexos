// SPDX-License-Identifier: GPL-3.0-only
//! `SexNet` Zero-Drop Live Hotswap State Capsule.
//!
//! Captures and restores live `sexnet` networking state across a live service
//! `hotswap` with **zero dropped TCP/H2/H3 sockets or WireGuard tunnels**:
//! - Active TCP sockets (`socket_id`, `owner_pd`, local/remote IP+port,
//!   `snd_nxt`, `rcv_nxt`, `cwnd`, `ssthresh`, `rcv_wnd`, buffered unread bytes).
//! - Active WireGuard peers (`peer_id`, session key epoch, redacted TX/RX
//!   session keys, monotonic TX/RX nonce counters, and 64-bit replay bitmap
//!   with strict non-regression enforcement).
//! - DoH/DoQ DNS cache entries (expired entries are deterministically pruned
//!   on hydrate).
//! - Collar SSRF egress allowlist (always re-enforced fail-closed on export
//!   and hydrate).
//! - Deterministic little-endian binary codec with pure-integer FIPS 180-4
//!   SHA-256 integrity verification and zero-plaintext `Debug` redaction on
//!   WireGuard key material.
//!
//! `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, integer-only math
//! (`+soft-float` safe), zero external dependencies.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Wire magic identifying a `SexNet` live hotswap state capsule (`SXNETHS1`).
pub const CAPSULE_MAGIC: [u8; 8] = *b"SXNETHS1";
/// Binary wire format version.
pub const CAPSULE_VERSION: u32 = 1;
/// SHA-256 digest length in bytes.
pub const SHA256_LEN: usize = 32;
/// Minimum valid wire length: 8 (magic) + 4 (version) + 8 (seq) + 8 (ts) + 32 (sha256).
pub const MIN_WIRE_LEN: usize = 8 + 4 + 8 + 8 + SHA256_LEN;

/// Upper bounds preventing malformed capsules from exhausting allocator memory.
pub const MAX_TCP_SOCKETS: usize = 65_536;
pub const MAX_UNREAD_BYTES_PER_SOCKET: usize = 4 * 1024 * 1024;
pub const MAX_WG_PEERS: usize = 4_096;
pub const MAX_DNS_ENTRIES: usize = 16_384;
pub const MAX_DNS_HOSTNAME_LEN: usize = 255;
pub const MAX_DNS_ADDRS_PER_ENTRY: usize = 64;
pub const MAX_SSRF_RULES: usize = 4_096;
pub const MAX_PORTS_PER_RULE: usize = 256;

/// Errors returned during hotswap state export, decoding, or hydration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotswapError {
    /// Wire buffer is shorter than the minimum header + SHA-256 trailer.
    Truncated,
    /// Capsule magic bytes did not match [`CAPSULE_MAGIC`].
    InvalidMagic,
    /// Unsupported capsule wire version.
    UnsupportedVersion(u32),
    /// SHA-256 integrity digest verification failed (capsule tampered or corrupt).
    ChecksumMismatch,
    /// Unexpected trailing bytes remained after decoding the payload.
    TrailingBytes,
    /// An encoded enum discriminant or boolean flag had an invalid value.
    InvalidTag,
    /// An encoded UTF-8 hostname string was invalid.
    InvalidUtf8,
    /// A decoded collection or buffer exceeded safety limits.
    LimitExceeded,
    /// Duplicate TCP `socket_id` encountered.
    DuplicateSocketId(u64),
    /// Duplicate WireGuard `peer_id` encountered.
    DuplicateWgPeer(u32),
    /// WireGuard peer contained an all-zero session key.
    ZeroWgKey(u32),
    /// WireGuard session key epoch regressed below the recorded monotonic floor.
    WgEpochRegression {
        peer_id: u32,
        preserved_epoch: u64,
        floor_epoch: u64,
    },
    /// WireGuard TX or RX monotonic nonce regressed below the recorded floor.
    WgNonceRegression {
        peer_id: u32,
        direction: NonceDirection,
        preserved_nonce: u64,
        floor_nonce: u64,
    },
    /// WireGuard inbound packet nonce was already seen or fell behind the 64-bit replay window.
    WgReplayRejected {
        peer_id: u32,
        nonce: u64,
        rx_nonce_max: u64,
    },
    /// Collar SSRF policy attempted to disable fail-closed enforcement.
    SsrfFailOpenForbidden,
    /// Collar SSRF CIDR prefix length exceeded address family bit width.
    InvalidCidrPrefix { prefix_len: u8, max_bits: u8 },
}

/// Direction of a WireGuard monotonic nonce check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NonceDirection {
    Tx,
    Rx,
}

/// IPv4 or IPv6 address (`no_std`, zero external deps).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NetIpAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl NetIpAddr {
    /// Returns the bit width of this address family (32 for IPv4, 128 for IPv6).
    pub const fn max_prefix_len(&self) -> u8 {
        match self {
            NetIpAddr::V4(_) => 32,
            NetIpAddr::V6(_) => 128,
        }
    }

    /// Returns `true` for cloud metadata endpoints (`169.254.169.254`, `fd00:ec2::254`,
    /// and IPv4-mapped `::ffff:169.254.169.254`).
    pub const fn is_cloud_metadata(&self) -> bool {
        match *self {
            NetIpAddr::V4([169, 254, 169, 254]) => true,
            NetIpAddr::V6(b) => {
                // fd00:ec2::254
                let is_aws_v6 = b[0] == 0xfd
                    && b[1] == 0x00
                    && b[2] == 0x0e
                    && b[3] == 0xc2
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
                    && b[15] == 0x54;
                // ::ffff:169.254.169.254
                let is_v4_mapped = b[0] == 0
                    && b[1] == 0
                    && b[2] == 0
                    && b[3] == 0
                    && b[4] == 0
                    && b[5] == 0
                    && b[6] == 0
                    && b[7] == 0
                    && b[8] == 0
                    && b[9] == 0
                    && b[10] == 0xff
                    && b[11] == 0xff
                    && b[12] == 169
                    && b[13] == 254
                    && b[14] == 169
                    && b[15] == 254;
                is_aws_v6 || is_v4_mapped
            }
            _ => false,
        }
    }

    /// Returns `true` if the IP is loopback, RFC 1918 private, link-local,
    /// CGNAT, IPv6 ULA, or an IPv4-mapped IPv6 encoding of any private IPv4 range.
    pub const fn is_private_or_loopback(&self) -> bool {
        match *self {
            NetIpAddr::V4([a, b, _, _]) => {
                a == 127
                    || a == 10
                    || a == 0
                    || (a == 172 && b >= 16 && b <= 31)
                    || (a == 192 && b == 168)
                    || (a == 169 && b == 254)
                    || (a == 100 && b >= 64 && b <= 127)
            }
            NetIpAddr::V6(bytes) => {
                // :: or ::1
                let all_zero_prefix = bytes[0] == 0
                    && bytes[1] == 0
                    && bytes[2] == 0
                    && bytes[3] == 0
                    && bytes[4] == 0
                    && bytes[5] == 0
                    && bytes[6] == 0
                    && bytes[7] == 0
                    && bytes[8] == 0
                    && bytes[9] == 0;
                if all_zero_prefix
                    && bytes[10] == 0
                    && bytes[11] == 0
                    && bytes[12] == 0
                    && bytes[13] == 0
                    && bytes[14] == 0
                    && (bytes[15] == 0 || bytes[15] == 1)
                {
                    return true;
                }
                // ::ffff:a.b.c.d
                if all_zero_prefix && bytes[10] == 0xff && bytes[11] == 0xff {
                    return NetIpAddr::V4([bytes[12], bytes[13], bytes[14], bytes[15]])
                        .is_private_or_loopback();
                }
                // fe80::/10 link-local or fc00::/7 ULA
                let is_link_local = bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80;
                let is_ula = (bytes[0] & 0xfe) == 0xfc;
                is_link_local || is_ula
            }
        }
    }

    /// Checks whether `self` falls inside the CIDR block `(network, prefix_len)`.
    pub fn matches_cidr(&self, network: NetIpAddr, prefix_len: u8) -> bool {
        match (*self, network) {
            (NetIpAddr::V4(ip), NetIpAddr::V4(net)) => {
                if prefix_len > 32 {
                    return false;
                }
                if prefix_len == 0 {
                    return true;
                }
                let mask = u32::MAX.checked_shl((32 - prefix_len) as u32).unwrap_or(0);
                (u32::from_be_bytes(ip) & mask) == (u32::from_be_bytes(net) & mask)
            }
            (NetIpAddr::V6(ip), NetIpAddr::V6(net)) => {
                if prefix_len > 128 {
                    return false;
                }
                if prefix_len == 0 {
                    return true;
                }
                let mask = u128::MAX.checked_shl((128 - prefix_len) as u32).unwrap_or(0);
                (u128::from_be_bytes(ip) & mask) == (u128::from_be_bytes(net) & mask)
            }
            _ => false,
        }
    }
}

/// Socket endpoint (`IP + port`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetEndpoint {
    pub ip: NetIpAddr,
    pub port: u16,
}

impl NetEndpoint {
    pub const fn new(ip: NetIpAddr, port: u16) -> Self {
        Self { ip, port }
    }
}

/// TCP connection FSM state preserved across hotswap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TcpConnState {
    SynSent = 1,
    SynReceived = 2,
    Established = 3,
    FinWait1 = 4,
    FinWait2 = 5,
    CloseWait = 6,
    Closing = 7,
    LastAck = 8,
}

impl TcpConnState {
    fn from_tag(tag: u8) -> Result<Self, HotswapError> {
        match tag {
            1 => Ok(Self::SynSent),
            2 => Ok(Self::SynReceived),
            3 => Ok(Self::Established),
            4 => Ok(Self::FinWait1),
            5 => Ok(Self::FinWait2),
            6 => Ok(Self::CloseWait),
            7 => Ok(Self::Closing),
            8 => Ok(Self::LastAck),
            _ => Err(HotswapError::InvalidTag),
        }
    }
}

/// Application-layer protocol negotiated on a preserved socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SocketAlpn {
    RawTcp = 0,
    Http11 = 1,
    H2 = 2,
    H3 = 3,
}

impl SocketAlpn {
    fn from_tag(tag: u8) -> Result<Self, HotswapError> {
        match tag {
            0 => Ok(Self::RawTcp),
            1 => Ok(Self::Http11),
            2 => Ok(Self::H2),
            3 => Ok(Self::H3),
            _ => Err(HotswapError::InvalidTag),
        }
    }
}

/// Preserved active TCP / H2 / H3 socket state across a live `sexnet` hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedTcpSocket {
    pub socket_id: u64,
    pub owner_pd: u32,
    pub local: NetEndpoint,
    pub remote: NetEndpoint,
    pub state: TcpConnState,
    pub alpn: SocketAlpn,
    pub snd_nxt: u32,
    pub rcv_nxt: u32,
    pub cwnd: u32,
    pub ssthresh: u32,
    pub rcv_wnd: u32,
    pub unread_bytes: Vec<u8>,
}

/// WireGuard 256-bit symmetric session key with mandatory zero-plaintext `Debug` redaction.
#[derive(Clone, PartialEq, Eq)]
pub struct WgKeyMaterial([u8; 32]);

impl WgKeyMaterial {
    /// Construct key material from raw 32-byte key.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Borrow the underlying 32-byte key for cryptographic operations.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Returns `true` if every byte of the key is zero.
    pub fn is_all_zero(&self) -> bool {
        let mut acc = 0u8;
        for &b in &self.0 {
            acc |= b;
        }
        acc == 0
    }
}

impl fmt::Debug for WgKeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WgKeyMaterial([REDACTED])")
    }
}

/// Preserved active WireGuard peer tunnel state across a live `sexnet` hotswap.
///
/// Monotonic `tx_nonce` and `rx_nonce_max` MUST NEVER regress across hotswap.
/// Session keys are redacted in `Debug` output so logs never leak plaintext keys.
#[derive(Clone, PartialEq, Eq)]
pub struct PreservedWgPeer {
    pub peer_id: u32,
    pub session_key_epoch: u64,
    pub tx_key: WgKeyMaterial,
    pub rx_key: WgKeyMaterial,
    pub tx_nonce: u64,
    pub rx_nonce_max: u64,
    pub replay_bitmap: u64,
    pub endpoint: Option<NetEndpoint>,
}

impl PreservedWgPeer {
    /// Validates and advances the 64-bit sliding anti-replay window for an
    /// inbound WireGuard packet carrying `nonce`.
    ///
    /// Bit 0 of `replay_bitmap` corresponds to `rx_nonce_max`, bit `d`
    /// corresponds to `rx_nonce_max - d` for `0 <= d < 64`.
    pub fn check_and_accept_rx_nonce(&mut self, nonce: u64) -> Result<(), HotswapError> {
        if nonce > self.rx_nonce_max {
            let delta = nonce - self.rx_nonce_max;
            if delta >= 64 {
                self.replay_bitmap = 1u64;
            } else {
                self.replay_bitmap = (self.replay_bitmap << (delta as u32)) | 1u64;
            }
            self.rx_nonce_max = nonce;
            Ok(())
        } else {
            let delta = self.rx_nonce_max - nonce;
            if delta >= 64 {
                return Err(HotswapError::WgReplayRejected {
                    peer_id: self.peer_id,
                    nonce,
                    rx_nonce_max: self.rx_nonce_max,
                });
            }
            let mask = 1u64 << (delta as u32);
            if (self.replay_bitmap & mask) != 0 {
                return Err(HotswapError::WgReplayRejected {
                    peer_id: self.peer_id,
                    nonce,
                    rx_nonce_max: self.rx_nonce_max,
                });
            }
            self.replay_bitmap |= mask;
            Ok(())
        }
    }

    /// Allocates the next strictly monotonic TX nonce.
    pub fn next_tx_nonce(&mut self) -> Option<u64> {
        let current = self.tx_nonce;
        self.tx_nonce = self.tx_nonce.checked_add(1)?;
        Some(current)
    }
}

impl fmt::Debug for PreservedWgPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreservedWgPeer")
            .field("peer_id", &self.peer_id)
            .field("session_key_epoch", &self.session_key_epoch)
            .field("tx_key", &self.tx_key)
            .field("rx_key", &self.rx_key)
            .field("tx_nonce", &self.tx_nonce)
            .field("rx_nonce_max", &self.rx_nonce_max)
            .field("replay_bitmap", &self.replay_bitmap)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

/// Recorded monotonic floor for a WireGuard peer used to refuse nonce/epoch
/// regression across hotswap boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WgNonceFloor {
    pub peer_id: u32,
    pub min_session_epoch: u64,
    pub min_tx_nonce: u64,
    pub min_rx_nonce_max: u64,
}

impl WgNonceFloor {
    /// Captures the monotonic floor from an active peer prior to hotswap.
    pub const fn from_peer(peer: &PreservedWgPeer) -> Self {
        Self {
            peer_id: peer.peer_id,
            min_session_epoch: peer.session_key_epoch,
            min_tx_nonce: peer.tx_nonce,
            min_rx_nonce_max: peer.rx_nonce_max,
        }
    }
}

/// Encrypted DNS upstream transport protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DnsUpstreamProto {
    DoH = 1,
    DoQ = 2,
}

impl DnsUpstreamProto {
    fn from_tag(tag: u8) -> Result<Self, HotswapError> {
        match tag {
            1 => Ok(Self::DoH),
            2 => Ok(Self::DoQ),
            _ => Err(HotswapError::InvalidTag),
        }
    }
}

/// Preserved DoH/DoQ DNS cache entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedDnsEntry {
    pub hostname: String,
    pub protocol: DnsUpstreamProto,
    pub addresses: Vec<NetIpAddr>,
    pub is_negative: bool,
    pub expires_at_ms: u64,
}

/// Single Collar SSRF egress allowlist rule (CIDR + optional port allowlist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SsrfAllowRule {
    pub network: NetIpAddr,
    pub prefix_len: u8,
    /// If empty, all ports on `network/prefix_len` are permitted by this rule.
    pub allowed_ports: Vec<u16>,
}

impl SsrfAllowRule {
    pub fn validate(&self) -> Result<(), HotswapError> {
        let max_bits = self.network.max_prefix_len();
        if self.prefix_len > max_bits {
            return Err(HotswapError::InvalidCidrPrefix {
                prefix_len: self.prefix_len,
                max_bits,
            });
        }
        if self.allowed_ports.len() > MAX_PORTS_PER_RULE {
            return Err(HotswapError::LimitExceeded);
        }
        Ok(())
    }

    pub fn matches(&self, target: NetEndpoint) -> bool {
        if !target.ip.matches_cidr(self.network, self.prefix_len) {
            return false;
        }
        if self.allowed_ports.is_empty() {
            return true;
        }
        self.allowed_ports.contains(&target.port)
    }
}

/// Collar SSRF egress allowlist policy preserved across hotswap.
///
/// `fail_closed` MUST always remain `true`; export and hydration both refuse
/// any policy attempting to downgrade to fail-open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedSsrfPolicy {
    pub fail_closed: bool,
    pub allow_public_internet: bool,
    pub block_cloud_metadata: bool,
    pub allowlist: Vec<SsrfAllowRule>,
}

impl PreservedSsrfPolicy {
    /// Constructs a strict fail-closed Collar SSRF policy with explicit allowlist rules.
    pub fn fail_closed_with_rules(
        allow_public_internet: bool,
        allowlist: Vec<SsrfAllowRule>,
    ) -> Self {
        Self {
            fail_closed: true,
            allow_public_internet,
            block_cloud_metadata: true,
            allowlist,
        }
    }

    /// Validates that the policy is fail-closed and all CIDR rules are well-formed.
    pub fn validate(&self) -> Result<(), HotswapError> {
        if !self.fail_closed {
            return Err(HotswapError::SsrfFailOpenForbidden);
        }
        if self.allowlist.len() > MAX_SSRF_RULES {
            return Err(HotswapError::LimitExceeded);
        }
        for rule in &self.allowlist {
            rule.validate()?;
        }
        Ok(())
    }

    /// Evaluates whether egress to `target` is permitted under this policy.
    pub fn is_egress_allowed(&self, target: NetEndpoint) -> bool {
        // Defense in depth: never permit egress if fail_closed was somehow cleared.
        if !self.fail_closed {
            return false;
        }
        // Cloud metadata endpoints are unconditionally denied when guarded.
        if self.block_cloud_metadata && target.ip.is_cloud_metadata() {
            return false;
        }
        // Explicit Collar allowlist match.
        if self.allowlist.iter().any(|rule| rule.matches(target)) {
            return true;
        }
        // Otherwise, only allow non-private public internet if explicitly enabled.
        self.allow_public_internet && !target.ip.is_private_or_loopback()
    }
}

/// Live `SexNet` networking state captured before or restored after a hotswap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveNetState {
    pub tcp_sockets: Vec<PreservedTcpSocket>,
    pub wg_peers: Vec<PreservedWgPeer>,
    pub dns_entries: Vec<PreservedDnsEntry>,
    pub ssrf_policy: PreservedSsrfPolicy,
}

/// Authenticated binary hotswap state capsule for `SexNet`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetHotswapCapsule {
    pub version: u32,
    pub capsule_seq: u64,
    pub exported_at_ms: u64,
    pub tcp_sockets: Vec<PreservedTcpSocket>,
    pub wg_peers: Vec<PreservedWgPeer>,
    pub dns_entries: Vec<PreservedDnsEntry>,
    pub ssrf_policy: PreservedSsrfPolicy,
    pub checksum: [u8; SHA256_LEN],
}

/// Result of hydrating a [`NetHotswapCapsule`] into a newly swapped `sexnet` instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HydratedNetState {
    pub state: LiveNetState,
    pub capsule_seq: u64,
    pub exported_at_ms: u64,
    pub checksum: [u8; SHA256_LEN],
    pub dns_entries_pruned: usize,
}

impl NetHotswapCapsule {
    /// Encodes the capsule deterministically to bytes with trailing SHA-256 checksum.
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        self.encode_body_into(&mut buf);
        let digest = sha256(&buf);
        buf.extend_from_slice(&digest);
        buf
    }

    /// Recomputes the canonical SHA-256 digest and verifies it matches `self.checksum`.
    pub fn verify_integrity(&self) -> bool {
        let mut buf = Vec::new();
        self.encode_body_into(&mut buf);
        let digest = sha256(&buf);
        ct_eq_32(&digest, &self.checksum)
    }

    /// Decodes a capsule from wire bytes, verifying magic, version, SHA-256 checksum,
    /// structural bounds, and absence of trailing garbage.
    pub fn decode(bytes: &[u8]) -> Result<Self, HotswapError> {
        if bytes.len() < MIN_WIRE_LEN {
            return Err(HotswapError::Truncated);
        }
        let body_len = bytes.len() - SHA256_LEN;
        let (body, trailer) = bytes.split_at(body_len);
        let mut expected_checksum = [0u8; SHA256_LEN];
        expected_checksum.copy_from_slice(trailer);

        // Verify magic & version before full parse, and verify SHA-256 in constant time.
        if &body[0..8] != CAPSULE_MAGIC.as_slice() {
            return Err(HotswapError::InvalidMagic);
        }
        let version = u32::from_le_bytes([body[8], body[9], body[10], body[11]]);
        if version != CAPSULE_VERSION {
            return Err(HotswapError::UnsupportedVersion(version));
        }

        let computed = sha256(body);
        if !ct_eq_32(&computed, &expected_checksum) {
            return Err(HotswapError::ChecksumMismatch);
        }

        let mut reader = WireReader::new(&body[12..]);
        let capsule_seq = reader.read_u64()?;
        let exported_at_ms = reader.read_u64()?;

        // Decode TCP sockets
        let tcp_count = reader.read_u32()? as usize;
        if tcp_count > MAX_TCP_SOCKETS {
            return Err(HotswapError::LimitExceeded);
        }
        let mut tcp_sockets = Vec::with_capacity(tcp_count);
        for _ in 0..tcp_count {
            let socket_id = reader.read_u64()?;
            let owner_pd = reader.read_u32()?;
            let local = reader.read_endpoint()?;
            let remote = reader.read_endpoint()?;
            let state = TcpConnState::from_tag(reader.read_u8()?)?;
            let alpn = SocketAlpn::from_tag(reader.read_u8()?)?;
            let snd_nxt = reader.read_u32()?;
            let rcv_nxt = reader.read_u32()?;
            let cwnd = reader.read_u32()?;
            let ssthresh = reader.read_u32()?;
            let rcv_wnd = reader.read_u32()?;
            let unread_len = reader.read_u32()? as usize;
            if unread_len > MAX_UNREAD_BYTES_PER_SOCKET {
                return Err(HotswapError::LimitExceeded);
            }
            let unread_bytes = reader.read_bytes(unread_len)?.to_vec();
            tcp_sockets.push(PreservedTcpSocket {
                socket_id,
                owner_pd,
                local,
                remote,
                state,
                alpn,
                snd_nxt,
                rcv_nxt,
                cwnd,
                ssthresh,
                rcv_wnd,
                unread_bytes,
            });
        }

        // Decode WireGuard peers
        let wg_count = reader.read_u32()? as usize;
        if wg_count > MAX_WG_PEERS {
            return Err(HotswapError::LimitExceeded);
        }
        let mut wg_peers = Vec::with_capacity(wg_count);
        for _ in 0..wg_count {
            let peer_id = reader.read_u32()?;
            let session_key_epoch = reader.read_u64()?;
            let tx_key = WgKeyMaterial::from_bytes(reader.read_array_32()?);
            let rx_key = WgKeyMaterial::from_bytes(reader.read_array_32()?);
            let tx_nonce = reader.read_u64()?;
            let rx_nonce_max = reader.read_u64()?;
            let replay_bitmap = reader.read_u64()?;
            let has_ep = reader.read_bool()?;
            let endpoint = if has_ep {
                Some(reader.read_endpoint()?)
            } else {
                None
            };
            wg_peers.push(PreservedWgPeer {
                peer_id,
                session_key_epoch,
                tx_key,
                rx_key,
                tx_nonce,
                rx_nonce_max,
                replay_bitmap,
                endpoint,
            });
        }

        // Decode DNS cache entries
        let dns_count = reader.read_u32()? as usize;
        if dns_count > MAX_DNS_ENTRIES {
            return Err(HotswapError::LimitExceeded);
        }
        let mut dns_entries = Vec::with_capacity(dns_count);
        for _ in 0..dns_count {
            let host_len = reader.read_u16()? as usize;
            if host_len > MAX_DNS_HOSTNAME_LEN {
                return Err(HotswapError::LimitExceeded);
            }
            let host_bytes = reader.read_bytes(host_len)?;
            let hostname = core::str::from_utf8(host_bytes)
                .map_err(|_| HotswapError::InvalidUtf8)?;
            let protocol = DnsUpstreamProto::from_tag(reader.read_u8()?)?;
            let is_negative = reader.read_bool()?;
            let expires_at_ms = reader.read_u64()?;
            let addr_count = reader.read_u16()? as usize;
            if addr_count > MAX_DNS_ADDRS_PER_ENTRY {
                return Err(HotswapError::LimitExceeded);
            }
            let mut addresses = Vec::with_capacity(addr_count);
            for _ in 0..addr_count {
                addresses.push(reader.read_ip()?);
            }
            dns_entries.push(PreservedDnsEntry {
                hostname: String::from(hostname),
                protocol,
                addresses,
                is_negative,
                expires_at_ms,
            });
        }

        // Decode Collar SSRF policy
        let fail_closed = reader.read_bool()?;
        let allow_public_internet = reader.read_bool()?;
        let block_cloud_metadata = reader.read_bool()?;
        let rule_count = reader.read_u32()? as usize;
        if rule_count > MAX_SSRF_RULES {
            return Err(HotswapError::LimitExceeded);
        }
        let mut allowlist = Vec::with_capacity(rule_count);
        for _ in 0..rule_count {
            let network = reader.read_ip()?;
            let prefix_len = reader.read_u8()?;
            let port_count = reader.read_u16()? as usize;
            if port_count > MAX_PORTS_PER_RULE {
                return Err(HotswapError::LimitExceeded);
            }
            let mut allowed_ports = Vec::with_capacity(port_count);
            for _ in 0..port_count {
                allowed_ports.push(reader.read_u16()?);
            }
            let rule = SsrfAllowRule {
                network,
                prefix_len,
                allowed_ports,
            };
            rule.validate()?;
            allowlist.push(rule);
        }

        if reader.remaining() != 0 {
            return Err(HotswapError::TrailingBytes);
        }

        let ssrf_policy = PreservedSsrfPolicy {
            fail_closed,
            allow_public_internet,
            block_cloud_metadata,
            allowlist,
        };

        Ok(Self {
            version,
            capsule_seq,
            exported_at_ms,
            tcp_sockets,
            wg_peers,
            dns_entries,
            ssrf_policy,
            checksum: expected_checksum,
        })
    }

    fn encode_body_into(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&CAPSULE_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&self.capsule_seq.to_le_bytes());
        out.extend_from_slice(&self.exported_at_ms.to_le_bytes());

        // TCP sockets
        out.extend_from_slice(&(self.tcp_sockets.len() as u32).to_le_bytes());
        for s in &self.tcp_sockets {
            out.extend_from_slice(&s.socket_id.to_le_bytes());
            out.extend_from_slice(&s.owner_pd.to_le_bytes());
            encode_endpoint(out, s.local);
            encode_endpoint(out, s.remote);
            out.push(s.state as u8);
            out.push(s.alpn as u8);
            out.extend_from_slice(&s.snd_nxt.to_le_bytes());
            out.extend_from_slice(&s.rcv_nxt.to_le_bytes());
            out.extend_from_slice(&s.cwnd.to_le_bytes());
            out.extend_from_slice(&s.ssthresh.to_le_bytes());
            out.extend_from_slice(&s.rcv_wnd.to_le_bytes());
            out.extend_from_slice(&(s.unread_bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(&s.unread_bytes);
        }

        // WireGuard peers
        out.extend_from_slice(&(self.wg_peers.len() as u32).to_le_bytes());
        for p in &self.wg_peers {
            out.extend_from_slice(&p.peer_id.to_le_bytes());
            out.extend_from_slice(&p.session_key_epoch.to_le_bytes());
            out.extend_from_slice(p.tx_key.as_bytes());
            out.extend_from_slice(p.rx_key.as_bytes());
            out.extend_from_slice(&p.tx_nonce.to_le_bytes());
            out.extend_from_slice(&p.rx_nonce_max.to_le_bytes());
            out.extend_from_slice(&p.replay_bitmap.to_le_bytes());
            match p.endpoint {
                Some(ep) => {
                    out.push(1);
                    encode_endpoint(out, ep);
                }
                None => out.push(0),
            }
        }

        // DNS cache entries
        out.extend_from_slice(&(self.dns_entries.len() as u32).to_le_bytes());
        for d in &self.dns_entries {
            let host_bytes = d.hostname.as_bytes();
            out.extend_from_slice(&(host_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(host_bytes);
            out.push(d.protocol as u8);
            out.push(u8::from(d.is_negative));
            out.extend_from_slice(&d.expires_at_ms.to_le_bytes());
            out.extend_from_slice(&(d.addresses.len() as u16).to_le_bytes());
            for &ip in &d.addresses {
                encode_ip(out, ip);
            }
        }

        // Collar SSRF policy
        out.push(u8::from(self.ssrf_policy.fail_closed));
        out.push(u8::from(self.ssrf_policy.allow_public_internet));
        out.push(u8::from(self.ssrf_policy.block_cloud_metadata));
        out.extend_from_slice(&(self.ssrf_policy.allowlist.len() as u32).to_le_bytes());
        for r in &self.ssrf_policy.allowlist {
            encode_ip(out, r.network);
            out.push(r.prefix_len);
            out.extend_from_slice(&(r.allowed_ports.len() as u16).to_le_bytes());
            for &port in &r.allowed_ports {
                out.extend_from_slice(&port.to_le_bytes());
            }
        }
    }
}

/// Validates and exports live `SexNet` networking state into a signed/hashed
/// [`NetHotswapCapsule`] and its deterministic binary wire representation.
pub fn export_net_state(
    state: &LiveNetState,
    capsule_seq: u64,
    exported_at_ms: u64,
) -> Result<(NetHotswapCapsule, Vec<u8>), HotswapError> {
    if state.tcp_sockets.len() > MAX_TCP_SOCKETS
        || state.wg_peers.len() > MAX_WG_PEERS
        || state.dns_entries.len() > MAX_DNS_ENTRIES
    {
        return Err(HotswapError::LimitExceeded);
    }

    // Validate TCP sockets (unique IDs, bounded unread buffers).
    let mut seen_sockets = BTreeSet::new();
    for sock in &state.tcp_sockets {
        if !seen_sockets.insert(sock.socket_id) {
            return Err(HotswapError::DuplicateSocketId(sock.socket_id));
        }
        if sock.unread_bytes.len() > MAX_UNREAD_BYTES_PER_SOCKET {
            return Err(HotswapError::LimitExceeded);
        }
    }

    // Validate WireGuard peers (unique peer IDs, non-zero keys).
    let mut seen_peers = BTreeSet::new();
    for peer in &state.wg_peers {
        if !seen_peers.insert(peer.peer_id) {
            return Err(HotswapError::DuplicateWgPeer(peer.peer_id));
        }
        if peer.tx_key.is_all_zero() || peer.rx_key.is_all_zero() {
            return Err(HotswapError::ZeroWgKey(peer.peer_id));
        }
    }

    // Validate DNS cache entries.
    for entry in &state.dns_entries {
        if entry.hostname.len() > MAX_DNS_HOSTNAME_LEN
            || entry.addresses.len() > MAX_DNS_ADDRS_PER_ENTRY
        {
            return Err(HotswapError::LimitExceeded);
        }
    }

    // Validate Collar SSRF policy (fail-closed mandatory).
    state.ssrf_policy.validate()?;

    let mut capsule = NetHotswapCapsule {
        version: CAPSULE_VERSION,
        capsule_seq,
        exported_at_ms,
        tcp_sockets: state.tcp_sockets.clone(),
        wg_peers: state.wg_peers.clone(),
        dns_entries: state.dns_entries.clone(),
        ssrf_policy: state.ssrf_policy.clone(),
        checksum: [0u8; SHA256_LEN],
    };

    let wire = capsule.encode();
    capsule
        .checksum
        .copy_from_slice(&wire[wire.len() - SHA256_LEN..]);
    Ok((capsule, wire))
}

/// Decodes, verifies, and hydrates a `SexNet` hotswap capsule into live state:
/// 1. Verifies SHA-256 integrity digest (refuses any tampered bytes).
/// 2. Enforces Collar SSRF policy fail-closed invariants.
/// 3. Enforces WireGuard monotonic session-epoch and TX/RX nonce non-regression
///    against `wg_nonce_floors` (refuses any regression!).
/// 4. Prunes expired DoH/DoQ DNS cache entries (`expires_at_ms <= now_ms`).
/// 5. Preserves all active TCP/H2/H3 sockets with exact sequence numbers,
///    congestion/receive windows, and unread byte buffers.
pub fn hydrate_net_state(
    wire_bytes: &[u8],
    now_ms: u64,
    wg_nonce_floors: &[WgNonceFloor],
) -> Result<HydratedNetState, HotswapError> {
    let capsule = NetHotswapCapsule::decode(wire_bytes)?;

    // Always re-enforce Collar SSRF policy fail-closed.
    capsule.ssrf_policy.validate()?;

    // Verify unique TCP socket IDs.
    let mut seen_sockets = BTreeSet::new();
    for sock in &capsule.tcp_sockets {
        if !seen_sockets.insert(sock.socket_id) {
            return Err(HotswapError::DuplicateSocketId(sock.socket_id));
        }
    }

    // Verify WireGuard peers: unique IDs, non-zero keys, monotonic nonces.
    let mut seen_peers = BTreeSet::new();
    for peer in &capsule.wg_peers {
        if !seen_peers.insert(peer.peer_id) {
            return Err(HotswapError::DuplicateWgPeer(peer.peer_id));
        }
        if peer.tx_key.is_all_zero() || peer.rx_key.is_all_zero() {
            return Err(HotswapError::ZeroWgKey(peer.peer_id));
        }
        if let Some(floor) = wg_nonce_floors.iter().find(|f| f.peer_id == peer.peer_id) {
            if peer.session_key_epoch < floor.min_session_epoch {
                return Err(HotswapError::WgEpochRegression {
                    peer_id: peer.peer_id,
                    preserved_epoch: peer.session_key_epoch,
                    floor_epoch: floor.min_session_epoch,
                });
            }
            if peer.session_key_epoch == floor.min_session_epoch {
                if peer.tx_nonce < floor.min_tx_nonce {
                    return Err(HotswapError::WgNonceRegression {
                        peer_id: peer.peer_id,
                        direction: NonceDirection::Tx,
                        preserved_nonce: peer.tx_nonce,
                        floor_nonce: floor.min_tx_nonce,
                    });
                }
                if peer.rx_nonce_max < floor.min_rx_nonce_max {
                    return Err(HotswapError::WgNonceRegression {
                        peer_id: peer.peer_id,
                        direction: NonceDirection::Rx,
                        preserved_nonce: peer.rx_nonce_max,
                        floor_nonce: floor.min_rx_nonce_max,
                    });
                }
            }
        }
    }

    // Prune expired DoH/DoQ DNS cache entries.
    let total_dns = capsule.dns_entries.len();
    let live_dns: Vec<PreservedDnsEntry> = capsule
        .dns_entries
        .into_iter()
        .filter(|entry| entry.expires_at_ms > now_ms)
        .collect();
    let dns_entries_pruned = total_dns - live_dns.len();

    Ok(HydratedNetState {
        state: LiveNetState {
            tcp_sockets: capsule.tcp_sockets,
            wg_peers: capsule.wg_peers,
            dns_entries: live_dns,
            ssrf_policy: capsule.ssrf_policy,
        },
        capsule_seq: capsule.capsule_seq,
        exported_at_ms: capsule.exported_at_ms,
        checksum: capsule.checksum,
        dns_entries_pruned,
    })
}

// ---------------------------------------------------------------------------
// Deterministic binary codec helpers
// ---------------------------------------------------------------------------

fn encode_ip(out: &mut Vec<u8>, ip: NetIpAddr) {
    match ip {
        NetIpAddr::V4(bytes) => {
            out.push(4);
            out.extend_from_slice(&bytes);
        }
        NetIpAddr::V6(bytes) => {
            out.push(6);
            out.extend_from_slice(&bytes);
        }
    }
}

fn encode_endpoint(out: &mut Vec<u8>, ep: NetEndpoint) {
    encode_ip(out, ep.ip);
    out.extend_from_slice(&ep.port.to_le_bytes());
}

struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], HotswapError> {
        let end = self.pos.checked_add(len).ok_or(HotswapError::Truncated)?;
        if end > self.buf.len() {
            return Err(HotswapError::Truncated);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, HotswapError> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_bool(&mut self) -> Result<bool, HotswapError> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(HotswapError::InvalidTag),
        }
    }

    fn read_u16(&mut self) -> Result<u16, HotswapError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, HotswapError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, HotswapError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_array_32(&mut self) -> Result<[u8; 32], HotswapError> {
        let b = self.read_bytes(32)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(b);
        Ok(out)
    }

    fn read_ip(&mut self) -> Result<NetIpAddr, HotswapError> {
        match self.read_u8()? {
            4 => {
                let b = self.read_bytes(4)?;
                Ok(NetIpAddr::V4([b[0], b[1], b[2], b[3]]))
            }
            6 => {
                let b = self.read_bytes(16)?;
                let mut out = [0u8; 16];
                out.copy_from_slice(b);
                Ok(NetIpAddr::V6(out))
            }
            _ => Err(HotswapError::InvalidTag),
        }
    }

    fn read_endpoint(&mut self) -> Result<NetEndpoint, HotswapError> {
        let ip = self.read_ip()?;
        let port = self.read_u16()?;
        Ok(NetEndpoint { ip, port })
    }
}

// ---------------------------------------------------------------------------
// Pure-integer FIPS 180-4 SHA-256 (zero external deps, +soft-float safe)
// ---------------------------------------------------------------------------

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

/// Computes the FIPS 180-4 SHA-256 digest of `data` using pure integer arithmetic.
pub fn sha256(data: &[u8]) -> [u8; SHA256_LEN] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut chunks = data.chunks_exact(64);
    for block in &mut chunks {
        sha256_compress(&mut h, block);
    }

    let rem = chunks.remainder();
    let mut tail = [0u8; 128];
    tail[..rem.len()].copy_from_slice(rem);
    tail[rem.len()] = 0x80;

    let total_tail_len = if rem.len() < 56 { 64 } else { 128 };
    tail[total_tail_len - 8..total_tail_len].copy_from_slice(&bit_len.to_be_bytes());

    sha256_compress(&mut h, &tail[..64]);
    if total_tail_len == 128 {
        sha256_compress(&mut h, &tail[64..128]);
    }

    let mut out = [0u8; SHA256_LEN];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha256_compress(h: &mut [u32; 8], block: &[u8]) {
    let mut w = [0u32; 64];
    for i in 0..16 {
        let j = i * 4;
        w[i] = u32::from_be_bytes([block[j], block[j + 1], block[j + 2], block[j + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ ((!e) & g);
        let temp1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
            .wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(maj);

        hh = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    h[0] = h[0].wrapping_add(a);
    h[1] = h[1].wrapping_add(b);
    h[2] = h[2].wrapping_add(c);
    h[3] = h[3].wrapping_add(d);
    h[4] = h[4].wrapping_add(e);
    h[5] = h[5].wrapping_add(f);
    h[6] = h[6].wrapping_add(g);
    h[7] = h[7].wrapping_add(hh);
}

/// Constant-time 32-byte digest comparison.
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;

    fn sample_tcp_socket(id: u64, alpn: SocketAlpn) -> PreservedTcpSocket {
        PreservedTcpSocket {
            socket_id: id,
            owner_pd: 42,
            local: NetEndpoint::new(NetIpAddr::V4([10, 0, 0, 15]), 51_420),
            remote: NetEndpoint::new(NetIpAddr::V4([93, 184, 216, 34]), 443),
            state: TcpConnState::Established,
            alpn,
            snd_nxt: 0x1020_3040,
            rcv_nxt: 0x9080_7060,
            cwnd: 65_535,
            ssthresh: 131_072,
            rcv_wnd: 262_144,
            unread_bytes: vec![0x48, 0x54, 0x54, 0x50, 0x2f, 0x32],
        }
    }

    fn sample_wg_peer(peer_id: u32) -> PreservedWgPeer {
        PreservedWgPeer {
            peer_id,
            session_key_epoch: 7,
            tx_key: WgKeyMaterial::from_bytes([0xAB; 32]),
            rx_key: WgKeyMaterial::from_bytes([0xCD; 32]),
            tx_nonce: 1_000_042,
            rx_nonce_max: 999_500,
            // Seen: 999_500 (bit 0), 999_498 (bit 2), 999_495 (bit 5).
            replay_bitmap: (1u64 << 0) | (1u64 << 2) | (1u64 << 5),
            endpoint: Some(NetEndpoint::new(NetIpAddr::V4([198, 51, 100, 77]), 51_820)),
        }
    }

    fn sample_ssrf_policy() -> PreservedSsrfPolicy {
        PreservedSsrfPolicy::fail_closed_with_rules(
            false,
            vec![
                SsrfAllowRule {
                    network: NetIpAddr::V4([93, 184, 216, 0]),
                    prefix_len: 24,
                    allowed_ports: vec![443, 8443],
                },
                SsrfAllowRule {
                    network: NetIpAddr::V6([
                        0x26, 0x06, 0x28, 0x00, 0x02, 0x20, 0x00, 0x01, 0, 0, 0, 0, 0, 0, 0, 0,
                    ]),
                    prefix_len: 64,
                    allowed_ports: vec![443],
                },
            ],
        )
    }

    fn sample_live_state() -> LiveNetState {
        LiveNetState {
            tcp_sockets: vec![
                sample_tcp_socket(101, SocketAlpn::H2),
                sample_tcp_socket(102, SocketAlpn::H3),
            ],
            wg_peers: vec![sample_wg_peer(1)],
            dns_entries: vec![
                PreservedDnsEntry {
                    hostname: String::from("example.com"),
                    protocol: DnsUpstreamProto::DoH,
                    addresses: vec![NetIpAddr::V4([93, 184, 216, 34])],
                    is_negative: false,
                    expires_at_ms: 50_000,
                },
                PreservedDnsEntry {
                    hostname: String::from("stale.example.net"),
                    protocol: DnsUpstreamProto::DoQ,
                    addresses: vec![NetIpAddr::V4([203, 0, 113, 9])],
                    is_negative: false,
                    expires_at_ms: 10_000,
                },
            ],
            ssrf_policy: sample_ssrf_policy(),
        }
    }

    #[test]
    fn sha256_matches_fips_180_4_vector() {
        let digest = sha256(b"abc");
        assert_eq!(
            digest,
            [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d,
                0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10,
                0xff, 0x61, 0xf2, 0x00, 0x15, 0xad,
            ]
        );
    }

    #[test]
    fn tcp_sequence_window_and_unread_buffer_preserved_across_hotswap() {
        let state = sample_live_state();
        let (capsule, wire) = export_net_state(&state, 1, 5_000).expect("export");
        assert!(capsule.verify_integrity());

        let hydrated = hydrate_net_state(&wire, 5_100, &[]).expect("hydrate");
        assert_eq!(hydrated.capsule_seq, 1);
        assert_eq!(hydrated.state.tcp_sockets.len(), 2);

        let s0 = &hydrated.state.tcp_sockets[0];
        assert_eq!(s0.socket_id, 101);
        assert_eq!(s0.owner_pd, 42);
        assert_eq!(s0.local, NetEndpoint::new(NetIpAddr::V4([10, 0, 0, 15]), 51_420));
        assert_eq!(s0.remote, NetEndpoint::new(NetIpAddr::V4([93, 184, 216, 34]), 443));
        assert_eq!(s0.snd_nxt, 0x1020_3040);
        assert_eq!(s0.rcv_nxt, 0x9080_7060);
        assert_eq!(s0.cwnd, 65_535);
        assert_eq!(s0.ssthresh, 131_072);
        assert_eq!(s0.rcv_wnd, 262_144);
        assert_eq!(s0.unread_bytes, b"HTTP/2");
        assert_eq!(s0.alpn, SocketAlpn::H2);
        assert_eq!(hydrated.state.tcp_sockets[1].alpn, SocketAlpn::H3);
    }

    #[test]
    fn wireguard_monotonic_nonce_and_replay_window_preserved() {
        let state = sample_live_state();
        let floor = WgNonceFloor::from_peer(&state.wg_peers[0]);
        let (_capsule, wire) = export_net_state(&state, 2, 6_000).expect("export");

        let mut hydrated = hydrate_net_state(&wire, 6_050, &[floor]).expect("hydrate");
        let peer = &mut hydrated.state.wg_peers[0];
        assert_eq!(peer.peer_id, 1);
        assert_eq!(peer.session_key_epoch, 7);
        assert_eq!(peer.tx_nonce, 1_000_042);
        assert_eq!(peer.rx_nonce_max, 999_500);

        // Already-seen nonces in the preserved 64-bit replay bitmap MUST be rejected.
        assert!(matches!(
            peer.check_and_accept_rx_nonce(999_500),
            Err(HotswapError::WgReplayRejected { nonce: 999_500, .. })
        ));
        assert!(matches!(
            peer.check_and_accept_rx_nonce(999_498),
            Err(HotswapError::WgReplayRejected { nonce: 999_498, .. })
        ));
        // Too-old nonce outside 64-bit window MUST be rejected.
        assert!(matches!(
            peer.check_and_accept_rx_nonce(999_400),
            Err(HotswapError::WgReplayRejected { nonce: 999_400, .. })
        ));
        // Unseen out-of-order nonce within window MUST be accepted once, then rejected on replay.
        assert_eq!(peer.check_and_accept_rx_nonce(999_499), Ok(()));
        assert!(matches!(
            peer.check_and_accept_rx_nonce(999_499),
            Err(HotswapError::WgReplayRejected { nonce: 999_499, .. })
        ));
        // Newer RX nonce advances rx_nonce_max monotonically.
        assert_eq!(peer.check_and_accept_rx_nonce(999_505), Ok(()));
        assert_eq!(peer.rx_nonce_max, 999_505);
        // TX nonce continues monotonically without reuse.
        assert_eq!(peer.next_tx_nonce(), Some(1_000_042));
        assert_eq!(peer.next_tx_nonce(), Some(1_000_043));
    }

    #[test]
    fn wireguard_nonce_and_epoch_regression_refused_on_hydrate() {
        let state = sample_live_state();
        let (_capsule, wire) = export_net_state(&state, 3, 7_000).expect("export");

        // TX nonce regressed below recorded floor -> refused.
        let tx_higher_floor = WgNonceFloor {
            peer_id: 1,
            min_session_epoch: 7,
            min_tx_nonce: 1_000_043,
            min_rx_nonce_max: 999_500,
        };
        assert_eq!(
            hydrate_net_state(&wire, 7_050, &[tx_higher_floor]),
            Err(HotswapError::WgNonceRegression {
                peer_id: 1,
                direction: NonceDirection::Tx,
                preserved_nonce: 1_000_042,
                floor_nonce: 1_000_043,
            })
        );

        // RX nonce regressed below recorded floor -> refused.
        let rx_higher_floor = WgNonceFloor {
            peer_id: 1,
            min_session_epoch: 7,
            min_tx_nonce: 1_000_042,
            min_rx_nonce_max: 999_501,
        };
        assert_eq!(
            hydrate_net_state(&wire, 7_050, &[rx_higher_floor]),
            Err(HotswapError::WgNonceRegression {
                peer_id: 1,
                direction: NonceDirection::Rx,
                preserved_nonce: 999_500,
                floor_nonce: 999_501,
            })
        );

        // Session key epoch regressed -> refused.
        let epoch_higher_floor = WgNonceFloor {
            peer_id: 1,
            min_session_epoch: 8,
            min_tx_nonce: 0,
            min_rx_nonce_max: 0,
        };
        assert_eq!(
            hydrate_net_state(&wire, 7_050, &[epoch_higher_floor]),
            Err(HotswapError::WgEpochRegression {
                peer_id: 1,
                preserved_epoch: 7,
                floor_epoch: 8,
            })
        );
    }

    #[test]
    fn expired_dns_entries_pruned_on_hydrate() {
        let state = sample_live_state();
        let (_capsule, wire) = export_net_state(&state, 4, 8_000).expect("export");

        // At t = 10_000 ms, "stale.example.net" (expires_at_ms = 10_000) is expired and pruned,
        // while "example.com" (expires_at_ms = 50_000) survives.
        let hydrated = hydrate_net_state(&wire, 10_000, &[]).expect("hydrate");
        assert_eq!(hydrated.dns_entries_pruned, 1);
        assert_eq!(hydrated.state.dns_entries.len(), 1);
        assert_eq!(hydrated.state.dns_entries[0].hostname, "example.com");
        assert_eq!(hydrated.state.dns_entries[0].protocol, DnsUpstreamProto::DoH);

        // At t = 60_000 ms, both entries are expired and pruned.
        let hydrated_all_expired = hydrate_net_state(&wire, 60_000, &[]).expect("hydrate");
        assert_eq!(hydrated_all_expired.dns_entries_pruned, 2);
        assert!(hydrated_all_expired.state.dns_entries.is_empty());
    }

    #[test]
    fn collar_ssrf_policy_preserved_and_fail_closed_enforced() {
        let state = sample_live_state();
        let (_capsule, wire) = export_net_state(&state, 5, 9_000).expect("export");

        let hydrated = hydrate_net_state(&wire, 9_100, &[]).expect("hydrate");
        let policy = &hydrated.state.ssrf_policy;
        assert!(policy.fail_closed);

        // Allowlisted CIDR + port passes.
        assert!(policy.is_egress_allowed(NetEndpoint::new(NetIpAddr::V4([93, 184, 216, 34]), 443)));
        // Non-allowlisted port on allowlisted CIDR is denied (fail-closed).
        assert!(!policy.is_egress_allowed(NetEndpoint::new(NetIpAddr::V4([93, 184, 216, 34]), 80)));
        // Loopback, RFC1918, and cloud metadata are denied.
        assert!(!policy.is_egress_allowed(NetEndpoint::new(NetIpAddr::V4([127, 0, 0, 1]), 443)));
        assert!(!policy.is_egress_allowed(NetEndpoint::new(NetIpAddr::V4([169, 254, 169, 254]), 80)));
        assert!(!policy.is_egress_allowed(NetEndpoint::new(
            NetIpAddr::V6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 169, 254, 169, 254]),
            80
        )));

        // Exporting a fail-open policy MUST be refused.
        let mut bad_state = sample_live_state();
        bad_state.ssrf_policy.fail_closed = false;
        assert_eq!(
            export_net_state(&bad_state, 6, 9_200),
            Err(HotswapError::SsrfFailOpenForbidden)
        );
    }

    #[test]
    fn tampered_capsule_checksum_refused() {
        let state = sample_live_state();
        let (_capsule, mut wire) = export_net_state(&state, 7, 10_000).expect("export");

        // Flip a single bit in the payload body.
        wire[32] ^= 0x01;
        assert_eq!(
            hydrate_net_state(&wire, 10_100, &[]),
            Err(HotswapError::ChecksumMismatch)
        );

        // Flip a single bit in the trailing SHA-256 digest.
        let (_capsule2, mut wire2) = export_net_state(&state, 7, 10_000).expect("export");
        let last = wire2.len() - 1;
        wire2[last] ^= 0x80;
        assert_eq!(
            hydrate_net_state(&wire2, 10_100, &[]),
            Err(HotswapError::ChecksumMismatch)
        );
    }

    #[test]
    fn wireguard_debug_redacts_session_keys_zero_plaintext() {
        let mut peer = sample_wg_peer(9);
        peer.tx_key = WgKeyMaterial::from_bytes([
            0xde, 0xad, 0xbe, 0xef, 0x13, 0x37, 0xca, 0xfe, 0x41, 0x42, 0x43, 0x44, 0x55, 0x66,
            0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02, 0x03, 0x04, 0x05,
            0x06, 0x07, 0x08, 0x09,
        ]);
        let peer_dbg = format!("{:?}", peer);
        assert!(peer_dbg.contains("REDACTED"));
        assert!(!peer_dbg.contains("222")); // 0xde decimal
        assert!(!peer_dbg.contains("dead"));
        assert!(!peer_dbg.contains("173")); // 0xad decimal
        assert!(!peer_dbg.contains("205")); // 0xcd decimal (rx_key)

        // Formatting the entire capsule must also leak zero key bytes.
        let mut state = sample_live_state();
        state.wg_peers = vec![peer];
        let (capsule, _wire) = export_net_state(&state, 8, 11_000).expect("export");
        let cap_dbg = format!("{:?}", capsule);
        assert!(cap_dbg.contains("WgKeyMaterial([REDACTED])"));
        assert!(!cap_dbg.contains("222"));
        assert!(!cap_dbg.contains("205"));
    }

    #[test]
    fn zero_wg_key_and_duplicate_ids_rejected() {
        let mut state = sample_live_state();
        state.wg_peers[0].tx_key = WgKeyMaterial::from_bytes([0u8; 32]);
        assert_eq!(
            export_net_state(&state, 9, 12_000),
            Err(HotswapError::ZeroWgKey(1))
        );

        let mut dup_sock_state = sample_live_state();
        dup_sock_state.tcp_sockets[1].socket_id = 101;
        assert_eq!(
            export_net_state(&dup_sock_state, 10, 12_000),
            Err(HotswapError::DuplicateSocketId(101))
        );
    }

    #[test]
    fn rekeyed_higher_epoch_permits_fresh_nonce_counter() {
        let mut state = sample_live_state();
        // Peer rekeyed to epoch 8 with fresh nonces starting at 0.
        state.wg_peers[0].session_key_epoch = 8;
        state.wg_peers[0].tx_nonce = 0;
        state.wg_peers[0].rx_nonce_max = 0;
        state.wg_peers[0].replay_bitmap = 0;

        let (_capsule, wire) = export_net_state(&state, 11, 13_000).expect("export");
        let prev_epoch_floor = WgNonceFloor {
            peer_id: 1,
            min_session_epoch: 7,
            min_tx_nonce: 1_000_042,
            min_rx_nonce_max: 999_500,
        };
        let hydrated = hydrate_net_state(&wire, 13_100, &[prev_epoch_floor]).expect("rekey ok");
        assert_eq!(hydrated.state.wg_peers[0].session_key_epoch, 8);
        assert_eq!(hydrated.state.wg_peers[0].tx_nonce, 0);
    }
}
