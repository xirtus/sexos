# Wave 13, Lane 9 — Collar Zero-Trust App Profiles & Tamper-Evident Audit Ring

- **Branch**: `next-wave/w13-l9-collar-sandbox-profiles`
- **Exclusive write scope**: `servers/collar/src/`, `docs/handoff/ledger/2026-12-02-w13-l9-collar-sandbox-profiles.md`
- **Status**: COMPLETE

---

## Summary of Changes

1. **`servers/collar/src/app_profiles.rs`** (`#![no_std]` + `alloc`):
   - Declarative zero-trust app capability profile engine (`AppProfile`, `ProfileRegistry`).
   - **Filesystem path-jail rules** (`FsAccess::{ReadOnly, ReadWrite, Deny}`, `FsRule`, `normalize_path`): canonicalizes `..`/`.`/duplicate slashes, rejects empty/relative/NUL/root-escape paths, enforces component-boundary longest-prefix matching, breaks identical-path ties toward the most restrictive rule, and fails closed by default.
   - **Network domain/port allowlists** (`DomainPattern::{Exact, Wildcard}`, `PortSpec::{Exact, Range}`, `NetRule`, `normalize_domain`): ASCII case-insensitive DNS matching with strict subdomain wildcard boundaries (`*.example.com` matches `sub.example.com` and `a.b.example.com`, never bare `example.com` or `evil-example.com`).
   - **Device leases** (`DeviceKind::{Camera, Microphone, Clipboard, ScreenCapture, UsbRaw}`, `DevicePolicy`, `DeviceLease`): one-shot (atomic single-use consumption) and time-bounded leases with per-profile eligibility, TTL bounds, explicit revocation, and profile-prune revocation.

2. **`servers/collar/src/audit_ring.rs`** (`#![no_std]`, zero heap allocation):
   - Fixed-capacity tamper-evident hash-chained security audit ring (`AuditRing<const N: usize>`, `AuditEntry`, `AuditAction`, `AuditDecision`, `AuditVerifyError`).
   - Embedded pure-`core` FIPS 180-4 SHA-256 (`Sha256`, `sha256`) chaining every entry's `entry_hash` from `prev_hash` (`GENESIS_HASH` for seq 1, advancing an eviction anchor on wrap-around).
   - `verify_chain()` verifies metadata consistency, strict sequence continuity, cryptographic `prev_hash` linkage, per-entry digest integrity, and `tail_hash` consistency—detecting in-place tampering, rehashed forgery, reordering, and silent deletion both before and after ring wrap-around.

3. **Module Wiring**:
   - Wired `pub mod app_profiles;` and `pub mod audit_ring;` (with public re-exports) into `servers/collar/src/lib.rs`.
   - Wired `mod app_profiles;` and `mod audit_ring;` into `servers/collar/src/main.rs`.

---

## Verification

- `rustc --edition=2021 --test servers/collar/src/app_profiles.rs`: **6 passed, 0 failed, 0 warnings**
- `rustc --edition=2021 --test servers/collar/src/audit_ring.rs`: **4 passed, 0 failed, 0 warnings**
- `cargo test --lib` (in `servers/collar`): **28 passed, 0 failed, 0 warnings** (18 existing + 10 new)
- `cargo check --target ../../x86_64-sex.json --features ring3 -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` (in `servers/collar`): **PASS (0 warnings)**
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **6 passed, 0 failed**
- `python3 scripts/tests/test_service_recovery_matrix.py`: **16 passed, 0 failed**
