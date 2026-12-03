// SPDX-License-Identifier: GPL-3.0-only
//! Declarative zero-trust app capability profile engine (`#![no_std]` + `alloc`).
//!
//! Enforces three isolated capability boundaries per application:
//! 1. **Filesystem path-jail rules** (`ReadOnly`, `ReadWrite`, `Deny`) with
//!    canonical `..` traversal normalization, component-boundary matching,
//!    and longest-prefix precedence (default-deny).
//! 2. **Network domain/port allowlists** supporting exact hostnames and
//!    single-prefix subdomain wildcards (`*.example.com`, which never matches
//!    the bare apex `example.com` or sibling suffixes like `evil-example.com`).
//! 3. **One-shot and time-bounded device leases** (`Camera`, `Microphone`,
//!    `Clipboard`, `ScreenCapture`, `UsbRaw`) with explicit expiry, single-use
//!    consumption, and immediate revocation.

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Filesystem access level granted by a path-jail rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsAccess {
    /// Explicitly block all reads and writes under this path prefix.
    Deny,
    /// Permit reads only; writes are denied.
    ReadOnly,
    /// Permit both reads and writes.
    ReadWrite,
}

impl FsAccess {
    /// Restriction rank used to break ties when two rules share an identical
    /// normalized path: higher rank is more restrictive (`Deny` > `ReadOnly` > `ReadWrite`).
    const fn restrictiveness(self) -> u8 {
        match self {
            Self::ReadWrite => 0,
            Self::ReadOnly => 1,
            Self::Deny => 2,
        }
    }
}

/// Requested filesystem operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsOp {
    Read,
    Write,
}

/// Reason a path failed canonicalization before rule matching.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathError {
    Empty,
    NotAbsolute,
    NullByte,
    TraversalEscape,
}

/// Outcome of evaluating a filesystem or network policy check.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessDecision {
    Allow,
    Deny(AccessDenyReason),
}

impl AccessDecision {
    pub const fn is_allowed(self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Detailed reason a zero-trust capability check returned `Deny`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AccessDenyReason {
    UnknownApp,
    InvalidPath(PathError),
    NoMatchingRule,
    ExplicitDeny,
    ReadOnlyPath,
    InvalidDomain,
    DomainNotAllowed,
    PortNotAllowed,
}

/// A single filesystem path-jail rule bound to a canonicalized absolute prefix.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FsRule {
    pub path: String,
    pub access: FsAccess,
}

impl FsRule {
    /// Construct a validated filesystem rule by canonicalizing `path`.
    pub fn new(path: &str, access: FsAccess) -> Result<Self, PathError> {
        let normalized = normalize_path(path)?;
        Ok(Self {
            path: normalized,
            access,
        })
    }
}

/// Allowed destination port specification for a network allowlist rule.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortSpec {
    /// Only one exact TCP/UDP port is allowed.
    Exact(u16),
    /// Inclusive port range `[start, end]`.
    Range { start: u16, end: u16 },
}

impl PortSpec {
    pub const fn matches(self, port: u16) -> bool {
        match self {
            Self::Exact(p) => port == p,
            Self::Range { start, end } => start <= end && port >= start && port <= end,
        }
    }
}

/// Domain pattern matcher for a network allowlist rule.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DomainPattern {
    /// Exact lowercase hostname (e.g. `api.example.com`).
    Exact(String),
    /// Subdomain wildcard `*.<suffix>` (e.g. `*.example.com`).
    /// Matches `a.example.com` and `a.b.example.com`, but NOT `example.com`.
    Wildcard(String),
}

impl DomainPattern {
    /// Parse a domain pattern (`example.com` or `*.example.com`).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.strip_suffix('.').unwrap_or(raw);
        if let Some(suffix) = trimmed.strip_prefix("*.") {
            let norm = normalize_domain(suffix)?;
            // Require at least two labels in wildcard suffix (reject `*.com` or `*`).
            if !norm.contains('.') {
                return None;
            }
            Some(Self::Wildcard(norm))
        } else {
            let norm = normalize_domain(trimmed)?;
            Some(Self::Exact(norm))
        }
    }

    /// Returns `true` if `normalized_domain` matches this pattern.
    pub fn matches_normalized(&self, normalized_domain: &str) -> bool {
        match self {
            Self::Exact(exact) => normalized_domain == exact.as_str(),
            Self::Wildcard(suffix) => {
                // Must have at least one subdomain label followed by '.' + suffix.
                if normalized_domain.len() <= suffix.len() + 1 {
                    return false;
                }
                if !normalized_domain.ends_with(suffix.as_str()) {
                    return false;
                }
                let boundary = normalized_domain.len() - suffix.len() - 1;
                normalized_domain.as_bytes()[boundary] == b'.'
            }
        }
    }
}

/// A single network domain/port allowlist entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NetRule {
    pub domain: DomainPattern,
    pub port: PortSpec,
}

impl NetRule {
    /// Create a network allowlist rule from a pattern (`api.example.com` or
    /// `*.example.com`) and exact port.
    pub fn exact_port(pattern: &str, port: u16) -> Option<Self> {
        if port == 0 {
            return None;
        }
        Some(Self {
            domain: DomainPattern::parse(pattern)?,
            port: PortSpec::Exact(port),
        })
    }

    /// Create a network allowlist rule from a pattern and inclusive port range.
    pub fn port_range(pattern: &str, start: u16, end: u16) -> Option<Self> {
        if start == 0 || start > end {
            return None;
        }
        Some(Self {
            domain: DomainPattern::parse(pattern)?,
            port: PortSpec::Range { start, end },
        })
    }
}

/// Sensitive hardware/session device classes gated by explicit Collar leases.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum DeviceKind {
    Camera = 1,
    Microphone = 2,
    Clipboard = 3,
    ScreenCapture = 4,
    UsbRaw = 5,
}

impl DeviceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Clipboard => "clipboard",
            Self::ScreenCapture => "screen_capture",
            Self::UsbRaw => "usb_raw",
        }
    }
}

/// Per-device lease policy declared in an `AppProfile`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DevicePolicy {
    pub device: DeviceKind,
    /// Maximum allowed lease TTL in seconds (must be > 0).
    pub max_ttl_secs: u64,
    /// When `true`, only one-shot leases may be issued for this device.
    pub require_one_shot: bool,
}

/// Active or historical device lease issued by `ProfileRegistry`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceLease {
    pub lease_id: u64,
    pub app_id: u32,
    pub device: DeviceKind,
    pub one_shot: bool,
    pub issued_at: u64,
    pub expires_at: u64,
    pub consumed: bool,
    pub revoked: bool,
}

impl DeviceLease {
    /// Returns `true` if the lease is currently usable at `now_secs`.
    pub const fn is_active(&self, now_secs: u64) -> bool {
        !self.revoked && !self.consumed && now_secs >= self.issued_at && now_secs < self.expires_at
    }
}

/// Error returned when granting or using a device lease fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeaseError {
    UnknownApp,
    DeviceNotPermitted,
    OneShotRequired,
    InvalidTtl,
    LeaseNotFound,
    WrongApp,
    WrongDevice,
    AlreadyConsumed,
    Revoked,
    Expired,
    SessionLocked,
}

/// Declarative zero-trust capability profile for one application.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AppProfile {
    pub app_id: u32,
    pub name: String,
    pub fs_rules: Vec<FsRule>,
    pub net_rules: Vec<NetRule>,
    pub device_policies: Vec<DevicePolicy>,
}

impl AppProfile {
    /// Create a zero-trust (default-deny everything) profile for `app_id`.
    pub fn new(app_id: u32, name: &str) -> Self {
        Self {
            app_id,
            name: String::from(name),
            fs_rules: Vec::new(),
            net_rules: Vec::new(),
            device_policies: Vec::new(),
        }
    }

    /// Add a validated filesystem path-jail rule.
    pub fn add_fs_rule(&mut self, path: &str, access: FsAccess) -> Result<&mut Self, PathError> {
        self.fs_rules.push(FsRule::new(path, access)?);
        Ok(self)
    }

    /// Add a network domain/port allowlist rule.
    pub fn add_net_rule(&mut self, rule: NetRule) -> &mut Self {
        self.net_rules.push(rule);
        self
    }

    /// Permit an application to request leases for `device` up to `max_ttl_secs`.
    pub fn allow_device(
        &mut self,
        device: DeviceKind,
        max_ttl_secs: u64,
        require_one_shot: bool,
    ) -> &mut Self {
        if let Some(existing) = self.device_policies.iter_mut().find(|p| p.device == device) {
            existing.max_ttl_secs = max_ttl_secs;
            existing.require_one_shot = require_one_shot;
        } else {
            self.device_policies.push(DevicePolicy {
                device,
                max_ttl_secs,
                require_one_shot,
            });
        }
        self
    }

    /// Evaluate a filesystem access request against this profile's path-jail rules.
    ///
    /// Canonicalizes `raw_path` (rejecting relative paths, NUL bytes, and root
    /// traversal escapes), then applies component-boundary longest-prefix
    /// matching. Ties break in favor of the most restrictive rule.
    pub fn check_fs(&self, raw_path: &str, op: FsOp) -> AccessDecision {
        let normalized = match normalize_path(raw_path) {
            Ok(p) => p,
            Err(err) => return AccessDecision::Deny(AccessDenyReason::InvalidPath(err)),
        };

        let mut best: Option<(usize, FsAccess)> = None;
        for rule in &self.fs_rules {
            if path_matches_prefix(&normalized, &rule.path) {
                let len = rule.path.len();
                match best {
                    None => best = Some((len, rule.access)),
                    Some((best_len, best_access)) => {
                        if len > best_len
                            || (len == best_len
                                && rule.access.restrictiveness() > best_access.restrictiveness())
                        {
                            best = Some((len, rule.access));
                        }
                    }
                }
            }
        }

        match best {
            None => AccessDecision::Deny(AccessDenyReason::NoMatchingRule),
            Some((_, FsAccess::Deny)) => AccessDecision::Deny(AccessDenyReason::ExplicitDeny),
            Some((_, FsAccess::ReadOnly)) => match op {
                FsOp::Read => AccessDecision::Allow,
                FsOp::Write => AccessDecision::Deny(AccessDenyReason::ReadOnlyPath),
            },
            Some((_, FsAccess::ReadWrite)) => AccessDecision::Allow,
        }
    }

    /// Evaluate a network connection request against this profile's allowlist.
    pub fn check_net(&self, domain: &str, port: u16) -> AccessDecision {
        let norm_domain = match normalize_domain(domain.strip_suffix('.').unwrap_or(domain)) {
            Some(d) => d,
            None => return AccessDecision::Deny(AccessDenyReason::InvalidDomain),
        };
        if port == 0 {
            return AccessDecision::Deny(AccessDenyReason::PortNotAllowed);
        }

        let mut domain_matched = false;
        for rule in &self.net_rules {
            if rule.domain.matches_normalized(&norm_domain) {
                domain_matched = true;
                if rule.port.matches(port) {
                    return AccessDecision::Allow;
                }
            }
        }

        if domain_matched {
            AccessDecision::Deny(AccessDenyReason::PortNotAllowed)
        } else {
            AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
        }
    }

    fn device_policy(&self, device: DeviceKind) -> Option<DevicePolicy> {
        self.device_policies
            .iter()
            .copied()
            .find(|p| p.device == device)
    }
}

/// Registry holding declarative zero-trust profiles and active device leases.
#[derive(Clone, Debug, Default)]
pub struct ProfileRegistry {
    profiles: Vec<AppProfile>,
    leases: Vec<DeviceLease>,
    next_lease_id: u64,
}

impl ProfileRegistry {
    pub const fn new() -> Self {
        Self {
            profiles: Vec::new(),
            leases: Vec::new(),
            next_lease_id: 1,
        }
    }

    /// Register or replace an application's zero-trust profile.
    pub fn register_profile(&mut self, profile: AppProfile) {
        if let Some(slot) = self
            .profiles
            .iter_mut()
            .find(|p| p.app_id == profile.app_id)
        {
            *slot = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    /// Prune an application's profile and revoke all of its active device leases.
    pub fn prune_profile(&mut self, app_id: u32) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.app_id != app_id);
        let removed = self.profiles.len() < before;
        self.revoke_app_leases(app_id);
        removed
    }

    pub fn get_profile(&self, app_id: u32) -> Option<&AppProfile> {
        self.profiles.iter().find(|p| p.app_id == app_id)
    }

    pub fn profile_count(&self) -> usize {
        self.profiles.len()
    }

    /// Evaluate filesystem access for `app_id`. Unknown apps fail closed.
    pub fn check_fs(&self, app_id: u32, path: &str, op: FsOp) -> AccessDecision {
        match self.get_profile(app_id) {
            Some(profile) => profile.check_fs(path, op),
            None => AccessDecision::Deny(AccessDenyReason::UnknownApp),
        }
    }

    /// Evaluate network access for `app_id`. Unknown apps fail closed.
    pub fn check_net(&self, app_id: u32, domain: &str, port: u16) -> AccessDecision {
        match self.get_profile(app_id) {
            Some(profile) => profile.check_net(domain, port),
            None => AccessDecision::Deny(AccessDenyReason::UnknownApp),
        }
    }

    /// Mint a one-shot or time-bounded device lease for `app_id` if its profile
    /// permits `device` and `ttl_secs` is within bounds.
    pub fn grant_device_lease(
        &mut self,
        app_id: u32,
        device: DeviceKind,
        one_shot: bool,
        ttl_secs: u64,
        now_secs: u64,
    ) -> Result<DeviceLease, LeaseError> {
        let profile = self.get_profile(app_id).ok_or(LeaseError::UnknownApp)?;
        let policy = profile
            .device_policy(device)
            .ok_or(LeaseError::DeviceNotPermitted)?;
        if policy.require_one_shot && !one_shot {
            return Err(LeaseError::OneShotRequired);
        }
        if ttl_secs == 0 || ttl_secs > policy.max_ttl_secs {
            return Err(LeaseError::InvalidTtl);
        }

        let lease_id = self.next_lease_id;
        self.next_lease_id = self.next_lease_id.saturating_add(1);
        let lease = DeviceLease {
            lease_id,
            app_id,
            device,
            one_shot,
            issued_at: now_secs,
            expires_at: now_secs.saturating_add(ttl_secs),
            consumed: false,
            revoked: false,
        };
        self.leases.push(lease);
        Ok(lease)
    }

    /// Exercise an issued device lease. If the lease is `one_shot`, it is
    /// atomically marked consumed so any subsequent use fails with `AlreadyConsumed`.
    pub fn use_device_lease(
        &mut self,
        app_id: u32,
        lease_id: u64,
        device: DeviceKind,
        now_secs: u64,
    ) -> Result<(), LeaseError> {
        let lease = self
            .leases
            .iter_mut()
            .find(|l| l.lease_id == lease_id)
            .ok_or(LeaseError::LeaseNotFound)?;

        if lease.app_id != app_id {
            return Err(LeaseError::WrongApp);
        }
        if lease.device != device {
            return Err(LeaseError::WrongDevice);
        }
        if lease.revoked {
            return Err(LeaseError::Revoked);
        }
        if lease.consumed {
            return Err(LeaseError::AlreadyConsumed);
        }
        if now_secs < lease.issued_at || now_secs >= lease.expires_at {
            return Err(LeaseError::Expired);
        }

        if lease.one_shot {
            lease.consumed = true;
        }
        Ok(())
    }

    /// Non-consuming check whether `app_id` currently holds at least one active
    /// lease for `device` at `now_secs`.
    pub fn has_active_lease(&self, app_id: u32, device: DeviceKind, now_secs: u64) -> bool {
        self.leases
            .iter()
            .any(|l| l.app_id == app_id && l.device == device && l.is_active(now_secs))
    }

    /// Explicitly revoke one lease by ID. Returns `true` if an active lease was revoked.
    pub fn revoke_lease(&mut self, lease_id: u64) -> bool {
        if let Some(lease) = self.leases.iter_mut().find(|l| l.lease_id == lease_id) {
            if !lease.revoked {
                lease.revoked = true;
                return true;
            }
        }
        false
    }

    /// Revoke all leases belonging to `app_id`. Returns count newly revoked.
    pub fn revoke_app_leases(&mut self, app_id: u32) -> usize {
        let mut count = 0;
        for lease in &mut self.leases {
            if lease.app_id == app_id && !lease.revoked {
                lease.revoked = true;
                count += 1;
            }
        }
        count
    }

    /// Revoke all leases for `(app_id, device)`. Returns count newly revoked.
    pub fn revoke_device_leases(&mut self, app_id: u32, device: DeviceKind) -> usize {
        let mut count = 0;
        for lease in &mut self.leases {
            if lease.app_id == app_id && lease.device == device && !lease.revoked {
                lease.revoked = true;
                count += 1;
            }
        }
        count
    }

    /// Prune expired, consumed, or revoked leases from memory. Returns count removed.
    pub fn prune_inactive_leases(&mut self, now_secs: u64) -> usize {
        let before = self.leases.len();
        self.leases.retain(|l| l.is_active(now_secs));
        before - self.leases.len()
    }

    pub fn lease_count(&self) -> usize {
        self.leases.len()
    }

    /// Inspect all tracked device leases (active and historical).
    pub fn leases(&self) -> &[DeviceLease] {
        &self.leases
    }

    /// Count currently active (unrevoked, unconsumed, unexpired) device leases at `now_secs`.
    pub fn active_lease_count(&self, now_secs: u64) -> usize {
        self.leases.iter().filter(|l| l.is_active(now_secs)).count()
    }

    /// Immediately revoke all active leases whose `device` is in `devices` at `now_secs`.
    /// Returns the list of newly revoked leases for audit logging.
    pub fn revoke_active_leases_for_devices(
        &mut self,
        devices: &[DeviceKind],
        now_secs: u64,
    ) -> Vec<DeviceLease> {
        let mut revoked = Vec::new();
        for lease in &mut self.leases {
            if lease.is_active(now_secs) && devices.contains(&lease.device) {
                lease.revoked = true;
                revoked.push(*lease);
            }
        }
        revoked
    }
}

/// Canonicalize an absolute POSIX path.
///
/// - Rejects empty strings, relative paths, and embedded NUL bytes.
/// - Collapses repeated `/` and `.` segments.
/// - Resolves `..` segments in-bounds, and fails closed with
///   `PathError::TraversalEscape` if `..` attempts to climb above `/`.
pub fn normalize_path(raw: &str) -> Result<String, PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    if raw.as_bytes().contains(&0) {
        return Err(PathError::NullByte);
    }
    if !raw.starts_with('/') {
        return Err(PathError::NotAbsolute);
    }

    let mut segments: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                if segments.pop().is_none() {
                    return Err(PathError::TraversalEscape);
                }
            }
            other => segments.push(other),
        }
    }

    if segments.is_empty() {
        return Ok(String::from("/"));
    }

    let mut out = String::new();
    for seg in segments {
        out.push('/');
        out.push_str(seg);
    }
    Ok(out)
}

/// Component-boundary-aware prefix match on two already-normalized absolute paths.
fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    if path == prefix {
        return true;
    }
    if path.len() > prefix.len() && path.starts_with(prefix) {
        return path.as_bytes()[prefix.len()] == b'/';
    }
    false
}

/// Validate and ASCII-lowercase a DNS hostname (no leading/trailing dots).
pub fn normalize_domain(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 253 {
        return None;
    }
    let mut out = String::with_capacity(raw.len());
    for (idx, label) in raw.split('.').enumerate() {
        if label.is_empty() || label.len() > 63 {
            return None;
        }
        let bytes = label.as_bytes();
        if bytes[0] == b'-' || bytes[bytes.len() - 1] == b'-' {
            return None;
        }
        if idx > 0 {
            out.push('.');
        }
        for &b in bytes {
            if b.is_ascii_alphanumeric() || b == b'-' {
                out.push((b.to_ascii_lowercase()) as char);
            } else {
                return None;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_normalization_handles_dot_segments_and_rejects_root_escape() {
        assert_eq!(normalize_path("/"), Ok(String::from("/")));
        assert_eq!(normalize_path("///a//./b/"), Ok(String::from("/a/b")));
        assert_eq!(
            normalize_path("/app/data/sub/../file.txt"),
            Ok(String::from("/app/data/file.txt"))
        );
        assert_eq!(normalize_path(""), Err(PathError::Empty));
        assert_eq!(normalize_path("relative/path"), Err(PathError::NotAbsolute));
        assert_eq!(normalize_path("/app/\0secret"), Err(PathError::NullByte));
        assert_eq!(
            normalize_path("/app/../../etc/passwd"),
            Err(PathError::TraversalEscape)
        );
        assert_eq!(normalize_path("/.."), Err(PathError::TraversalEscape));
    }

    #[test]
    fn fs_path_jail_enforces_longest_prefix_component_boundary_and_traversal_rejection() {
        let mut reg = ProfileRegistry::new();
        let mut profile = AppProfile::new(42, "photo-editor");
        profile.add_fs_rule("/home/user", FsAccess::ReadOnly).unwrap();
        profile
            .add_fs_rule("/home/user/photos", FsAccess::ReadWrite)
            .unwrap();
        profile
            .add_fs_rule("/home/user/photos/private", FsAccess::Deny)
            .unwrap();
        reg.register_profile(profile);

        // Longest prefix: ReadWrite under /home/user/photos
        assert_eq!(
            reg.check_fs(42, "/home/user/photos/cat.png", FsOp::Write),
            AccessDecision::Allow
        );
        // Longest prefix: explicit Deny under /home/user/photos/private overrides ReadWrite
        assert_eq!(
            reg.check_fs(42, "/home/user/photos/private/id.png", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
        );
        // ReadOnly parent permits read, denies write
        assert_eq!(
            reg.check_fs(42, "/home/user/notes.txt", FsOp::Read),
            AccessDecision::Allow
        );
        assert_eq!(
            reg.check_fs(42, "/home/user/notes.txt", FsOp::Write),
            AccessDecision::Deny(AccessDenyReason::ReadOnlyPath)
        );
        // Component boundary: /home/user/photos_backup must NOT match /home/user/photos
        assert_eq!(
            reg.check_fs(42, "/home/user/photos_backup/a.png", FsOp::Write),
            AccessDecision::Deny(AccessDenyReason::ReadOnlyPath)
        );
        // Traversal out of jail to /etc/shadow is denied (NoMatchingRule)
        assert_eq!(
            reg.check_fs(42, "/home/user/photos/../../../etc/shadow", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::NoMatchingRule)
        );
        // Traversal past root is rejected as InvalidPath(TraversalEscape)
        assert_eq!(
            reg.check_fs(42, "/home/user/../../../../etc/shadow", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::InvalidPath(PathError::TraversalEscape))
        );
        // Traversal from allowed subdir into denied subdir is caught after normalization
        assert_eq!(
            reg.check_fs(42, "/home/user/photos/pub/../private/id.png", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
        );
        // Unknown app fails closed
        assert_eq!(
            reg.check_fs(999, "/home/user/photos/cat.png", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::UnknownApp)
        );
    }

    #[test]
    fn fs_identical_path_tie_breaks_to_most_restrictive() {
        let mut profile = AppProfile::new(7, "tie-app");
        profile.add_fs_rule("/data", FsAccess::ReadWrite).unwrap();
        profile.add_fs_rule("/data/", FsAccess::ReadOnly).unwrap();
        assert_eq!(
            profile.check_fs("/data/file", FsOp::Write),
            AccessDecision::Deny(AccessDenyReason::ReadOnlyPath)
        );
        profile.add_fs_rule("/data/.", FsAccess::Deny).unwrap();
        assert_eq!(
            profile.check_fs("/data/file", FsOp::Read),
            AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
        );
    }

    #[test]
    fn net_allowlist_supports_exact_and_wildcard_domains_with_strict_boundaries() {
        let mut reg = ProfileRegistry::new();
        let mut profile = AppProfile::new(10, "mail-client");
        profile
            .add_net_rule(NetRule::exact_port("api.sexos.org", 443).unwrap())
            .add_net_rule(NetRule::port_range("*.cdn.sexos.org", 8000, 8443).unwrap());
        reg.register_profile(profile);

        // Exact match (case-insensitive + optional trailing dot)
        assert_eq!(
            reg.check_net(10, "API.SexOS.org.", 443),
            AccessDecision::Allow
        );
        // Wrong port on exact match
        assert_eq!(
            reg.check_net(10, "api.sexos.org", 80),
            AccessDecision::Deny(AccessDenyReason::PortNotAllowed)
        );
        // Wildcard matches single and nested subdomains within port range
        assert_eq!(
            reg.check_net(10, "eu.cdn.sexos.org", 8443),
            AccessDecision::Allow
        );
        assert_eq!(
            reg.check_net(10, "a.b.cdn.sexos.org", 8000),
            AccessDecision::Allow
        );
        // Wildcard MUST NOT match bare apex or sibling suffix
        assert_eq!(
            reg.check_net(10, "cdn.sexos.org", 8443),
            AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
        );
        assert_eq!(
            reg.check_net(10, "evil-cdn.sexos.org", 8443),
            AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
        );
        // Single-label wildcard like *.org is rejected at parse time
        assert!(DomainPattern::parse("*.org").is_none());
        assert!(DomainPattern::parse("a.*.sexos.org").is_none());
        // Invalid domain fails closed
        assert_eq!(
            reg.check_net(10, "-bad.sexos.org", 443),
            AccessDecision::Deny(AccessDenyReason::InvalidDomain)
        );
    }

    #[test]
    fn one_shot_and_time_bounded_device_leases_enforce_consumption_expiry_and_revocation() {
        let mut reg = ProfileRegistry::new();
        let mut profile = AppProfile::new(20, "video-call");
        profile
            .allow_device(DeviceKind::Clipboard, 30, true) // one-shot required
            .allow_device(DeviceKind::Camera, 300, false)
            .allow_device(DeviceKind::Microphone, 300, false);
        reg.register_profile(profile);

        // Unpermitted device (UsbRaw, ScreenCapture) cannot be leased
        assert_eq!(
            reg.grant_device_lease(20, DeviceKind::UsbRaw, true, 10, 1000),
            Err(LeaseError::DeviceNotPermitted)
        );
        assert_eq!(
            reg.grant_device_lease(20, DeviceKind::ScreenCapture, true, 10, 1000),
            Err(LeaseError::DeviceNotPermitted)
        );

        // Clipboard requires one-shot
        assert_eq!(
            reg.grant_device_lease(20, DeviceKind::Clipboard, false, 10, 1000),
            Err(LeaseError::OneShotRequired)
        );
        // TTL bounds enforced
        assert_eq!(
            reg.grant_device_lease(20, DeviceKind::Clipboard, true, 0, 1000),
            Err(LeaseError::InvalidTtl)
        );
        assert_eq!(
            reg.grant_device_lease(20, DeviceKind::Clipboard, true, 31, 1000),
            Err(LeaseError::InvalidTtl)
        );

        // One-shot lease succeeds once, then immediately returns AlreadyConsumed
        let clip = reg
            .grant_device_lease(20, DeviceKind::Clipboard, true, 15, 1000)
            .unwrap();
        assert!(reg.has_active_lease(20, DeviceKind::Clipboard, 1005));
        assert_eq!(
            reg.use_device_lease(20, clip.lease_id, DeviceKind::Clipboard, 1005),
            Ok(())
        );
        assert!(!reg.has_active_lease(20, DeviceKind::Clipboard, 1005));
        assert_eq!(
            reg.use_device_lease(20, clip.lease_id, DeviceKind::Clipboard, 1006),
            Err(LeaseError::AlreadyConsumed)
        );

        // Time-bounded Camera lease works repeatedly until expiry
        let cam = reg
            .grant_device_lease(20, DeviceKind::Camera, false, 60, 1000)
            .unwrap();
        assert_eq!(
            reg.use_device_lease(20, cam.lease_id, DeviceKind::Camera, 1010),
            Ok(())
        );
        assert_eq!(
            reg.use_device_lease(20, cam.lease_id, DeviceKind::Camera, 1059),
            Ok(())
        );
        // Wrong app / wrong device rejected
        assert_eq!(
            reg.use_device_lease(99, cam.lease_id, DeviceKind::Camera, 1059),
            Err(LeaseError::WrongApp)
        );
        assert_eq!(
            reg.use_device_lease(20, cam.lease_id, DeviceKind::Microphone, 1059),
            Err(LeaseError::WrongDevice)
        );
        // At exact expiry timestamp (1060), lease is expired
        assert_eq!(
            reg.use_device_lease(20, cam.lease_id, DeviceKind::Camera, 1060),
            Err(LeaseError::Expired)
        );

        // Explicit revocation invalidates lease immediately
        let mic = reg
            .grant_device_lease(20, DeviceKind::Microphone, false, 120, 1000)
            .unwrap();
        assert!(reg.revoke_lease(mic.lease_id));
        assert!(!reg.revoke_lease(mic.lease_id));
        assert_eq!(
            reg.use_device_lease(20, mic.lease_id, DeviceKind::Microphone, 1005),
            Err(LeaseError::Revoked)
        );

        // Pruning inactive leases clears consumed/expired/revoked entries
        assert_eq!(reg.prune_inactive_leases(1060), 3);
        assert_eq!(reg.lease_count(), 0);
    }

    #[test]
    fn pruning_profile_revokes_all_outstanding_leases() {
        let mut reg = ProfileRegistry::new();
        let mut profile = AppProfile::new(55, "temp-app");
        profile.allow_device(DeviceKind::Camera, 60, false);
        reg.register_profile(profile);

        let lease = reg
            .grant_device_lease(55, DeviceKind::Camera, false, 60, 100)
            .unwrap();
        assert!(reg.has_active_lease(55, DeviceKind::Camera, 110));

        assert!(reg.prune_profile(55));
        assert!(!reg.has_active_lease(55, DeviceKind::Camera, 110));
        assert_eq!(
            reg.use_device_lease(55, lease.lease_id, DeviceKind::Camera, 110),
            Err(LeaseError::Revoked)
        );
    }
}
