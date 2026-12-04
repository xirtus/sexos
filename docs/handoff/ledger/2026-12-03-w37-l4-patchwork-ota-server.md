# Wave 37 Lane 4 — Patchwork Signed A/B `hotswap` Delta OTA Feed & Anti-Rollback Verifier

- **Date:** 2026-12-03
- **Lane:** W37-L4
- **Branch:** `next-wave/w37-l4-patchwork-ota-server`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Scope:** `servers/patchwork/src/ota_delta_server.rs`, `servers/patchwork/src/lib.rs`, `docs/handoff/ledger/2026-12-03-w37-l4-patchwork-ota-server.md`

## Summary

Implemented Patchwork's **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`** Signed A/B `hotswap` Delta OTA Feed & Anti-Rollback Verifier in `servers/patchwork/src/ota_delta_server.rs` and wired `pub mod ota_delta_server;` into `servers/patchwork/src/lib.rs`:

1. **Core Exported Types:** `OtaFeedClient`, `OtaChannel` (`Stable`, `Beta`, `Canary`), `SignedOtaManifest`, `DeltaChunkPlan`, `DeltaChunk` (`CopyFromSlotA` | `PatchDeltaBytes`), and `SlotHealthController` (alongside `BootSlot`, `SlotState`, `SlotMetadata`, `BootOutcome`, `TrustedOtaKey`, `OtaKeyStatus`, `ManifestSignature`, `VerifiedManifestReceipt`, `StagedHotswapArtifact`, and `OtaError`).
2. **Signed OTA Manifest Verification & Strict Monotonic Anti-Rollback:** Pure-Rust FIPS 180-4 SHA-256 + RFC 2104 HMAC-SHA256 signature tags with domain separation (`SXOTA\x01MF`, `SXOTA\x01PL`, `SXOTA\x01SIG`), constant-time 32-byte tag comparison, M-of-N threshold quorum with duplicate-signer prevention, key revocation/epoch expiry checks, channel matching, and strict monotonic `security_epoch` anti-rollback refusing any downgrade (`manifest.security_epoch < current_epoch`).
3. **Verified Chunked Delta Patching (`SlotA` -> `SlotB`):** `DeltaChunkPlan::from_images` plans coalesced `CopyFromSlotA` blocks and per-chunk SHA-256-guarded `PatchDeltaBytes` blocks. `DeltaChunkPlan::apply_to_standby` validates source image SHA-256, per-chunk SHA-256, strict output size caps, and final reconstructed standby image SHA-256 before `SlotB` is ever marked bootable for `Reboot`.
4. **A/B `SlotHealthController` & Automatic 3-Strike Rollback:** Tracks `boot_attempts` (default max 3) across `SlotA` / `SlotB`. Promotes the staged standby slot to `Healthy` and latches the anti-rollback `current_epoch` upon the first clean userspace health-check after `Reboot`, or automatically marks the failed standby slot `Unbootable` and rolls back to the `Healthy` fallback slot (`SlotA`) upon 3 failed boots.

## Verification

- `rustc --edition=2021 --test -D warnings servers/patchwork/src/ota_delta_server.rs -o /tmp/w37_l4_test && /tmp/w37_l4_test`: **0 warnings, 10/10 passed**.
- `rustc --edition=2021 --crate-type=lib -D warnings servers/patchwork/src/lib.rs -o /tmp/libpatchwork_w37_l4.rlib`: **0 warnings, PASS** (strict `#![no_std]` + `alloc` + `#![forbid(unsafe_code)]`).
- `rustc --edition=2021 --test -D warnings servers/patchwork/src/lib.rs -o /tmp/w37_l4_lib_test && /tmp/w37_l4_lib_test`: **0 warnings, 10/10 passed**.

## Files Touched

- `servers/patchwork/src/ota_delta_server.rs` (created)
- `servers/patchwork/src/lib.rs` (created, wired `pub mod ota_delta_server;`)
- `docs/handoff/ledger/2026-12-03-w37-l4-patchwork-ota-server.md` (created)
