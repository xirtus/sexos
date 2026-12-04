# Wave 38 Lane 5 — Live SexOS App Store SBOM, Signed Manifest & Collar Permission Preview UI

- **Date:** 2026-12-03
- **Lane:** W38-L5
- **Branch:** `next-wave/w38-l5-store-sbom-ui`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope:** `apps/store/src/sbom_store_ui.rs`, `apps/store/src/main.rs`, `docs/handoff/ledger/2026-12-03-w38-l5-store-sbom-ui.md`

## Summary

Implemented the **`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`** Live SexOS App Store (Patchwork) SBOM, Signed Manifest & Collar Permission Preview UI in `apps/store/src/sbom_store_ui.rs` and wired `pub mod sbom_store_ui;` into `apps/store/src/main.rs`:

1. **Core Exported Types:** `StoreSbomUi`, `PackageListing`, `SbomBadge`, `CollarPermissionPreview`, `StoreAction` (alongside `SignatureStatus`, `AdvisorySeverity`, `CollarCapability`, `PreviewOperation`, `StoreUiError`, `ActionReceipt`, and `format_byte_size`).
2. **Ed25519 Signature Status & Tamper Refusal:** Displays `SignatureStatus` (`Verified` | `Unverified` | `Tampered`) on catalog cards and detail views, and strictly refuses both Collar preview staging and `graft`/`hotswap` execution for any `Tampered` package (`StoreUiError::TamperedSignatureRefused`).
3. **SPDX SBOM, CVE Badges & Content-Addressed Dedup Telemetry:** Renders SPDX license summaries, component counts, manifest SHA-256 prefixes, CVE/advisory severity badges, and per-package + cumulative content-addressed cache deduplication savings (`bytes_saved_by_dedup` and savings percentage).
4. **Explicit Collar Capability Preview & Lifecycle Actions:** Stages explicit least-privilege previews for `+net`, `+storage`, `+camera`, `+mic`, and `+x9` before `graft` (and before capability-expanding `hotswap`), rejects granting unrequested capabilities (`UnrequestedCapabilityGranted`), supports search/category filtering, `graft`, `prune` with clean Collar capability revocation + audit logging, and atomic `hotswap` with canonical `Reboot` notices.

## Verification

- `rustc --edition=2021 --test -D warnings apps/store/src/sbom_store_ui.rs -o /tmp/w38_l5_test && /tmp/w38_l5_test`: **0 warnings, 8/8 passed**.
  - `test_verified_package_graft_flow`
  - `test_tampered_signature_strictly_refused`
  - `test_spdx_sbom_and_cve_badge_rendering`
  - `test_collar_permission_preview_and_explicit_approval_gating`
  - `test_prune_revokes_collar_capabilities_cleanly`
  - `test_hotswap_atomic_upgrade_and_capability_delta_gate`
  - `test_dedup_savings_telemetry_and_search_category_filtering`
  - `test_canonical_terminology_audit`
- `cargo check -p store --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **0 warnings in `store`, PASS**.

## Files Touched

- `apps/store/src/sbom_store_ui.rs` (created)
- `apps/store/src/main.rs` (wired `pub mod sbom_store_ui;`)
- `docs/handoff/ledger/2026-12-03-w38-l5-store-sbom-ui.md` (created)
