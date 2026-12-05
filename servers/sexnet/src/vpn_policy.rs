// SPDX-License-Identifier: GPL-3.0-only
//! VPN split-tunnel routing policy, strict kill-switch, and DNS leak guard for `sexnet`.
//!
//! `#![no_std]`, zero-heap, integer-only (no allocations, no floating-point):
//! - Supports [`TunnelMode::Disabled`], [`TunnelMode::FullTunnel`],
//!   [`TunnelMode::SplitExcludeLan`], and [`TunnelMode::SplitAppBypass`].
//! - Built-in RFC 1918 (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`),
//!   IPv6 ULA (`fc00::/7`), link-local (`169.254.0.0/16`, `fe80::/10`), and
//!   loopback (`127.0.0.0/8`, `::1`) CIDR detection plus bounded custom bypass
//!   CIDRs (`MAX_BYPASS_CIDRS = 16`) and per-app bypass list (`MAX_BYPASS_APPS = 32`).
//! - **Strict kill-switch** ([`KillSwitch::Strict`]): drops all non-tunnel
//!   traffic whenever the tunnel is not [`TunnelState::Up`], allowing only the
//!   configured VPN endpoint handshake IP (and optional port).
//! - **DNS leak guard**: refuses non-tunnel DNS egress on port 53 (UDP/TCP) and
//!   port 853 (DoT) whenever the tunnel is active.

/// Maximum number of per-app split-tunnel bypass entries.
pub const MAX_BYPASS_APPS: usize = 32;
/// Maximum number of custom CIDR split-tunnel bypass entries.
pub const MAX_BYPASS_CIDRS: usize = 16;
/// Standard cleartext DNS port (UDP/TCP).
pub const DNS_PORT_STANDARD: u16 = 53;
/// DNS-over-TLS (DoT) port.
pub const DNS_PORT_DOT: u16 = 853;

/// Application / process-domain identifier used for per-app split tunneling.
pub type AppId = u32;

/// IPv4 or IPv6 address (zero-heap, `Copy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl IpAddr {
    /// Constructs an IPv4 address from 4 octets.
    pub const fn v4(a: u8, b: u8, c: u8, d: u8) -> Self {
        Self::V4([a, b, c, d])
    }

    /// Constructs an IPv6 address from 16 octets.
    pub const fn v6(octets: [u8; 16]) -> Self {
        Self::V6(octets)
    }

    /// Returns `true` for IPv4 loopback (`127.0.0.0/8`) or IPv6 loopback (`::1`).
    pub const fn is_loopback(self) -> bool {
        match self {
            Self::V4(b) => b[0] == 127,
            Self::V6(b) => {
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

    /// Returns `true` for IPv4 link-local (`169.254.0.0/16`) or IPv6 link-local (`fe80::/10`).
    pub const fn is_link_local(self) -> bool {
        match self {
            Self::V4(b) => b[0] == 169 && b[1] == 254,
            Self::V6(b) => b[0] == 0xfe && (b[1] & 0xc0) == 0x80,
        }
    }

    /// Returns `true` for RFC 1918 private IPv4 ranges:
    /// `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`.
    pub const fn is_rfc1918(self) -> bool {
        match self {
            Self::V4(b) => {
                b[0] == 10
                    || (b[0] == 172 && (b[1] & 0xf0) == 16)
                    || (b[0] == 192 && b[1] == 168)
            }
            Self::V6(_) => false,
        }
    }

    /// Returns `true` for IPv6 Unique Local Addresses (`fc00::/7`).
    pub const fn is_ula_v6(self) -> bool {
        match self {
            Self::V4(_) => false,
            Self::V6(b) => (b[0] & 0xfe) == 0xfc,
        }
    }

    /// Returns `true` if the address is RFC 1918, IPv6 ULA, link-local, or loopback.
    pub const fn is_lan_or_local(self) -> bool {
        self.is_rfc1918() || self.is_ula_v6() || self.is_link_local() || self.is_loopback()
    }
}

/// IPv4 or IPv6 CIDR prefix block (zero-heap, `Copy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cidr {
    network: IpAddr,
    prefix_len: u8,
}

impl Cidr {
    /// Creates an IPv4 CIDR block. Returns `Err(PolicyConfigError::InvalidPrefixLen)` if `prefix_len > 32`.
    pub const fn new_v4(network: [u8; 4], prefix_len: u8) -> Result<Self, PolicyConfigError> {
        if prefix_len > 32 {
            return Err(PolicyConfigError::InvalidPrefixLen);
        }
        Ok(Self {
            network: IpAddr::V4(network),
            prefix_len,
        })
    }

    /// Creates an IPv6 CIDR block. Returns `Err(PolicyConfigError::InvalidPrefixLen)` if `prefix_len > 128`.
    pub const fn new_v6(network: [u8; 16], prefix_len: u8) -> Result<Self, PolicyConfigError> {
        if prefix_len > 128 {
            return Err(PolicyConfigError::InvalidPrefixLen);
        }
        Ok(Self {
            network: IpAddr::V6(network),
            prefix_len,
        })
    }

    /// Returns the base network address.
    pub const fn network(self) -> IpAddr {
        self.network
    }

    /// Returns the CIDR prefix length in bits.
    pub const fn prefix_len(self) -> u8 {
        self.prefix_len
    }

    /// Returns `true` if `ip` belongs to this CIDR prefix.
    pub const fn contains(self, ip: IpAddr) -> bool {
        match (self.network, ip) {
            (IpAddr::V4(net), IpAddr::V4(addr)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask: u32 = if self.prefix_len >= 32 {
                    u32::MAX
                } else {
                    !0u32 << (32 - self.prefix_len)
                };
                (u32::from_be_bytes(net) & mask) == (u32::from_be_bytes(addr) & mask)
            }
            (IpAddr::V6(net), IpAddr::V6(addr)) => {
                if self.prefix_len == 0 {
                    return true;
                }
                let mask: u128 = if self.prefix_len >= 128 {
                    u128::MAX
                } else {
                    !0u128 << (128 - self.prefix_len)
                };
                (u128::from_be_bytes(net) & mask) == (u128::from_be_bytes(addr) & mask)
            }
            _ => false,
        }
    }
}

/// Configured VPN routing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelMode {
    /// VPN routing disabled; all traffic flows directly.
    Disabled,
    /// All traffic is forced through the VPN tunnel.
    FullTunnel,
    /// RFC 1918 / link-local / loopback / ULA (and custom bypass CIDRs) bypass the tunnel.
    SplitExcludeLan,
    /// Explicitly listed apps (and custom bypass CIDRs) bypass the tunnel; all else uses the tunnel.
    SplitAppBypass,
}

/// Kill-switch behavior when the VPN tunnel is not up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KillSwitch {
    /// Fail-open: allow direct egress if the tunnel drops.
    Off,
    /// Fail-closed: drop all non-tunnel traffic when the tunnel is down, except
    /// the configured VPN endpoint handshake IP.
    Strict,
}

/// Operational state of the VPN tunnel interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelState {
    Down,
    Connecting,
    Up,
}

/// Transport protocol of an outbound flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportProto {
    Tcp,
    Udp,
    Other,
}

/// VPN server handshake endpoint exempt from [`KillSwitch::Strict`] when reconnecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VpnEndpoint {
    pub ip: IpAddr,
    /// Optional handshake port (e.g. WireGuard 51820). `None` allows any port to `ip`.
    pub port: Option<u16>,
}

/// Outbound flow metadata evaluated by [`VpnPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlowMeta {
    pub dst_ip: IpAddr,
    pub dst_port: u16,
    pub proto: TransportProto,
    pub app_id: Option<AppId>,
}

/// Reason a flow was routed directly or through the tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteReason {
    VpnDisabled,
    FullTunnel,
    DefaultTunnel,
    LanExcluded,
    CidrBypass,
    AppBypass,
    VpnHandshake,
    TunnelDownFailOpen,
}

/// Reason an outbound packet or flow was dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropReason {
    /// Blocked by [`KillSwitch::Strict`] because the tunnel is not up.
    KillSwitchActive,
    /// Blocked by the DNS leak guard (non-tunnel port 53/853 while tunnel is active).
    DnsLeakBlocked,
}

/// Routing / enforcement decision produced by [`VpnPolicy::evaluate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    Tunnel(RouteReason),
    Direct(RouteReason),
    Drop(DropReason),
}

/// Configuration errors returned by [`VpnPolicy`] mutators.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyConfigError {
    BypassAppListFull,
    BypassCidrListFull,
    InvalidPrefixLen,
}

/// Cumulative counters recorded by [`VpnPolicy`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PolicyStats {
    pub routed_tunnel: u64,
    pub routed_direct: u64,
    pub dropped_kill_switch: u64,
    pub dropped_dns_leak: u64,
}

/// Returns `true` if `port` is a guarded DNS port (53 or 853).
#[inline]
pub const fn is_dns_port(port: u16) -> bool {
    port == DNS_PORT_STANDARD || port == DNS_PORT_DOT
}

/// Zero-heap VPN split-tunnel, strict kill-switch, and DNS leak guard policy engine.
#[derive(Clone, Copy, Debug)]
pub struct VpnPolicy {
    mode: TunnelMode,
    kill_switch: KillSwitch,
    tunnel_state: TunnelState,
    dns_leak_guard: bool,
    vpn_endpoint: Option<VpnEndpoint>,
    bypass_apps: [AppId; MAX_BYPASS_APPS],
    bypass_app_count: usize,
    bypass_cidrs: [Option<Cidr>; MAX_BYPASS_CIDRS],
    bypass_cidr_count: usize,
    stats: PolicyStats,
}

impl Default for VpnPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl VpnPolicy {
    /// Creates a new zero-heap [`VpnPolicy`] with VPN disabled, kill-switch off,
    /// tunnel down, and DNS leak guard enabled by default.
    pub const fn new() -> Self {
        Self {
            mode: TunnelMode::Disabled,
            kill_switch: KillSwitch::Off,
            tunnel_state: TunnelState::Down,
            dns_leak_guard: true,
            vpn_endpoint: None,
            bypass_apps: [0; MAX_BYPASS_APPS],
            bypass_app_count: 0,
            bypass_cidrs: [None; MAX_BYPASS_CIDRS],
            bypass_cidr_count: 0,
            stats: PolicyStats {
                routed_tunnel: 0,
                routed_direct: 0,
                dropped_kill_switch: 0,
                dropped_dns_leak: 0,
            },
        }
    }

    pub const fn mode(&self) -> TunnelMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: TunnelMode) {
        self.mode = mode;
    }

    pub const fn kill_switch(&self) -> KillSwitch {
        self.kill_switch
    }

    pub fn set_kill_switch(&mut self, kill_switch: KillSwitch) {
        self.kill_switch = kill_switch;
    }

    pub const fn tunnel_state(&self) -> TunnelState {
        self.tunnel_state
    }

    pub fn set_tunnel_state(&mut self, tunnel_state: TunnelState) {
        self.tunnel_state = tunnel_state;
    }

    pub const fn dns_leak_guard(&self) -> bool {
        self.dns_leak_guard
    }

    pub fn set_dns_leak_guard(&mut self, enabled: bool) {
        self.dns_leak_guard = enabled;
    }

    pub const fn vpn_endpoint(&self) -> Option<VpnEndpoint> {
        self.vpn_endpoint
    }

    pub fn set_vpn_endpoint(&mut self, endpoint: Option<VpnEndpoint>) {
        self.vpn_endpoint = endpoint;
    }

    pub const fn stats(&self) -> PolicyStats {
        self.stats
    }

    /// Adds an [`AppId`] to the split-tunnel bypass list (idempotent).
    pub fn add_bypass_app(&mut self, app_id: AppId) -> Result<(), PolicyConfigError> {
        if self.has_bypass_app(app_id) {
            return Ok(());
        }
        if self.bypass_app_count >= MAX_BYPASS_APPS {
            return Err(PolicyConfigError::BypassAppListFull);
        }
        self.bypass_apps[self.bypass_app_count] = app_id;
        self.bypass_app_count += 1;
        Ok(())
    }

    /// Removes an [`AppId`] from the split-tunnel bypass list. Returns `true` if present.
    pub fn remove_bypass_app(&mut self, app_id: AppId) -> bool {
        let mut i = 0;
        while i < self.bypass_app_count {
            if self.bypass_apps[i] == app_id {
                self.bypass_app_count -= 1;
                self.bypass_apps[i] = self.bypass_apps[self.bypass_app_count];
                self.bypass_apps[self.bypass_app_count] = 0;
                return true;
            }
            i += 1;
        }
        false
    }

    /// Returns `true` if `app_id` is in the split-tunnel bypass list.
    pub fn has_bypass_app(&self, app_id: AppId) -> bool {
        let mut i = 0;
        while i < self.bypass_app_count {
            if self.bypass_apps[i] == app_id {
                return true;
            }
            i += 1;
        }
        false
    }

    /// Adds a custom [`Cidr`] to the split-tunnel bypass list (idempotent).
    pub fn add_bypass_cidr(&mut self, cidr: Cidr) -> Result<(), PolicyConfigError> {
        let mut i = 0;
        while i < self.bypass_cidr_count {
            if self.bypass_cidrs[i] == Some(cidr) {
                return Ok(());
            }
            i += 1;
        }
        if self.bypass_cidr_count >= MAX_BYPASS_CIDRS {
            return Err(PolicyConfigError::BypassCidrListFull);
        }
        self.bypass_cidrs[self.bypass_cidr_count] = Some(cidr);
        self.bypass_cidr_count += 1;
        Ok(())
    }

    /// Removes a custom [`Cidr`] from the split-tunnel bypass list. Returns `true` if present.
    pub fn remove_bypass_cidr(&mut self, cidr: Cidr) -> bool {
        let mut i = 0;
        while i < self.bypass_cidr_count {
            if self.bypass_cidrs[i] == Some(cidr) {
                self.bypass_cidr_count -= 1;
                self.bypass_cidrs[i] = self.bypass_cidrs[self.bypass_cidr_count];
                self.bypass_cidrs[self.bypass_cidr_count] = None;
                return true;
            }
            i += 1;
        }
        false
    }

    /// Returns `true` if `ip` matches any configured custom bypass CIDR.
    pub fn matches_bypass_cidr(&self, ip: IpAddr) -> bool {
        let mut i = 0;
        while i < self.bypass_cidr_count {
            if let Some(cidr) = self.bypass_cidrs[i] {
                if cidr.contains(ip) {
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    /// Returns `true` if `(dst_ip, dst_port)` matches the configured VPN endpoint handshake.
    pub fn is_vpn_handshake(&self, dst_ip: IpAddr, dst_port: u16) -> bool {
        match self.vpn_endpoint {
            Some(ep) if ep.ip == dst_ip => match ep.port {
                Some(port) => port == dst_port,
                None => true,
            },
            _ => false,
        }
    }

    /// Evaluates routing and enforcement policy for an outbound flow without
    /// mutating statistics.
    pub fn evaluate_readonly(&self, flow: &FlowMeta) -> PolicyDecision {
        if self.mode == TunnelMode::Disabled {
            return PolicyDecision::Direct(RouteReason::VpnDisabled);
        }

        // Tunnel is not up: enforce kill-switch or fail open.
        if self.tunnel_state != TunnelState::Up {
            return match self.kill_switch {
                KillSwitch::Strict => {
                    if self.is_vpn_handshake(flow.dst_ip, flow.dst_port) {
                        PolicyDecision::Direct(RouteReason::VpnHandshake)
                    } else {
                        PolicyDecision::Drop(DropReason::KillSwitchActive)
                    }
                }
                KillSwitch::Off => PolicyDecision::Direct(RouteReason::TunnelDownFailOpen),
            };
        }

        // Tunnel is up: apply mode routing + DNS leak guard on any non-tunnel route.
        let candidate = match self.mode {
            TunnelMode::Disabled => PolicyDecision::Direct(RouteReason::VpnDisabled),
            TunnelMode::FullTunnel => PolicyDecision::Tunnel(RouteReason::FullTunnel),
            TunnelMode::SplitExcludeLan => {
                if flow.dst_ip.is_lan_or_local() {
                    PolicyDecision::Direct(RouteReason::LanExcluded)
                } else if self.matches_bypass_cidr(flow.dst_ip) {
                    PolicyDecision::Direct(RouteReason::CidrBypass)
                } else {
                    PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
                }
            }
            TunnelMode::SplitAppBypass => {
                if flow.app_id.map_or(false, |id| self.has_bypass_app(id)) {
                    PolicyDecision::Direct(RouteReason::AppBypass)
                } else if self.matches_bypass_cidr(flow.dst_ip) {
                    PolicyDecision::Direct(RouteReason::CidrBypass)
                } else {
                    PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
                }
            }
        };

        // DNS leak guard: refuse non-tunnel port-53/853 DNS when tunnel is active.
        if self.dns_leak_guard
            && is_dns_port(flow.dst_port)
            && matches!(candidate, PolicyDecision::Direct(_))
        {
            return PolicyDecision::Drop(DropReason::DnsLeakBlocked);
        }

        candidate
    }

    /// Evaluates routing and enforcement policy for an outbound flow and updates
    /// [`PolicyStats`].
    pub fn evaluate(&mut self, flow: &FlowMeta) -> PolicyDecision {
        let decision = self.evaluate_readonly(flow);
        match decision {
            PolicyDecision::Tunnel(_) => {
                self.stats.routed_tunnel = self.stats.routed_tunnel.saturating_add(1);
            }
            PolicyDecision::Direct(_) => {
                self.stats.routed_direct = self.stats.routed_direct.saturating_add(1);
            }
            PolicyDecision::Drop(DropReason::KillSwitchActive) => {
                self.stats.dropped_kill_switch = self.stats.dropped_kill_switch.saturating_add(1);
            }
            PolicyDecision::Drop(DropReason::DnsLeakBlocked) => {
                self.stats.dropped_dns_leak = self.stats.dropped_dns_leak.saturating_add(1);
            }
        }
        decision
    }

    /// Interface-level egress guard: validates a packet about to leave either the
    /// tunnel interface (`on_tunnel_iface == true`) or a physical non-tunnel
    /// interface (`on_tunnel_iface == false`).
    ///
    /// Enforces:
    /// - [`KillSwitch::Strict`] on non-tunnel egress when the tunnel is not up
    ///   (exempting the VPN endpoint handshake IP).
    /// - DNS leak guard on non-tunnel port-53/853 packets when the tunnel is active.
    pub fn check_egress(&mut self, flow: &FlowMeta, on_tunnel_iface: bool) -> Result<(), DropReason> {
        if self.mode == TunnelMode::Disabled || on_tunnel_iface {
            return Ok(());
        }

        if self.tunnel_state != TunnelState::Up {
            if self.kill_switch == KillSwitch::Strict
                && !self.is_vpn_handshake(flow.dst_ip, flow.dst_port)
            {
                self.stats.dropped_kill_switch = self.stats.dropped_kill_switch.saturating_add(1);
                return Err(DropReason::KillSwitchActive);
            }
            return Ok(());
        }

        if self.dns_leak_guard && is_dns_port(flow.dst_port) {
            self.stats.dropped_dns_leak = self.stats.dropped_dns_leak.saturating_add(1);
            return Err(DropReason::DnsLeakBlocked);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(dst_ip: IpAddr, dst_port: u16, app_id: Option<AppId>) -> FlowMeta {
        FlowMeta {
            dst_ip,
            dst_port,
            proto: TransportProto::Udp,
            app_id,
        }
    }

    #[test]
    fn rfc1918_link_local_loopback_and_cidr_detection() {
        // RFC 1918 ranges
        assert!(IpAddr::v4(10, 0, 0, 1).is_rfc1918());
        assert!(IpAddr::v4(10, 255, 255, 254).is_rfc1918());
        assert!(IpAddr::v4(172, 16, 0, 1).is_rfc1918());
        assert!(IpAddr::v4(172, 31, 255, 254).is_rfc1918());
        assert!(!IpAddr::v4(172, 15, 255, 255).is_rfc1918());
        assert!(!IpAddr::v4(172, 32, 0, 1).is_rfc1918());
        assert!(IpAddr::v4(192, 168, 1, 1).is_rfc1918());
        assert!(!IpAddr::v4(192, 169, 1, 1).is_rfc1918());
        assert!(!IpAddr::v4(8, 8, 8, 8).is_rfc1918());

        // Link-local
        assert!(IpAddr::v4(169, 254, 10, 20).is_link_local());
        assert!(!IpAddr::v4(169, 253, 10, 20).is_link_local());
        let fe80 = IpAddr::v6([0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let febf = IpAddr::v6([0xfe, 0xbf, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        let fec0 = IpAddr::v6([0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(fe80.is_link_local());
        assert!(febf.is_link_local());
        assert!(!fec0.is_link_local());

        // Loopback
        assert!(IpAddr::v4(127, 0, 0, 1).is_loopback());
        assert!(IpAddr::v4(127, 255, 0, 42).is_loopback());
        let v6_lo = IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        assert!(v6_lo.is_loopback());
        assert!(!IpAddr::v6([0; 16]).is_loopback());

        // CIDR matching
        let c4 = Cidr::new_v4([198, 51, 100, 0], 24).unwrap();
        assert!(c4.contains(IpAddr::v4(198, 51, 100, 42)));
        assert!(!c4.contains(IpAddr::v4(198, 51, 101, 1)));
        assert_eq!(
            Cidr::new_v4([10, 0, 0, 0], 33),
            Err(PolicyConfigError::InvalidPrefixLen)
        );
        assert_eq!(
            Cidr::new_v6([0; 16], 129),
            Err(PolicyConfigError::InvalidPrefixLen)
        );
    }

    #[test]
    fn strict_kill_switch_drops_all_except_vpn_endpoint_handshake() {
        let mut policy = VpnPolicy::new();
        let vpn_ip = IpAddr::v4(203, 0, 113, 10);
        policy.set_mode(TunnelMode::FullTunnel);
        policy.set_kill_switch(KillSwitch::Strict);
        policy.set_tunnel_state(TunnelState::Down);
        policy.set_vpn_endpoint(Some(VpnEndpoint {
            ip: vpn_ip,
            port: Some(51820),
        }));

        // VPN handshake allowed.
        assert_eq!(
            policy.evaluate(&flow(vpn_ip, 51820, None)),
            PolicyDecision::Direct(RouteReason::VpnHandshake)
        );
        // Same IP on a different port is dropped when port is pinned.
        assert_eq!(
            policy.evaluate(&flow(vpn_ip, 443, None)),
            PolicyDecision::Drop(DropReason::KillSwitchActive)
        );
        // Public traffic, LAN traffic, and DNS are all dropped while tunnel is down.
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(1, 1, 1, 1), 443, None)),
            PolicyDecision::Drop(DropReason::KillSwitchActive)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(192, 168, 1, 1), 80, None)),
            PolicyDecision::Drop(DropReason::KillSwitchActive)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(1, 1, 1, 1), 53, None)),
            PolicyDecision::Drop(DropReason::KillSwitchActive)
        );
        assert_eq!(policy.stats().dropped_kill_switch, 4);
    }

    #[test]
    fn split_exclude_lan_and_split_app_bypass_modes() {
        let mut policy = VpnPolicy::new();
        policy.set_tunnel_state(TunnelState::Up);
        policy.set_mode(TunnelMode::SplitExcludeLan);

        // LAN, link-local, loopback bypass tunnel for non-DNS ports.
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(192, 168, 1, 50), 443, None)),
            PolicyDecision::Direct(RouteReason::LanExcluded)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(169, 254, 1, 2), 8080, None)),
            PolicyDecision::Direct(RouteReason::LanExcluded)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(127, 0, 0, 1), 3000, None)),
            PolicyDecision::Direct(RouteReason::LanExcluded)
        );
        // Public internet goes through tunnel.
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(93, 184, 216, 34), 443, None)),
            PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
        );

        // Switch to per-app bypass.
        policy.set_mode(TunnelMode::SplitAppBypass);
        policy.add_bypass_app(42).unwrap();
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(93, 184, 216, 34), 443, Some(42))),
            PolicyDecision::Direct(RouteReason::AppBypass)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(93, 184, 216, 34), 443, Some(99))),
            PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
        );
        assert!(policy.remove_bypass_app(42));
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(93, 184, 216, 34), 443, Some(42))),
            PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
        );
    }

    #[test]
    fn dns_leak_guard_refuses_non_tunnel_port_53_and_853_when_tunnel_active() {
        let mut policy = VpnPolicy::new();
        policy.set_tunnel_state(TunnelState::Up);
        policy.set_dns_leak_guard(true);

        // Under SplitExcludeLan: local router DNS on port 53 and 853 must be blocked!
        policy.set_mode(TunnelMode::SplitExcludeLan);
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(192, 168, 1, 1), 53, None)),
            PolicyDecision::Drop(DropReason::DnsLeakBlocked)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(10, 0, 0, 1), 853, None)),
            PolicyDecision::Drop(DropReason::DnsLeakBlocked)
        );
        // Public DNS routes through tunnel (not a leak).
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(1, 1, 1, 1), 53, None)),
            PolicyDecision::Tunnel(RouteReason::DefaultTunnel)
        );

        // Under SplitAppBypass: bypassed app cannot leak DNS on 53 or 853.
        policy.set_mode(TunnelMode::SplitAppBypass);
        policy.add_bypass_app(7).unwrap();
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(8, 8, 8, 8), 53, Some(7))),
            PolicyDecision::Drop(DropReason::DnsLeakBlocked)
        );
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(8, 8, 8, 8), 853, Some(7))),
            PolicyDecision::Drop(DropReason::DnsLeakBlocked)
        );

        // Interface-level check_egress refuses non-tunnel DNS when tunnel is active,
        // while allowing DNS on the tunnel interface.
        let dns_pkt = flow(IpAddr::v4(1, 1, 1, 1), 53, None);
        assert_eq!(
            policy.check_egress(&dns_pkt, false),
            Err(DropReason::DnsLeakBlocked)
        );
        assert_eq!(policy.check_egress(&dns_pkt, true), Ok(()));
        assert_eq!(policy.stats().dropped_dns_leak, 5);
    }

    #[test]
    fn disabled_mode_and_fail_open_when_kill_switch_off() {
        let mut policy = VpnPolicy::new();
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(1, 1, 1, 1), 53, None)),
            PolicyDecision::Direct(RouteReason::VpnDisabled)
        );

        policy.set_mode(TunnelMode::FullTunnel);
        policy.set_kill_switch(KillSwitch::Off);
        policy.set_tunnel_state(TunnelState::Down);
        assert_eq!(
            policy.evaluate(&flow(IpAddr::v4(1, 1, 1, 1), 443, None)),
            PolicyDecision::Direct(RouteReason::TunnelDownFailOpen)
        );
    }
}
