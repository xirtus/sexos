# Wave 14, Lane 9 — Patchwork Binary Delta Hotswap & Trust-Store Verifier

- **Branch**: `next-wave/w14-l9-patchwork-delta-hotswap`
- **Exclusive write scope**: `apps/store/src/`, `docs/handoff/ledger/2026-12-02-w14-l9-patchwork-delta-hotswap.md`
- **Status**: COMPLETE

---

## Summary of Changes

1. **Binary Delta Patcher (`apps/store/src/delta_patch.rs`)**:
   - Pure `#![no_std]` + `alloc` module with zero external crate dependencies (includes self-contained FIPS 180-4 SHA-256).
   - Wire format: fixed 86-byte `SXDP` v1 header (`magic`, `version`, `source_sha256`, `target_sha256`, `source_size`, `target_size`) + LEB128 varint-encoded compact op stream (`Copy { src_off, len }`, `Add { src_off, diff }`, `Insert(Vec<u8>)`).
   - `compute_delta` combines a sequential continuation fast-path with an 8-byte anchor hash table to emit `Copy` for identical runs, `Add` for compact in-place diffs, and `Insert` for literal additions.
   - `apply_delta` / `apply_delta_bounded` / `apply_delta_bytes` enforce exact pre-image (`source_sha256`), source size, strict `max_target_bytes` bounds, and exact post-image (`target_sha256`) verification before returning a `HotswapArtifact`.

2. **Package Manifest Trust-Store & Anti-Rollback Verifier (`apps/store/src/sig_verify.rs`)**:
   - Pure `#![no_std]` + `alloc` module implementing `TrustStore`, `ReleaseKey`, `KeyStatus` (`Active` / `Revoked` / `Expired`), `PackageManifest`, `ManifestSignature`, `SignedManifest`, `HotswapReceipt`, and `VerifyError`.
   - Supports key lifecycle management and atomic `rotate_key`, epoch-based automatic key expiry, M-of-N threshold approval (e.g. 2-of-3 release keys) with duplicate-signer rejection, canonical length-prefixed `SXMF` v1 manifest digest verification, monotonic global + per-package security-epoch anti-rollback enforcement, and atomic `hotswap` staging receipts with `rollback_staged_hotswap`.

3. **Module Wiring (`apps/store/src/main.rs`)**:
   - Wired `mod delta_patch;` and `mod sig_verify;` into `apps/store/src/main.rs`.

---

## Verification

- `rustc --edition=2021 --test apps/store/src/delta_patch.rs`: **6 passed, 0 failed** (NIST FIPS 180-4 SHA-256 vectors, >=95% delta compression savings round-trip, corrupted source SHA-256 rejection, corrupted patch/target SHA-256 rejection, strict target-size bounds & wire validation, empty/identical binaries).
- `rustc --edition=2021 --test apps/store/src/sig_verify.rs`: **4 passed, 0 failed** (2-of-3 threshold approval & duplicate signer rejection, revoked/expired key rejection & key rotation, security-epoch rollback & digest/signature tamper rejection, invalid threshold/duplicate/unknown key checks).
- `rustc --edition=2021 --test apps/store/src/graft_resolver.rs`: **12 passed, 0 failed** (regression check).
- `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p store`: **PASS** (0 warnings in `store`).
- `python3 scripts/tests/test_ui_naming_guardrails.py`: **6 passed, 0 failed**.
