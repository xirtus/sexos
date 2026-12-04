// SPDX-License-Identifier: GPL-3.0-only
//! Unified Collar zero-trust live enforcer (`#![no_std]` + `alloc`).
//!
//! Wires [`ProfileRegistry`] (per-app path jails, domain/port allowlists, and
//! one-shot/time-bounded device leases) with [`AuditRing<256>`] (SHA-256
//! hash-chained tamper-evident audit log) and screen-lock emergency revocation.
//!
//! Every access check (`check_path`, `check_network`, `acquire_device_lease`,
//! `use_device_lease`) atomically evaluates the application's profile, appends
//! a hash-chained [`AuditEntry`], and maintains live [`SecurityPostureSummary`]
//! telemetry for Silk-Shell and Monitor.

extern crate alloc;

use alloc::format;

#[path = "hotswap_state.rs"]
pub mod hotswap_state;

#[cfg(not(test))]
use crate::{app_profiles, audit_ring};

#[cfg(test)]
#[path = "app_profiles.rs"]
#[allow(dead_code)]
pub mod app_profiles;

#[cfg(test)]
#[path = "audit_ring.rs"]
#[allow(dead_code)]
pub mod audit_ring;

use app_profiles::{
    AccessDecision, AppProfile, DeviceKind, DeviceLease, FsOp, LeaseError, ProfileRegistry,
};
use audit_ring::{AuditAction, AuditDecision, AuditEntry, AuditRing, AuditVerifyError};

/// Fixed capacity of the in-memory hash-chained audit ring.
pub const AUDIT_RING_CAPACITY: usize = 256;

/// Sensitive capture/clipboard device classes immediately revoked on desktop lock.
pub const LOCK_REVOKED_DEVICES: [DeviceKind; 4] = [
    DeviceKind::Camera,
    DeviceKind::Microphone,
    DeviceKind::ScreenCapture,
    DeviceKind::Clipboard,
];

/// Live zero-trust security posture snapshot for Silk-Shell and Monitor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SecurityPostureSummary {
    /// Cumulative number of allowed access checks and lease operations.
    pub total_allows: u64,
    /// Cumulative number of denied access checks and failed lease operations.
    pub total_denials: u64,
    /// Cumulative number of explicit, profile-prune, and screen-lock revocations.
    pub total_revocations: u64,
    /// Number of currently active (unexpired, unconsumed, unrevoked) device leases.
    pub active_leases: usize,
    /// Number of currently registered application profiles.
    pub registered_profiles: usize,
    /// Total entries ever recorded into the audit ring (including evicted entries).
    pub audit_entries_total: u64,
    /// Number of entries currently retained in the audit ring (up to 256).
    pub audit_entries_retained: usize,
    /// `true` iff `AuditRing::verify_chain()` passes with zero integrity errors.
    pub audit_chain_intact: bool,
    /// Current head SHA-256 digest of the audit hash chain.
    pub audit_tail_hash: [u8; 32],
    /// Whether the desktop session is currently locked.
    pub session_locked: bool,
}

/// Unified zero-trust live enforcer combining declarative app profiles,
/// hash-chained audit logging, and screen-lock emergency lease revocation.
#[derive(Clone, Debug)]
pub struct CollarEnforcer {
    profiles: ProfileRegistry,
    audit: AuditRing<AUDIT_RING_CAPACITY>,
    total_allows: u64,
    total_denials: u64,
    total_revocations: u64,
    session_locked: bool,
}

impl CollarEnforcer {
    /// Construct an empty default-deny `CollarEnforcer`.
    pub const fn new() -> Self {
        Self {
            profiles: ProfileRegistry::new(),
            audit: AuditRing::new(),
            total_allows: 0,
            total_denials: 0,
            total_revocations: 0,
            session_locked: false,
        }
    }

    /// Returns `true` if `device` is revoked immediately on desktop screen lock.
    pub const fn is_lock_revoked_device(device: DeviceKind) -> bool {
        matches!(
            device,
            DeviceKind::Camera
                | DeviceKind::Microphone
                | DeviceKind::ScreenCapture
                | DeviceKind::Clipboard
        )
    }

    /// Register or replace an application's zero-trust capability profile and
    /// record a hash-chained `ProfileRegister` audit entry.
    pub fn register_profile(&mut self, profile: AppProfile, now_secs: u64) -> AuditEntry {
        let app_id = profile.app_id;
        let detail = format!("profile_register:{}:{}", app_id, profile.name);
        self.profiles.register_profile(profile);
        self.audit.record(
            now_secs,
            app_id,
            AuditAction::ProfileRegister,
            AuditDecision::Allow,
            detail.as_bytes(),
        )
    }

    /// Prune an application's profile, revoke all of its active device leases,
    /// and record a hash-chained `ProfilePrune` audit entry.
    pub fn prune_profile(&mut self, app_id: u32, now_secs: u64) -> bool {
        let revoked = self.profiles.revoke_app_leases(app_id);
        let removed = self.profiles.prune_profile(app_id);
        self.total_revocations = self.total_revocations.saturating_add(revoked as u64);
        let detail = format!(
            "profile_prune:{}:removed={}:revoked={}",
            app_id, removed, revoked
        );
        self.audit.record(
            now_secs,
            app_id,
            AuditAction::ProfilePrune,
            AuditDecision::Revoke,
            detail.as_bytes(),
        );
        removed
    }

    /// Atomically evaluate a filesystem path-jail check, append a hash-chained
    /// audit entry, and update live allow/deny counters.
    pub fn check_path(
        &mut self,
        app_id: u32,
        path: &str,
        op: FsOp,
        now_secs: u64,
    ) -> AccessDecision {
        let decision = self.profiles.check_fs(app_id, path, op);
        let audit_decision = match decision {
            AccessDecision::Allow => {
                self.total_allows = self.total_allows.saturating_add(1);
                AuditDecision::Allow
            }
            AccessDecision::Deny(_) => {
                self.total_denials = self.total_denials.saturating_add(1);
                AuditDecision::Deny
            }
        };
        let op_label = match op {
            FsOp::Read => "read",
            FsOp::Write => "write",
        };
        let detail = format!("fs:{}:{}:{:?}", op_label, path, decision);
        self.audit.record(
            now_secs,
            app_id,
            AuditAction::FsAccess,
            audit_decision,
            detail.as_bytes(),
        );
        decision
    }

    /// Atomically evaluate a network domain/port allowlist check, append a
    /// hash-chained audit entry, and update live allow/deny counters.
    pub fn check_network(
        &mut self,
        app_id: u32,
        domain: &str,
        port: u16,
        now_secs: u64,
    ) -> AccessDecision {
        let decision = self.profiles.check_net(app_id, domain, port);
        let audit_decision = match decision {
            AccessDecision::Allow => {
                self.total_allows = self.total_allows.saturating_add(1);
                AuditDecision::Allow
            }
            AccessDecision::Deny(_) => {
                self.total_denials = self.total_denials.saturating_add(1);
                AuditDecision::Deny
            }
        };
        let detail = format!("net:{}:{}:{:?}", domain, port, decision);
        self.audit.record(
            now_secs,
            app_id,
            AuditAction::NetConnect,
            audit_decision,
            detail.as_bytes(),
        );
        decision
    }

    /// Atomically evaluate and mint a one-shot or time-bounded device lease,
    /// append a hash-chained audit entry, and update live allow/deny counters.
    ///
    /// While the session is locked, requests for lock-sensitive devices
    /// (`Camera`, `Microphone`, `ScreenCapture`, `Clipboard`) fail closed with
    /// [`LeaseError::SessionLocked`].
    pub fn acquire_device_lease(
        &mut self,
        app_id: u32,
        device: DeviceKind,
        one_shot: bool,
        ttl_secs: u64,
        now_secs: u64,
    ) -> Result<DeviceLease, LeaseError> {
        if self.session_locked && Self::is_lock_revoked_device(device) {
            self.total_denials = self.total_denials.saturating_add(1);
            let detail = format!("lease_deny:{}:session_locked", device.as_str());
            self.audit.record(
                now_secs,
                app_id,
                AuditAction::LeaseGrant,
                AuditDecision::Deny,
                detail.as_bytes(),
            );
            return Err(LeaseError::SessionLocked);
        }

        match self
            .profiles
            .grant_device_lease(app_id, device, one_shot, ttl_secs, now_secs)
        {
            Ok(lease) => {
                self.total_allows = self.total_allows.saturating_add(1);
                let detail = format!(
                    "lease_grant:{}:id={}:one_shot={}:ttl={}",
                    device.as_str(),
                    lease.lease_id,
                    one_shot,
                    ttl_secs
                );
                self.audit.record(
                    now_secs,
                    app_id,
                    AuditAction::LeaseGrant,
                    AuditDecision::Allow,
                    detail.as_bytes(),
                );
                Ok(lease)
            }
            Err(err) => {
                self.total_denials = self.total_denials.saturating_add(1);
                let detail = format!("lease_deny:{}:{:?}", device.as_str(), err);
                self.audit.record(
                    now_secs,
                    app_id,
                    AuditAction::LeaseGrant,
                    AuditDecision::Deny,
                    detail.as_bytes(),
                );
                Err(err)
            }
        }
    }

    /// Exercise a previously issued device lease. One-shot leases are atomically
    /// consumed on first use; expired, revoked, or mismatched leases fail closed
    /// and are recorded in the hash-chained audit ring.
    pub fn use_device_lease(
        &mut self,
        app_id: u32,
        lease_id: u64,
        device: DeviceKind,
        now_secs: u64,
    ) -> Result<(), LeaseError> {
        match self
            .profiles
            .use_device_lease(app_id, lease_id, device, now_secs)
        {
            Ok(()) => {
                self.total_allows = self.total_allows.saturating_add(1);
                let detail = format!("lease_use:{}:id={}", device.as_str(), lease_id);
                self.audit.record(
                    now_secs,
                    app_id,
                    AuditAction::LeaseUse,
                    AuditDecision::Allow,
                    detail.as_bytes(),
                );
                Ok(())
            }
            Err(err) => {
                self.total_denials = self.total_denials.saturating_add(1);
                let action = if err == LeaseError::Expired {
                    AuditAction::LeaseExpire
                } else {
                    AuditAction::LeaseUse
                };
                let detail = format!(
                    "lease_use_deny:{}:id={}:{:?}",
                    device.as_str(),
                    lease_id,
                    err
                );
                self.audit.record(
                    now_secs,
                    app_id,
                    action,
                    AuditDecision::Deny,
                    detail.as_bytes(),
                );
                Err(err)
            }
        }
    }

    /// Explicitly revoke a single device lease by ID and record a hash-chained
    /// `LeaseRevoke` audit entry if it was active.
    pub fn revoke_lease(&mut self, app_id: u32, lease_id: u64, now_secs: u64) -> bool {
        if self.profiles.revoke_lease(lease_id) {
            self.total_revocations = self.total_revocations.saturating_add(1);
            let detail = format!("lease_revoke:id={}", lease_id);
            self.audit.record(
                now_secs,
                app_id,
                AuditAction::LeaseRevoke,
                AuditDecision::Revoke,
                detail.as_bytes(),
            );
            true
        } else {
            false
        }
    }

    /// Screen-lock emergency revocation: marks the session locked and immediately
    /// revokes all active `Camera`, `Microphone`, `ScreenCapture`, and `Clipboard`
    /// leases across all applications, recording a hash-chained `LeaseRevoke`
    /// audit entry for every revoked lease.
    ///
    /// Returns the number of active leases revoked.
    pub fn revoke_on_lock(&mut self, now_secs: u64) -> usize {
        self.session_locked = true;
        let revoked = self
            .profiles
            .revoke_active_leases_for_devices(&LOCK_REVOKED_DEVICES, now_secs);
        let count = revoked.len();
        self.total_revocations = self.total_revocations.saturating_add(count as u64);
        for lease in revoked {
            let detail = format!(
                "lock_revoke:{}:id={}",
                lease.device.as_str(),
                lease.lease_id
            );
            self.audit.record(
                now_secs,
                lease.app_id,
                AuditAction::LeaseRevoke,
                AuditDecision::Revoke,
                detail.as_bytes(),
            );
        }
        count
    }

    /// Clear the screen-lock gate when the user unlocks the desktop session.
    /// Previously revoked leases stay revoked and must be re-acquired.
    pub fn on_unlock(&mut self) {
        self.session_locked = false;
    }

    pub const fn is_session_locked(&self) -> bool {
        self.session_locked
    }

    /// Prune expired, consumed, or revoked leases from memory.
    pub fn prune_inactive_leases(&mut self, now_secs: u64) -> usize {
        self.profiles.prune_inactive_leases(now_secs)
    }

    /// Compute the current live security posture snapshot for Silk-Shell & Monitor.
    pub fn posture_summary(&self, now_secs: u64) -> SecurityPostureSummary {
        SecurityPostureSummary {
            total_allows: self.total_allows,
            total_denials: self.total_denials,
            total_revocations: self.total_revocations,
            active_leases: self.profiles.active_lease_count(now_secs),
            registered_profiles: self.profiles.profile_count(),
            audit_entries_total: self.audit.total_recorded(),
            audit_entries_retained: self.audit.len(),
            audit_chain_intact: self.audit.verify_chain().is_ok(),
            audit_tail_hash: self.audit.tail_hash(),
            session_locked: self.session_locked,
        }
    }

    /// Verify the cryptographic integrity of the entire retained audit chain.
    pub fn verify_audit_chain(&self) -> Result<(), AuditVerifyError> {
        self.audit.verify_chain()
    }

    pub const fn audit_ring(&self) -> &AuditRing<AUDIT_RING_CAPACITY> {
        &self.audit
    }

    pub const fn profiles(&self) -> &ProfileRegistry {
        &self.profiles
    }

    #[cfg(test)]
    pub(crate) fn audit_ring_mut(&mut self) -> &mut AuditRing<AUDIT_RING_CAPACITY> {
        &mut self.audit
    }
}

impl Default for CollarEnforcer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::app_profiles::{AccessDenyReason, FsAccess, NetRule, PathError};
    use super::audit_ring::GENESIS_HASH;

    fn sample_video_app(app_id: u32) -> AppProfile {
        let mut p = AppProfile::new(app_id, "silk-meet");
        p.add_fs_rule("/home/user/meetings", FsAccess::ReadWrite)
            .unwrap()
            .add_fs_rule("/home/user/meetings/secrets", FsAccess::Deny)
            .unwrap()
            .add_fs_rule("/etc/ssl/certs", FsAccess::ReadOnly)
            .unwrap();
        p.add_net_rule(NetRule::exact_port("meet.sexos.org", 443).unwrap())
            .add_net_rule(NetRule::port_range("*.rtc.sexos.org", 10_000, 10_100).unwrap());
        p.allow_device(DeviceKind::Camera, 300, false)
            .allow_device(DeviceKind::Microphone, 300, false)
            .allow_device(DeviceKind::ScreenCapture, 120, false)
            .allow_device(DeviceKind::Clipboard, 30, true)
            .allow_device(DeviceKind::UsbRaw, 600, false);
        p
    }

    #[test]
    fn e2e_path_and_network_enforcement_records_hash_chained_audit_log() {
        let mut enforcer = CollarEnforcer::new();
        assert_eq!(enforcer.verify_audit_chain(), Ok(()));

        let reg_entry = enforcer.register_profile(sample_video_app(101), 1_000);
        assert_eq!(reg_entry.seq, 1);
        assert_eq!(reg_entry.prev_hash, GENESIS_HASH);
        assert_eq!(reg_entry.action, AuditAction::ProfileRegister);

        // Allowed path write inside jail
        assert_eq!(
            enforcer.check_path(101, "/home/user/meetings/notes.md", FsOp::Write, 1_001),
            AccessDecision::Allow
        );
        // Denied path read inside explicit deny sub-prefix
        assert_eq!(
            enforcer.check_path(
                101,
                "/home/user/meetings/secrets/key.pem",
                FsOp::Read,
                1_002
            ),
            AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
        );
        // Denied write to ReadOnly path
        assert_eq!(
            enforcer.check_path(101, "/etc/ssl/certs/ca.pem", FsOp::Write, 1_003),
            AccessDecision::Deny(AccessDenyReason::ReadOnlyPath)
        );
        // Traversal escape rejected and audited
        assert_eq!(
            enforcer.check_path(101, "/home/user/../../../etc/shadow", FsOp::Read, 1_004),
            AccessDecision::Deny(AccessDenyReason::InvalidPath(PathError::TraversalEscape))
        );

        // Allowed exact & wildcard network endpoints
        assert_eq!(
            enforcer.check_network(101, "meet.sexos.org", 443, 1_005),
            AccessDecision::Allow
        );
        assert_eq!(
            enforcer.check_network(101, "eu1.rtc.sexos.org", 10_050, 1_006),
            AccessDecision::Allow
        );
        // Denied bare apex for wildcard, wrong port, and unknown app
        assert_eq!(
            enforcer.check_network(101, "rtc.sexos.org", 10_050, 1_007),
            AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
        );
        assert_eq!(
            enforcer.check_network(101, "meet.sexos.org", 80, 1_008),
            AccessDecision::Deny(AccessDenyReason::PortNotAllowed)
        );
        assert_eq!(
            enforcer.check_path(999, "/home/user/meetings/notes.md", FsOp::Read, 1_009),
            AccessDecision::Deny(AccessDenyReason::UnknownApp)
        );

        // Hash chain must verify cleanly across all 10 entries
        assert_eq!(enforcer.verify_audit_chain(), Ok(()));
        assert_eq!(enforcer.audit_ring().len(), 10);

        let entries: alloc::vec::Vec<&AuditEntry> = enforcer.audit_ring().iter().collect();
        for window in entries.windows(2) {
            assert_eq!(window[1].prev_hash, window[0].entry_hash);
            assert_eq!(window[1].seq, window[0].seq + 1);
        }

        let summary = enforcer.posture_summary(1_010);
        assert_eq!(summary.total_allows, 3);
        assert_eq!(summary.total_denials, 6);
        assert_eq!(summary.total_revocations, 0);
        assert_eq!(summary.active_leases, 0);
        assert_eq!(summary.registered_profiles, 1);
        assert_eq!(summary.audit_entries_total, 10);
        assert_eq!(summary.audit_entries_retained, 10);
        assert!(summary.audit_chain_intact);
        assert!(!summary.session_locked);
    }

    #[test]
    fn e2e_one_shot_lease_consumption_and_time_bounded_expiry() {
        let mut enforcer = CollarEnforcer::new();
        enforcer.register_profile(sample_video_app(202), 2_000);

        // Clipboard requires one-shot; non-one-shot fails closed and is audited
        assert_eq!(
            enforcer.acquire_device_lease(202, DeviceKind::Clipboard, false, 15, 2_001),
            Err(LeaseError::OneShotRequired)
        );

        // Acquire one-shot Clipboard lease
        let clip = enforcer
            .acquire_device_lease(202, DeviceKind::Clipboard, true, 15, 2_002)
            .unwrap();
        assert_eq!(enforcer.posture_summary(2_005).active_leases, 1);

        // First use succeeds and atomically consumes the lease
        assert_eq!(
            enforcer.use_device_lease(202, clip.lease_id, DeviceKind::Clipboard, 2_005),
            Ok(())
        );
        assert_eq!(enforcer.posture_summary(2_005).active_leases, 0);

        // Second use fails with AlreadyConsumed
        assert_eq!(
            enforcer.use_device_lease(202, clip.lease_id, DeviceKind::Clipboard, 2_006),
            Err(LeaseError::AlreadyConsumed)
        );

        // Acquire time-bounded Camera lease (TTL = 60s -> expires at 2_070)
        let cam = enforcer
            .acquire_device_lease(202, DeviceKind::Camera, false, 60, 2_010)
            .unwrap();
        assert_eq!(enforcer.posture_summary(2_010).active_leases, 1);

        // Reusable before expiry
        assert_eq!(
            enforcer.use_device_lease(202, cam.lease_id, DeviceKind::Camera, 2_020),
            Ok(())
        );
        assert_eq!(
            enforcer.use_device_lease(202, cam.lease_id, DeviceKind::Camera, 2_069),
            Ok(())
        );

        // At exact expiry timestamp (2_070), lease is no longer active and fails with Expired
        assert_eq!(enforcer.posture_summary(2_070).active_leases, 0);
        assert_eq!(
            enforcer.use_device_lease(202, cam.lease_id, DeviceKind::Camera, 2_070),
            Err(LeaseError::Expired)
        );
        assert_eq!(
            enforcer.audit_ring().latest().unwrap().action,
            AuditAction::LeaseExpire
        );
        assert_eq!(
            enforcer.audit_ring().latest().unwrap().decision,
            AuditDecision::Deny
        );

        let summary = enforcer.posture_summary(2_070);
        // Allows: clip grant, clip use, cam grant, cam use x2 = 5
        assert_eq!(summary.total_allows, 5);
        // Denials: non-one-shot clip, already-consumed clip, expired cam = 3
        assert_eq!(summary.total_denials, 3);
        assert_eq!(summary.active_leases, 0);
        assert!(summary.audit_chain_intact);
        assert_eq!(enforcer.verify_audit_chain(), Ok(()));
    }

    #[test]
    fn e2e_screen_lock_emergency_revocation_revokes_capture_and_clipboard_leases() {
        let mut enforcer = CollarEnforcer::new();
        enforcer.register_profile(sample_video_app(301), 3_000);
        enforcer.register_profile(sample_video_app(302), 3_000);

        // App 301 holds Camera, Microphone, ScreenCapture, Clipboard, and UsbRaw
        let cam = enforcer
            .acquire_device_lease(301, DeviceKind::Camera, false, 120, 3_001)
            .unwrap();
        let mic = enforcer
            .acquire_device_lease(301, DeviceKind::Microphone, false, 120, 3_001)
            .unwrap();
        let scr = enforcer
            .acquire_device_lease(301, DeviceKind::ScreenCapture, false, 120, 3_001)
            .unwrap();
        let clip = enforcer
            .acquire_device_lease(301, DeviceKind::Clipboard, true, 30, 3_001)
            .unwrap();
        let usb = enforcer
            .acquire_device_lease(301, DeviceKind::UsbRaw, false, 300, 3_001)
            .unwrap();

        // App 302 holds Camera
        let cam2 = enforcer
            .acquire_device_lease(302, DeviceKind::Camera, false, 120, 3_002)
            .unwrap();

        assert_eq!(enforcer.posture_summary(3_005).active_leases, 6);

        // Desktop screen lock triggers emergency revocation of all 5 sensitive leases
        // (Camera x2, Microphone, ScreenCapture, Clipboard), leaving UsbRaw intact.
        let revoked_count = enforcer.revoke_on_lock(3_010);
        assert_eq!(revoked_count, 5);
        assert!(enforcer.is_session_locked());

        let locked_summary = enforcer.posture_summary(3_010);
        assert_eq!(locked_summary.active_leases, 1);
        assert_eq!(locked_summary.total_revocations, 5);
        assert!(locked_summary.session_locked);
        assert!(locked_summary.audit_chain_intact);

        // All revoked leases fail closed with LeaseError::Revoked
        for (app, lease_id, dev) in [
            (301, cam.lease_id, DeviceKind::Camera),
            (301, mic.lease_id, DeviceKind::Microphone),
            (301, scr.lease_id, DeviceKind::ScreenCapture),
            (301, clip.lease_id, DeviceKind::Clipboard),
            (302, cam2.lease_id, DeviceKind::Camera),
        ] {
            assert_eq!(
                enforcer.use_device_lease(app, lease_id, dev, 3_011),
                Err(LeaseError::Revoked)
            );
        }

        // UsbRaw lease remains usable
        assert_eq!(
            enforcer.use_device_lease(301, usb.lease_id, DeviceKind::UsbRaw, 3_011),
            Ok(())
        );

        // Re-acquiring lock-sensitive devices while locked fails closed with SessionLocked
        assert_eq!(
            enforcer.acquire_device_lease(301, DeviceKind::Camera, false, 60, 3_012),
            Err(LeaseError::SessionLocked)
        );
        assert_eq!(
            enforcer.acquire_device_lease(302, DeviceKind::Clipboard, true, 15, 3_012),
            Err(LeaseError::SessionLocked)
        );

        // Unlocking restores ability to acquire fresh leases, while revoked ones stay dead
        enforcer.on_unlock();
        assert!(!enforcer.is_session_locked());
        assert_eq!(
            enforcer.use_device_lease(301, cam.lease_id, DeviceKind::Camera, 3_020),
            Err(LeaseError::Revoked)
        );
        let fresh_cam = enforcer
            .acquire_device_lease(301, DeviceKind::Camera, false, 60, 3_020)
            .unwrap();
        assert_eq!(
            enforcer.use_device_lease(301, fresh_cam.lease_id, DeviceKind::Camera, 3_021),
            Ok(())
        );
        assert_eq!(enforcer.posture_summary(3_021).active_leases, 2);
        assert_eq!(enforcer.verify_audit_chain(), Ok(()));
    }

    #[test]
    fn e2e_posture_summary_detects_audit_tampering_and_survives_ring_wraparound() {
        let mut enforcer = CollarEnforcer::new();
        enforcer.register_profile(sample_video_app(404), 4_000);

        // Generate 300 checks (> AUDIT_RING_CAPACITY = 256) to exercise ring wraparound
        for i in 0..300u64 {
            if i % 3 == 0 {
                assert_eq!(
                    enforcer.check_path(404, "/home/user/meetings/log.txt", FsOp::Read, 4_001 + i),
                    AccessDecision::Allow
                );
            } else {
                assert_eq!(
                    enforcer.check_network(404, "blocked.example.com", 443, 4_001 + i),
                    AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
                );
            }
        }

        let summary = enforcer.posture_summary(4_500);
        assert_eq!(summary.total_allows, 100);
        assert_eq!(summary.total_denials, 200);
        assert_eq!(summary.audit_entries_total, 301);
        assert_eq!(summary.audit_entries_retained, AUDIT_RING_CAPACITY);
        assert!(summary.audit_chain_intact);
        assert_eq!(
            summary.audit_tail_hash,
            enforcer.audit_ring().latest().unwrap().entry_hash
        );

        // Simulated in-place audit tampering must immediately flip audit_chain_intact to false
        let entry = enforcer.audit_ring_mut().entry_mut_unchecked(10).unwrap();
        entry.decision = if entry.decision == AuditDecision::Allow {
            AuditDecision::Deny
        } else {
            AuditDecision::Allow
        };
        let tampered_summary = enforcer.posture_summary(4_500);
        assert!(!tampered_summary.audit_chain_intact);
        assert!(enforcer.verify_audit_chain().is_err());
    }

    #[test]
    fn e2e_profile_prune_revokes_outstanding_leases_and_audits() {
        let mut enforcer = CollarEnforcer::new();
        enforcer.register_profile(sample_video_app(505), 5_000);

        let mic = enforcer
            .acquire_device_lease(505, DeviceKind::Microphone, false, 120, 5_001)
            .unwrap();
        assert_eq!(enforcer.posture_summary(5_002).active_leases, 1);

        assert!(enforcer.prune_profile(505, 5_003));
        assert_eq!(enforcer.posture_summary(5_003).registered_profiles, 0);
        assert_eq!(enforcer.posture_summary(5_003).active_leases, 0);
        assert_eq!(enforcer.posture_summary(5_003).total_revocations, 1);

        // Lease is revoked and subsequent path checks fail closed with UnknownApp
        assert_eq!(
            enforcer.use_device_lease(505, mic.lease_id, DeviceKind::Microphone, 5_004),
            Err(LeaseError::Revoked)
        );
        assert_eq!(
            enforcer.check_path(505, "/home/user/meetings/notes.md", FsOp::Read, 5_005),
            AccessDecision::Deny(AccessDenyReason::UnknownApp)
        );
        assert_eq!(enforcer.verify_audit_chain(), Ok(()));
    }
}
