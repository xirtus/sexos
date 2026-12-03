# Wave 27, Lane 6 — SexPkg Content-Addressed Build Cache & Lockfile SBOM Auditor

- **Branch**: `next-wave/w27-l6-sexpkg-build-cache`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `crates/sex-pkg/src/{build_cache.rs,lockfile_audit.rs,lib.rs}`, `docs/handoff/ledger/2026-12-02-w27-l6-sexpkg-build-cache.md`

## Summary of Changes

1. **Content-Addressed Incremental Build Artifact Cache (`crates/sex-pkg/src/build_cache.rs`)**:
   - `#![no_std]` + `alloc` implementation of `BuildArtifactCache`, `BuildFingerprint`, `BuildInputs`, `CachedArtifact`, `CacheError`, and `CacheStats`.
   - Computes domain-separated canonical SHA-256 input-graph fingerprints over `(compiler_version, target_triple, flags, sorted_source_hashes, sorted_dep_fingerprints)` with length-prefixed framing and hex encoding/decoding helpers.
   - Enforces a bounded byte-budget with deterministic LRU eviction, tracks `hits`, `misses`, `evictions`, `corruptions_detected`, `bytes_saved`, and `hit_rate()`, and verifies stored payload SHA-256 digests on every read (purging tampered artifacts and returning `CacheError::IntegrityMismatch`).
   - Added 5 unit tests covering canonical determinism & order-independence, per-axis fingerprint sensitivity, LRU byte-budget eviction & telemetry, corrupted-artifact rejection/purging, and in-place fingerprint replacement.

2. **Lockfile Security Auditor & CycloneDX-Lite SBOM Exporter (`crates/sex-pkg/src/lockfile_audit.rs`)**:
   - `#![no_std]` + `alloc` implementation of `LockfileAuditor`, `LockedCrate`, `AdvisoryRule`, `Severity`, `LicensePolicy`, `AuditFinding`, and `AuditReport`.
   - Evaluates SPDX license expressions (`OR`, `AND`, `/`, and parenthesized expressions) against an allowlist (`LicensePolicy::default_permissive` allows `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`), matches inclusive/exclusive security advisory version ranges, flags yanked crates, and detects duplicate-major dependency bloat (including `0.x` breaking minors).
   - Emits a compact, deterministic, JSON-escaped CycloneDX 1.5-lite JSON SBOM (`export_cyclonedx_json`) with `bom-ref`, `purl`, SPDX `licenses`, SHA-256 `hashes`, and `dependencies` graph.
   - Added 5 unit tests covering SPDX allowlist/boolean evaluation, forbidden license + yanked + advisory + duplicate-major detection, clean lockfile audits, deterministic CycloneDX-lite JSON export, and `0.x` duplicate-major bloat + JSON string escaping.

3. **Crate Exports (`crates/sex-pkg/src/lib.rs`)**:
   - Exported `pub mod build_cache;` and `pub mod lockfile_audit;`.

## Verification Results

- `RUSTFLAGS="-D warnings" cargo test --locked -p sex-pkg`: **PASS** (25 passed, 0 failed; 15 existing + 10 new tests; 0 new warnings)
- `cargo test --locked -p sex-pkg`: **PASS** (25 passed, 0 failed)
