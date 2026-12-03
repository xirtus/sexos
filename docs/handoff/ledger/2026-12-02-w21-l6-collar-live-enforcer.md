# Wave 21 Lane 6 — Collar Zero-Trust Live Enforcer

- **Date**: 2026-12-02
- **Branch**: `next-wave/w21-l6-collar-live-enforcer`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Scope**: `servers/collar/`

## Summary

Implemented the unified `#![no_std]` + `alloc` Collar zero-trust live enforcer in `servers/collar/src/live_enforcer.rs`, exported it from `servers/collar/src/lib.rs`, and wired it into the Ring-3 Collar entrypoint (`servers/collar/src/main.rs`):

1. **`CollarEnforcer` & `SecurityPostureSummary`** (`servers/collar/src/live_enforcer.rs`):
   - Wires `ProfileRegistry` (path jails, domain/port allowlists, one-shot/time-bounded device leases) with `AuditRing<256>` (SHA-256 hash-chained tamper-evident audit log).
   - Every access check (`check_path`, `check_network`, `acquire_device_lease`, `use_device_lease`) atomically evaluates the app's profile, appends a hash-chained `AuditEntry`, and updates live allow/deny/revocation counters.
   - `revoke_on_lock(now_secs)` marks the session locked, immediately revokes all active `Camera`, `Microphone`, `ScreenCapture`, and `Clipboard` leases across all apps, audits each revocation, and blocks re-acquisition of lock-sensitive devices with `LeaseError::SessionLocked` until `on_unlock()`.
   - `posture_summary(now_secs)` returns `SecurityPostureSummary` (`total_allows`, `total_denials`, `total_revocations`, `active_leases`, `registered_profiles`, `audit_entries_total`, `audit_entries_retained`, `audit_chain_intact`, `audit_tail_hash`, `session_locked`) for Silk-Shell and Monitor.
2. **Profile Registry Helpers** (`servers/collar/src/app_profiles.rs`):
   - Added `LeaseError::SessionLocked`, `ProfileRegistry::leases`, `ProfileRegistry::active_lease_count`, and `ProfileRegistry::revoke_active_leases_for_devices`.
3. **Ring-3 Wiring** (`servers/collar/src/main.rs`):
   - Instantiated static BSS-backed `CollarEnforcer` (keeping the 256-entry audit ring off the Ring-3 stack), wired `OP_APP_EXIT` profile/lease pruning, `OP_COLLAR_SESSION_LOCK` emergency lease revocation, and `OP_COLLAR_SESSION_UNLOCK`.

## Verification

- `cargo test --lib` in `servers/collar/`: **33 passed, 0 failed, 0 warnings** (28 existing + 5 new end-to-end integration tests in `live_enforcer::tests`)
- `cargo check --target ../../x86_64-sex.json --features ring3 -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem` in `servers/collar/`: **PASS (0 warnings)**
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **6/6 PASS**
