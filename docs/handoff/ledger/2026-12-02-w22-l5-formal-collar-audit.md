# Wave 22, Lane 5 — Formal Collar Zero-Trust Sandbox & Audit-Chain Proofs

- **Date**: 2026-12-02
- **Branch**: `next-wave/w22-l5-formal-collar-audit`
- **Scope**: `servers/collar/src/audit_ring.rs`, `servers/collar/tests/formal_zero_trust.rs`, `docs/handoff/ledger/2026-12-02-w22-l5-formal-collar-audit.md`

## Deliverables

1. **Formal Zero-Trust & Audit-Chain Integration Suite (`servers/collar/tests/formal_zero_trust.rs`)** — **7 proof tests**:
   - **Path-Jail Escape Impossibility Proof** (`proof_path_jail_escape_impossibility_50_plus_adversarial_payloads`, `proof_path_jail_deny_precedence_independent_of_rule_order`):
     - Exercises **58 distinct adversarial payloads** (both `FsOp::Read` and `FsOp::Write` = 116 denied checks) covering relative paths (`../`, `..`, `../../etc/shadow`), root-climbing traversals (`/../../etc/shadow`, `/app/data/../../../etc/shadow`, `///..//..//etc/shadow`), null-byte injections (`\0`, `/app/data\0/../../etc/shadow`), in-bounds escape traversals (`/app/data/../../secret`, `//`, `/./`), prefix-confusion (`/app/data_evil`, `/app/data2`, `/app/data.bak`), and explicit `Deny` bypass attempts on `/app/data/secret`.
     - Proves `Deny` precedence over `ReadOnly` and `ReadWrite` regardless of rule registration order, while confirming legitimate normalized in-jail paths remain accessible.
   - **Network Allowlist Boundary Proof** (`proof_network_wildcard_domain_boundary_and_apex_rejection`, `proof_network_strict_port_allowlist_enforcement`):
     - Proves `*.example.com` matches `api.example.com`, `a.b.example.com`, multi-level subdomains, and case-folded/trailing-dot forms, while rejecting bare apex `example.com`, sibling suffixes (`evil-example.com`, `evilexample.com`), super-domains (`example.com.evil.org`, `api.example.com.evil.org`), malformed hostnames (`InvalidDomain`), and invalid wildcard patterns (`*`, `*.com`, `*.*.example.com`).
     - Proves strict exact-port (`443`) and range (`8000..=8080`) enforcement with `PortNotAllowed` vs `DomainNotAllowed` separation and rejection of port `0` / inverted ranges.
   - **Screen-Lock Emergency Revocation Proof** (`proof_screen_lock_emergency_revocation_across_all_device_classes_and_apps`):
     - Acquires 15 active leases across all 5 `DeviceKind` classes (`Camera`, `Microphone`, `ScreenCapture`, `Clipboard`, `UsbRaw`) across 3 apps (12 sensitive + 3 `UsbRaw`).
     - Invokes `CollarEnforcer::revoke_on_lock` and proves 100% (12/12) of sensitive leases are immediately invalidated (`LeaseError::Revoked`), cannot be re-acquired while locked (`LeaseError::SessionLocked`), stay permanently dead after `on_unlock()`, while `UsbRaw` remains intact and `verify_audit_chain() == Ok(())`.
   - **Tamper-Evident `AuditRing` Chain Proof** (`proof_audit_ring_wraparound_400_plus_and_exhaustive_single_field_tamper_detection`, `proof_audit_ring_rehash_attack_reordering_and_silent_deletion_detection`):
     - Records 420 entries into the 256-slot `AuditRing<256>` past wraparound (`anchor_seq == 165`, `len == 256`), verifies `verify_chain() == Ok(())`, and mutates all 8 `AuditEntry` fields (`seq`, `timestamp`, `app_id`, `action`, `decision`, `detail_hash`, `prev_hash`, `entry_hash`) one-by-one at oldest (`0`), middle (`128`), and newest (`255`) slots (24/24 single-field mutations detected).
     - Proves rehash attacks (`BrokenLink` / `TailMismatch`), slot reordering (`SequenceMismatch`), and silent truncation (`MetadataMismatch`) are all detected after wraparound.

2. **Test-Only Fault-Injection Exposure (`servers/collar/src/audit_ring.rs`)**:
   - Exposed `AuditRing::{entry_mut_unchecked, swap_entries_unchecked, drop_latest_unchecked}` as `#[doc(hidden)] pub fn` so external integration proofs can inject zero-UB single-field mutations against the private ring buffer.

## Verification Results

- `cd servers/collar && cargo test --test formal_zero_trust`: **PASS** (7 passed, 0 failed, 0 warnings).
- `cd servers/collar && cargo test --lib`: **PASS** (33 passed, 0 failed, 0 warnings).
