# Wave 40 Lane 7 Handoff Ledger — Collar Zero-Drop Live Hotswap State Capsule

- **Date:** 2026-12-03
- **Wave / Lane:** Wave 40 / Lane 7 (`W40-L7`)
- **Branch:** `next-wave/w40-l7-collar-hotswap-state`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l7-browser-creative`
- **Status:** COMPLETE (0 warnings in `hotswap_state.rs`, 10/10 standalone `hotswap_state` tests PASS, 25/25 standalone `live_enforcer` tests PASS, 65/65 `cargo test` Collar tests PASS)

## Deliverables

1. `servers/collar/src/hotswap_state.rs` — Pure `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, integer-only (`+soft-float` safe) Collar zero-drop live `hotswap` state capsule:
   - **`PreservedCapGrant`** (`pd_id`, `cap_bits`, `expires_at_ms`, `revoked`): preserves active least-privilege capability grants and prunes expired or revoked grants on hydrate.
   - **`PreservedTaintMark` & `TaintMarkState`** (`Clean`, `LocalWorkspace`, `Tainted`): monotonic `AiAgentGuard` taint preservation across `hotswap` — never lowers a `Tainted` mark to `Clean` or `LocalWorkspace`, including when merged against supervisor-pinned prior taint marks.
   - **`PreservedAuditTip`** (`last_seq`, `last_entry_hash`): tamper-evident FIPS 180-4 SHA-256 audit ring tip matching `servers/collar/src/audit_ring.rs` (`sexos.collar.audit.v1`) so the replacement Collar instance continues the exact hash chain with zero gap.
   - **`CollarHotswapCapsule`**, **`export_collar_state`**, **`hydrate_collar_state`**, **`hydrate_collar_state_with_prior`**, **`hydrate_collar_bytes`**, **`verify_zero_capability_inflation`**:
     - Canonical little-endian wire encoding (`SXCLHSW1` v1) with bounds-checked decoding and constant-time SHA-256 verification.
     - **Zero-Capability-Inflation Proof**: verifies `cap_bits_digest` before/after, refuses clock rollback that could resurrect expired grants, and proves every hydrated PD's effective `cap_bits` is a strict subset of its exported active `cap_bits`.
     - **Fail-Closed Default**: any corrupt wire payload, SHA-256 tamper, `cap_bits_digest` mismatch, broken audit tip, or clock rollback locks `CollarLiveState` into `fail_closed = true`, denying all non-baseline capability requests until explicitly re-authorized while still preserving prior `Tainted` marks.
2. `servers/collar/src/live_enforcer.rs` — Mounted `#[path = "hotswap_state.rs"] pub mod hotswap_state;` and wired dual standalone (`rustc --test`) + crate (`cargo test`) module imports cleanly.
3. `docs/handoff/ledger/2026-12-03-w40-l7-collar-hotswap-state.md` — This handoff ledger.

## Unit Test Coverage (`hotswap_state::tests`)

1. `test_01_active_grant_preservation_and_expired_revoked_pruning` — Verifies active grant retention and automatic pruning of pre-export expired, in-flight expired, and revoked grants.
2. `test_02_zero_capability_inflation_digest_match_and_inflation_rejection` — Verifies exact `cap_bits_digest` match, subset proof, inflation detection (`CapabilityInflationDetected`), and fail-closed rejection on forged `cap_bits_digest` mismatch (`CapBitsDigestMismatch`).
3. `test_03_monotonic_taint_preservation_never_lowers_tainted_to_clean` — Verifies live taint escalation and cross-swap monotonic merge with supervisor-pinned prior `Tainted` marks.
4. `test_04_unbroken_sha256_audit_chain_continuity_across_hotswap` — Proves entry `seq + 1` appended after binary capsule round-trip produces the byte-for-byte identical SHA-256 hash chain as an uninterrupted Collar instance.
5. `test_05_corrupt_capsule_triggers_fail_closed_denying_non_baseline_until_reauthorized` — Verifies truncated capsule fails closed, denies all non-baseline requests, allows baseline recovery bit, preserves prior `Tainted` marks, and requires explicit `reauthorize()`.
6. `test_06_single_bit_sha256_tamper_refused_across_payload` — Verifies 1-bit flip in payload or trailing SHA-256 tag triggers fail-closed `CapsuleTampered`.
7. `test_07_clock_rollback_refused_to_prevent_expired_grant_resurrection` — Verifies `now_ms < exported_at_ms` fails closed with `ClockRollback`.
8. `test_08_wire_roundtrip_invalid_magic_version_and_broken_audit_tip_rejected` — Verifies canonical wire round-trip and fail-closed rejection of invalid magic, unsupported version, trailing bytes, and malformed audit tip.
9. `test_09_multi_generation_chained_hotswaps_preserve_invariants` — Exercises 3 consecutive live Collar `hotswap` generations with continuous audit chaining, monotonic taint, and time-based grant pruning.
10. `test_10_sha256_nist_fips_180_4_known_answer_vectors` — Validates built-in pure-Rust SHA-256 against NIST FIPS 180-4 vectors (`""`, `"abc"`).

## Verification Evidence

```text
$ rustc --edition=2021 --test -D warnings servers/collar/src/hotswap_state.rs -o /tmp/w40_l7_test && /tmp/w40_l7_test
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

$ rustc --edition=2021 --test servers/collar/src/live_enforcer.rs -o /tmp/w40_l7_enforcer && /tmp/w40_l7_enforcer
test result: ok. 25 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

$ (cd servers/collar && cargo test)
test result: ok. 58 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
tests/formal_zero_trust.rs: 7 passed; 0 failed
```
