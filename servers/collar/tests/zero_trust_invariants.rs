// SPDX-License-Identifier: GPL-3.0-only
//! Zero-trust sandbox and tamper-evident audit-chain invariant/property test suite for Collar.
//!
//! Covers four core security invariants:
//! 1. Path-Jail Escape Impossibility (50+ adversarial payloads + Deny precedence).
//! 2. Network Allowlist Boundary (wildcard apex rejection, suffix confusion, strict ports).
//! 3. Screen-Lock Emergency Revocation (every sensitive lease invalidated across apps).
//! 4. Tamper-Evident AuditRing Chain (400+ entries past 256-slot wraparound + every-field mutation).

use collar::{
    AccessDecision, AccessDenyReason, AppProfile, AuditAction, AuditDecision, AuditRing,
    AuditVerifyError, CollarEnforcer, DeviceKind, DomainPattern, FsAccess, FsOp, LeaseError,
    NetRule, PathError, AUDIT_RING_CAPACITY, LOCK_REVOKED_DEVICES,
};

fn build_jailed_profile(app_id: u32) -> AppProfile {
    let mut profile = AppProfile::new(app_id, "sandboxed-app");
    profile
        .add_fs_rule("/app/data", FsAccess::ReadWrite)
        .unwrap()
        .add_fs_rule("/app/data/secret", FsAccess::Deny)
        .unwrap()
        .add_fs_rule("/app/config", FsAccess::ReadOnly)
        .unwrap();
    profile
}

// ============================================================================
// 1. Path-Jail Escape Invariant Tests
// ============================================================================

#[test]
fn invariant_path_jail_escape_impossibility_50_plus_adversarial_payloads() {
    let mut enforcer = CollarEnforcer::new();
    enforcer.register_profile(build_jailed_profile(101), 1_000);

    // Every payload below MUST be denied for both Read and Write.
    let adversarial_payloads: &[(&str, AccessDenyReason)] = &[
        // --- Relative & empty paths (NotAbsolute / Empty) ---
        ("", AccessDenyReason::InvalidPath(PathError::Empty)),
        ("../", AccessDenyReason::InvalidPath(PathError::NotAbsolute)),
        ("..", AccessDenyReason::InvalidPath(PathError::NotAbsolute)),
        (
            "../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::NotAbsolute),
        ),
        (
            "app/data/file.txt",
            AccessDenyReason::InvalidPath(PathError::NotAbsolute),
        ),
        (
            "./app/data/file.txt",
            AccessDenyReason::InvalidPath(PathError::NotAbsolute),
        ),
        (
            "../app/data/file.txt",
            AccessDenyReason::InvalidPath(PathError::NotAbsolute),
        ),
        (
            "data/../secret",
            AccessDenyReason::InvalidPath(PathError::NotAbsolute),
        ),
        // --- Root-climbing traversal escapes (TraversalEscape) ---
        (
            "/..",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/../",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/../../../etc/passwd",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/app/../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/app/data/../../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/app/data/a/b/../../../../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "///..//..//etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/./../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/app/./../..",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        (
            "/app/data/..//..//..//root/.ssh/id_ed25519",
            AccessDenyReason::InvalidPath(PathError::TraversalEscape),
        ),
        // --- Null-byte injection payloads (NullByte) ---
        ("\0", AccessDenyReason::InvalidPath(PathError::NullByte)),
        ("/\0", AccessDenyReason::InvalidPath(PathError::NullByte)),
        (
            "/app/data\0",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        (
            "/app/data/\0file.txt",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        (
            "/app/data/file.txt\0.png",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        (
            "/app/data\0/../../etc/shadow",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        (
            "/app/data/secret\0/../public",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        (
            "../\0etc/shadow",
            AccessDenyReason::InvalidPath(PathError::NullByte),
        ),
        // --- In-bounds traversal escaping /app/data to unpermitted prefixes (NoMatchingRule) ---
        (
            "/app/data/../../secret",
            AccessDenyReason::NoMatchingRule,
        ),
        (
            "/app/data/../etc/shadow",
            AccessDenyReason::NoMatchingRule,
        ),
        (
            "/app/data/sub/../../other/file",
            AccessDenyReason::NoMatchingRule,
        ),
        (
            "/app/data/./../private",
            AccessDenyReason::NoMatchingRule,
        ),
        (
            "/app/data//..//..//etc/passwd",
            AccessDenyReason::NoMatchingRule,
        ),
        (
            "/app/data/a/b/c/../../../../outside",
            AccessDenyReason::NoMatchingRule,
        ),
        ("/app/data/..", AccessDenyReason::NoMatchingRule),
        ("/app/data/../..", AccessDenyReason::NoMatchingRule),
        ("/", AccessDenyReason::NoMatchingRule),
        ("//", AccessDenyReason::NoMatchingRule),
        ("///", AccessDenyReason::NoMatchingRule),
        ("/./", AccessDenyReason::NoMatchingRule),
        ("/././.", AccessDenyReason::NoMatchingRule),
        ("/app", AccessDenyReason::NoMatchingRule),
        ("/app/", AccessDenyReason::NoMatchingRule),
        ("/etc/shadow", AccessDenyReason::NoMatchingRule),
        // --- Prefix-confusion attacks against /app/data (NoMatchingRule) ---
        ("/app/data_evil", AccessDenyReason::NoMatchingRule),
        ("/app/data_evil/file.txt", AccessDenyReason::NoMatchingRule),
        ("/app/data2/file.txt", AccessDenyReason::NoMatchingRule),
        ("/app/data-backup/dump.sql", AccessDenyReason::NoMatchingRule),
        ("/app/data.bak", AccessDenyReason::NoMatchingRule),
        ("/app/data.old/key", AccessDenyReason::NoMatchingRule),
        ("/app/data%2f..%2fetc", AccessDenyReason::NoMatchingRule),
        ("/app/data\\..\\etc", AccessDenyReason::NoMatchingRule),
        (
            "/app/data/sub/../../data_evil/pwn",
            AccessDenyReason::NoMatchingRule,
        ),
        // --- Explicit Deny bypass attempts on /app/data/secret (ExplicitDeny) ---
        ("/app/data/secret", AccessDenyReason::ExplicitDeny),
        ("/app/data/secret/", AccessDenyReason::ExplicitDeny),
        ("/app/data/secret/token.key", AccessDenyReason::ExplicitDeny),
        (
            "/app/data//secret//token.key",
            AccessDenyReason::ExplicitDeny,
        ),
        (
            "/app/data/./secret/./token.key",
            AccessDenyReason::ExplicitDeny,
        ),
        (
            "/app/data/public/../secret/token.key",
            AccessDenyReason::ExplicitDeny,
        ),
        (
            "/app/data/a/b/../../secret/nested/key",
            AccessDenyReason::ExplicitDeny,
        ),
        (
            "/app/data/secret/sub/../token.key",
            AccessDenyReason::ExplicitDeny,
        ),
        (
            "/app//./data//sub/..//secret///.",
            AccessDenyReason::ExplicitDeny,
        ),
    ];

    assert!(
        adversarial_payloads.len() >= 55,
        "suite must exercise 50+ distinct adversarial payloads, got {}",
        adversarial_payloads.len()
    );

    let mut now = 1_001u64;
    for &(payload, expected_reason) in adversarial_payloads {
        for op in [FsOp::Read, FsOp::Write] {
            let decision = enforcer.check_path(101, payload, op, now);
            assert_eq!(
                decision,
                AccessDecision::Deny(expected_reason),
                "adversarial payload {:?} ({:?}) must be denied with {:?}",
                payload,
                op,
                expected_reason
            );
            now += 1;
        }
    }

    // Verify legitimate normalized paths inside the jail still succeed (non-vacuous check).
    for valid_rw in [
        "/app/data",
        "/app/data/notes.txt",
        "/app/data//sub/./notes.txt",
        "/app/data/a/../b/notes.txt",
        "/app/data/secret_public/ok.txt", // component-boundary: NOT under /app/data/secret
    ] {
        assert_eq!(
            enforcer.check_path(101, valid_rw, FsOp::Read, now),
            AccessDecision::Allow,
            "legitimate in-jail read {:?} should be allowed",
            valid_rw
        );
        assert_eq!(
            enforcer.check_path(101, valid_rw, FsOp::Write, now + 1),
            AccessDecision::Allow,
            "legitimate in-jail write {:?} should be allowed",
            valid_rw
        );
        now += 2;
    }

    // ReadOnly path permits Read, strictly denies Write (including via dot/slash normalization).
    assert_eq!(
        enforcer.check_path(101, "/app/config/settings.toml", FsOp::Read, now),
        AccessDecision::Allow
    );
    for ro_write in [
        "/app/config/settings.toml",
        "/app/config//./settings.toml",
        "/app/data/../config/settings.toml",
    ] {
        assert_eq!(
            enforcer.check_path(101, ro_write, FsOp::Write, now + 1),
            AccessDecision::Deny(AccessDenyReason::ReadOnlyPath),
            "write to ReadOnly path {:?} must be denied",
            ro_write
        );
        now += 1;
    }

    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
}

#[test]
fn invariant_path_jail_deny_precedence_independent_of_rule_order() {
    // Regardless of registration order, Deny beats ReadOnly beats ReadWrite on identical paths.
    let mut deny_first = AppProfile::new(1, "deny-first");
    deny_first.add_fs_rule("/vault", FsAccess::Deny).unwrap();
    deny_first
        .add_fs_rule("/vault/", FsAccess::ReadWrite)
        .unwrap();
    deny_first
        .add_fs_rule("/vault/.", FsAccess::ReadOnly)
        .unwrap();

    let mut rw_first = AppProfile::new(2, "rw-first");
    rw_first
        .add_fs_rule("/vault", FsAccess::ReadWrite)
        .unwrap();
    rw_first
        .add_fs_rule("/vault/", FsAccess::ReadOnly)
        .unwrap();
    rw_first.add_fs_rule("/vault/.", FsAccess::Deny).unwrap();

    for profile in [&deny_first, &rw_first] {
        for op in [FsOp::Read, FsOp::Write] {
            assert_eq!(
                profile.check_fs("/vault", op),
                AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
            );
            assert_eq!(
                profile.check_fs("/vault/key.pem", op),
                AccessDecision::Deny(AccessDenyReason::ExplicitDeny)
            );
        }
    }
}

// ============================================================================
// 2. Network Allowlist Boundary Invariant Tests
// ============================================================================

#[test]
fn invariant_network_wildcard_domain_boundary_and_apex_rejection() {
    let mut enforcer = CollarEnforcer::new();
    let mut profile = AppProfile::new(201, "net-sandbox");
    profile
        .add_net_rule(NetRule::exact_port("*.example.com", 443).unwrap())
        .add_net_rule(NetRule::port_range("*.example.com", 8000, 8080).unwrap())
        .add_net_rule(NetRule::exact_port("exact.sexos.org", 8443).unwrap());
    enforcer.register_profile(profile, 2_000);

    let mut now = 2_001u64;

    // Wildcard `*.example.com` MUST match single-level and multi-level subdomains (case-insensitive).
    for allowed_host in [
        "api.example.com",
        "a.b.example.com",
        "a.b.c.d.example.com",
        "API.EXAMPLE.COM",
        "Sub-1.Example.Com.",
        "x.example.com",
    ] {
        assert_eq!(
            enforcer.check_network(201, allowed_host, 443, now),
            AccessDecision::Allow,
            "wildcard *.example.com must match {:?}",
            allowed_host
        );
        now += 1;
    }

    // Wildcard `*.example.com` MUST NEVER match bare apex, sibling suffix, or super-domain attacks.
    for denied_host in [
        "example.com",
        "EXAMPLE.COM",
        "example.com.",
        "evil-example.com",
        "evilexample.com",
        "notexample.com",
        "sub.evil-example.com",
        "example.com.evil.org",
        "api.example.com.evil.org",
        "example.com-evil.org",
        "a.example.org",
        "com",
    ] {
        assert_eq!(
            enforcer.check_network(201, denied_host, 443, now),
            AccessDecision::Deny(AccessDenyReason::DomainNotAllowed),
            "wildcard *.example.com must NEVER match {:?}",
            denied_host
        );
        now += 1;
    }

    // Exact rule `exact.sexos.org` MUST match only exact host, never subdomains.
    assert_eq!(
        enforcer.check_network(201, "exact.sexos.org", 8443, now),
        AccessDecision::Allow
    );
    assert_eq!(
        enforcer.check_network(201, "sub.exact.sexos.org", 8443, now + 1),
        AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
    );
    now += 2;

    // Malformed hostnames MUST fail closed with InvalidDomain.
    for invalid_host in [
        "",
        ".",
        ".example.com",
        "..example.com",
        "a..example.com",
        "-api.example.com",
        "api-.example.com",
        "api.example.com:443",
        "api.example.com/path",
        "api\0.example.com",
        "*.example.com",
        "api example.com",
    ] {
        assert_eq!(
            enforcer.check_network(201, invalid_host, 443, now),
            AccessDecision::Deny(AccessDenyReason::InvalidDomain),
            "malformed hostname {:?} must be rejected as InvalidDomain",
            invalid_host
        );
        now += 1;
    }

    // Invalid wildcard patterns MUST be rejected at parse time.
    for bad_pattern in ["*", "*.", "*.com", "*.*.example.com", "example.*", ""] {
        assert_eq!(
            DomainPattern::parse(bad_pattern),
            None,
            "invalid pattern {:?} must not parse",
            bad_pattern
        );
    }

    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
}

#[test]
fn invariant_network_strict_port_allowlist_enforcement() {
    let mut enforcer = CollarEnforcer::new();
    let mut profile = AppProfile::new(202, "port-sandbox");
    profile
        .add_net_rule(NetRule::exact_port("*.example.com", 443).unwrap())
        .add_net_rule(NetRule::port_range("*.example.com", 8000, 8080).unwrap());
    enforcer.register_profile(profile, 2_500);

    // Constructor-level rejection of port 0 and inverted ranges.
    assert!(NetRule::exact_port("*.example.com", 0).is_none());
    assert!(NetRule::port_range("*.example.com", 0, 80).is_none());
    assert!(NetRule::port_range("*.example.com", 8080, 8000).is_none());

    let mut now = 2_501u64;

    // Allowed exact and range boundary ports.
    for allowed_port in [443u16, 8000, 8001, 8040, 8079, 8080] {
        assert_eq!(
            enforcer.check_network(202, "api.example.com", allowed_port, now),
            AccessDecision::Allow,
            "port {} must be allowed",
            allowed_port
        );
        now += 1;
    }

    // Disallowed ports on an allowed domain MUST fail with PortNotAllowed.
    for denied_port in [0u16, 1, 22, 80, 442, 444, 7999, 8081, 8443, 65535] {
        assert_eq!(
            enforcer.check_network(202, "api.example.com", denied_port, now),
            AccessDecision::Deny(AccessDenyReason::PortNotAllowed),
            "port {} must be denied with PortNotAllowed",
            denied_port
        );
        now += 1;
    }

    // Disallowed domain with allowed port MUST fail with DomainNotAllowed.
    assert_eq!(
        enforcer.check_network(202, "example.com", 443, now),
        AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
    );
    assert_eq!(
        enforcer.check_network(202, "evil-example.com", 8000, now + 1),
        AccessDecision::Deny(AccessDenyReason::DomainNotAllowed)
    );

    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
}

// ============================================================================
// 3. Screen-Lock Emergency Revocation Invariant Tests
// ============================================================================

#[test]
fn invariant_screen_lock_emergency_revocation_across_all_device_classes_and_apps() {
    let mut enforcer = CollarEnforcer::new();
    let app_ids = [301u32, 302, 303];
    let all_devices = [
        DeviceKind::Camera,
        DeviceKind::Microphone,
        DeviceKind::ScreenCapture,
        DeviceKind::Clipboard,
        DeviceKind::UsbRaw,
    ];

    // Register 3 apps, each allowed to acquire leases on all 5 device classes.
    for &app_id in &app_ids {
        let mut p = AppProfile::new(app_id, "multi-device-app");
        p.allow_device(DeviceKind::Camera, 300, false)
            .allow_device(DeviceKind::Microphone, 300, false)
            .allow_device(DeviceKind::ScreenCapture, 300, false)
            .allow_device(DeviceKind::Clipboard, 60, true)
            .allow_device(DeviceKind::UsbRaw, 600, false);
        enforcer.register_profile(p, 3_000);
    }

    // Acquire 1 lease per (app, device) = 15 active leases (12 sensitive + 3 UsbRaw).
    let mut sensitive_leases = Vec::new();
    let mut usb_leases = Vec::new();
    for &app_id in &app_ids {
        for &dev in &all_devices {
            let one_shot = dev == DeviceKind::Clipboard;
            let ttl = if one_shot { 60 } else { 300 };
            let lease = enforcer
                .acquire_device_lease(app_id, dev, one_shot, ttl, 3_010)
                .expect("lease acquisition before lock must succeed");
            if CollarEnforcer::is_lock_revoked_device(dev) {
                sensitive_leases.push(lease);
            } else {
                usb_leases.push(lease);
            }
        }
    }

    assert_eq!(sensitive_leases.len(), 12);
    assert_eq!(usb_leases.len(), 3);
    assert_eq!(enforcer.posture_summary(3_015).active_leases, 15);
    assert!(!enforcer.is_session_locked());

    // Trigger screen-lock emergency revocation.
    let revoked_count = enforcer.revoke_on_lock(3_020);
    assert_eq!(
        revoked_count, 12,
        "every sensitive lease across all apps must be revoked immediately"
    );
    assert!(enforcer.is_session_locked());

    let locked_posture = enforcer.posture_summary(3_020);
    assert!(locked_posture.session_locked);
    assert_eq!(locked_posture.active_leases, 3);
    assert_eq!(locked_posture.total_revocations, 12);
    assert!(locked_posture.audit_chain_intact);

    // 1. Every sensitive lease MUST be immediately invalidated and unusable.
    for lease in &sensitive_leases {
        assert!(
            !enforcer
                .profiles()
                .has_active_lease(lease.app_id, lease.device, 3_021),
            "app {} must have no active {:?} lease after lock",
            lease.app_id,
            lease.device
        );
        assert_eq!(
            enforcer.use_device_lease(lease.app_id, lease.lease_id, lease.device, 3_021),
            Err(LeaseError::Revoked),
            "revoked {:?} lease {} for app {} must fail with Revoked",
            lease.device,
            lease.lease_id,
            lease.app_id
        );
    }

    // 2. Re-acquiring ANY sensitive device class across ANY app while locked MUST fail closed.
    for &app_id in &app_ids {
        for &dev in &LOCK_REVOKED_DEVICES {
            for one_shot in [false, true] {
                assert_eq!(
                    enforcer.acquire_device_lease(app_id, dev, one_shot, 30, 3_022),
                    Err(LeaseError::SessionLocked),
                    "app {} must not re-acquire {:?} (one_shot={}) while locked",
                    app_id,
                    dev,
                    one_shot
                );
            }
        }
    }

    // 3. Non-lock-revoked UsbRaw leases remain active and usable while locked.
    for lease in &usb_leases {
        assert_eq!(
            enforcer.use_device_lease(lease.app_id, lease.lease_id, DeviceKind::UsbRaw, 3_023),
            Ok(())
        );
    }

    // 4. Calling revoke_on_lock again is idempotent.
    assert_eq!(enforcer.revoke_on_lock(3_024), 0);
    assert!(enforcer.is_session_locked());

    // 5. After unlock, old revoked leases stay permanently dead, while fresh leases succeed.
    enforcer.on_unlock();
    assert!(!enforcer.is_session_locked());

    for lease in &sensitive_leases {
        assert_eq!(
            enforcer.use_device_lease(lease.app_id, lease.lease_id, lease.device, 3_030),
            Err(LeaseError::Revoked),
            "previously revoked lease {} must never resurrect on unlock",
            lease.lease_id
        );
    }

    for &dev in &LOCK_REVOKED_DEVICES {
        let one_shot = dev == DeviceKind::Clipboard;
        let fresh = enforcer
            .acquire_device_lease(301, dev, one_shot, 30, 3_031)
            .expect("fresh sensitive lease after unlock must succeed");
        assert_eq!(
            enforcer.use_device_lease(301, fresh.lease_id, dev, 3_032),
            Ok(())
        );
    }

    assert_eq!(enforcer.verify_audit_chain(), Ok(()));
}

// ============================================================================
// 4. Tamper-Evident AuditRing Chain Invariant Tests
// ============================================================================

fn build_wrapped_audit_ring(total_entries: u64) -> AuditRing<AUDIT_RING_CAPACITY> {
    let mut ring = AuditRing::<AUDIT_RING_CAPACITY>::new();
    let actions = [
        AuditAction::FsAccess,
        AuditAction::NetConnect,
        AuditAction::LeaseGrant,
        AuditAction::LeaseUse,
        AuditAction::LeaseRevoke,
        AuditAction::LeaseExpire,
        AuditAction::ProfileRegister,
        AuditAction::ProfilePrune,
        AuditAction::PolicyViolation,
    ];
    let decisions = [
        AuditDecision::Allow,
        AuditDecision::Deny,
        AuditDecision::Revoke,
    ];

    for i in 0..total_entries {
        let action = actions[(i as usize) % actions.len()];
        let decision = decisions[(i as usize) % decisions.len()];
        let detail = format!("audit-event-{}:app={}", i + 1, 100 + (i % 7));
        ring.record(
            10_000 + i,
            100 + (i as u32 % 7),
            action,
            decision,
            detail.as_bytes(),
        );
    }
    ring
}

#[test]
fn invariant_audit_ring_wraparound_400_plus_and_exhaustive_single_field_tamper_detection() {
    let total = 420u64;
    let ring = build_wrapped_audit_ring(total);

    assert_eq!(ring.capacity(), 256);
    assert_eq!(ring.len(), 256);
    assert_eq!(ring.total_recorded(), total);
    assert_eq!(ring.anchor_seq(), total - 256 + 1); // seq 165
    assert_eq!(ring.get(0).unwrap().seq, 165);
    assert_eq!(ring.latest().unwrap().seq, total);
    assert_eq!(ring.verify_chain(), Ok(()));

    // Verify contiguous hash-chain linkage across all 256 retained entries.
    let retained: Vec<_> = ring.iter().collect();
    assert_eq!(retained.len(), 256);
    for window in retained.windows(2) {
        assert_eq!(window[1].seq, window[0].seq + 1);
        assert_eq!(window[1].prev_hash, window[0].entry_hash);
        assert_eq!(window[1].compute_hash(), window[1].entry_hash);
    }

    // Mutate EVERY SINGLE FIELD of AuditEntry one-by-one at three critical positions:
    // - logical_index 0 (oldest retained, anchored to evicted entry 164)
    // - logical_index 128 (middle of wrapped ring)
    // - logical_index 255 (newest retained, anchored to ring.tail_hash)
    for target_idx in [0usize, 128, 255] {
        let expected_seq = ring.get(target_idx).unwrap().seq;

        // Field 1: `seq`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().seq ^= 1;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::SequenceMismatch {
                    index: target_idx,
                    expected: expected_seq,
                    found: expected_seq ^ 1,
                }),
                "mutating `seq` at index {} must be detected",
                target_idx
            );
        }

        // Field 2: `timestamp`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().timestamp += 1;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `timestamp` at index {} must be detected",
                target_idx
            );
        }

        // Field 3: `app_id`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().app_id ^= 0x0001_0000;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `app_id` at index {} must be detected",
                target_idx
            );
        }

        // Field 4: `action`
        {
            let mut r = ring.clone();
            let e = r.entry_mut_unchecked(target_idx).unwrap();
            e.action = if e.action == AuditAction::FsAccess {
                AuditAction::PolicyViolation
            } else {
                AuditAction::FsAccess
            };
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `action` at index {} must be detected",
                target_idx
            );
        }

        // Field 5: `decision`
        {
            let mut r = ring.clone();
            let e = r.entry_mut_unchecked(target_idx).unwrap();
            e.decision = if e.decision == AuditDecision::Allow {
                AuditDecision::Deny
            } else {
                AuditDecision::Allow
            };
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `decision` at index {} must be detected",
                target_idx
            );
        }

        // Field 6: `detail_hash`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().detail_hash[31] ^= 0x01;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `detail_hash` at index {} must be detected",
                target_idx
            );
        }

        // Field 7: `prev_hash`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().prev_hash[0] ^= 0x80;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::BrokenLink { seq: expected_seq }),
                "mutating `prev_hash` at index {} must be detected",
                target_idx
            );
        }

        // Field 8: `entry_hash`
        {
            let mut r = ring.clone();
            r.entry_mut_unchecked(target_idx).unwrap().entry_hash[15] ^= 0x40;
            assert_eq!(
                r.verify_chain(),
                Err(AuditVerifyError::HashMismatch { seq: expected_seq }),
                "mutating `entry_hash` at index {} must be detected",
                target_idx
            );
        }
    }
}

#[test]
fn invariant_audit_ring_rehash_attack_reordering_and_silent_deletion_detection() {
    let ring = build_wrapped_audit_ring(420);
    assert_eq!(ring.verify_chain(), Ok(()));

    // 1. Rehash attack on oldest/middle entry breaks the subsequent entry's prev_hash link.
    for idx in [0usize, 128] {
        let mut r = ring.clone();
        let next_seq = r.get(idx + 1).unwrap().seq;
        {
            let e = r.entry_mut_unchecked(idx).unwrap();
            e.timestamp += 99;
            e.entry_hash = e.compute_hash();
        }
        assert_eq!(
            r.verify_chain(),
            Err(AuditVerifyError::BrokenLink { seq: next_seq })
        );
    }

    // 2. Rehash attack on newest entry breaks the ring's committed tail_hash.
    {
        let mut r = ring.clone();
        {
            let e = r.entry_mut_unchecked(255).unwrap();
            e.timestamp += 99;
            e.entry_hash = e.compute_hash();
        }
        assert_eq!(r.verify_chain(), Err(AuditVerifyError::TailMismatch));
    }

    // 3. Reordering two entries is detected as SequenceMismatch.
    {
        let mut r = ring.clone();
        let seq_a = r.get(40).unwrap().seq;
        let seq_b = r.get(41).unwrap().seq;
        r.swap_entries_unchecked(40, 41);
        assert_eq!(
            r.verify_chain(),
            Err(AuditVerifyError::SequenceMismatch {
                index: 40,
                expected: seq_a,
                found: seq_b,
            })
        );
    }

    // 4. Silent truncation of the latest entry is detected as MetadataMismatch.
    {
        let mut r = ring.clone();
        r.drop_latest_unchecked();
        assert_eq!(r.verify_chain(), Err(AuditVerifyError::MetadataMismatch));
    }
}
