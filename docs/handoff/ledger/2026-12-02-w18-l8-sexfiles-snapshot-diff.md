# Wave 18, Lane 8 — SexFiles CoW Snapshot Diff Stream & Storage Quota Guard

- **Branch**: `next-wave/w18-l8-sexfiles-snapshot-diff`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Write Scope**: `servers/sexfiles/src/{snapshot_diff.rs,quota_guard.rs,lib.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w18-l8-sexfiles-snapshot-diff.md`

## Summary of Changes

1. **CoW Snapshot Tree Differ & Incremental Send/Receive Stream (`servers/sexfiles/src/snapshot_diff.rs`)**:
   - Implemented `#![no_std]` + `alloc` `SnapshotTree` and `SnapshotInode` with normalized, non-overlapping, automatically coalesced byte extents and canonical `tree_sha256()` digests.
   - Implemented minimal extent-level delta computation (`diff_snapshots`) producing `SnapshotDiffOp::{CreateInode, DeleteInode, RenameInode, WriteExtent, PunchHole, SetMeta}`, skipping unchanged CoW byte ranges and trimming identical leading/trailing bytes within modified extents.
   - Implemented self-describing binary send/receive stream codec (`encode_send_stream`, `decode_send_stream`, `apply_send_stream`, `apply_diff_ops`) with dual integrity verification: FNV-1a 64-bit header/stream checksums and a pure-Rust FIPS 180-4 SHA-256 digest trailer.
   - Added 6 host unit tests covering NIST SHA-256 vectors, identical-snapshot empty diffs, full 6-op diff/encode/decode/apply exact tree convergence, multi-hop incremental chains, corrupted/truncated/trailing/mismatched stream rejection, and inode kind replacement.

2. **Per-Principal Storage Quota & Write-Amplification Guard (`servers/sexfiles/src/quota_guard.rs`)**:
   - Implemented `#![no_std]` + `alloc` `QuotaGuard`, `QuotaLimits { soft_bytes, hard_bytes, max_inodes, max_iops_burst }`, and `QuotaDecision::{Allow, AllowWithSoftWarn, DenyQuotaExceeded, DenyRateLimited}`.
   - Implemented atomic two-phase reservation accounting (`reserve` / `reserve_with_iops` -> `commit` / `commit_full` / `rollback`, plus `release`), optional global pool hard cap across all principals, and fixed-point write-amplification telemetry (`write_amplification_x100`).
   - Implemented integer-only millisecond-granularity token-bucket IOPS rate limiter so runaway apps cannot exhaust disk space or thrash NVMe endurance.
   - Added 7 host unit tests covering soft-warn vs hard-deny byte quotas, independent inode ceiling enforcement, atomic reserve/partial-commit/rollback, over-commit rejection, token-bucket burst limiting & refill, global pool cap isolation, and invalid-limit / underflow rejection.

3. **Module Wiring (`servers/sexfiles/src/lib.rs`, `servers/sexfiles/src/main.rs`)**:
   - Exported `pub mod snapshot_diff;` and `pub mod quota_guard;` in `lib.rs` and declared both modules in `main.rs`.

## Verification Results

- Host unit tests (`rustc --edition=2021 --test`): **PASS**
  - `servers/sexfiles/src/snapshot_diff.rs`: **6/6 passed**, 0 failed, 0 warnings.
  - `servers/sexfiles/src/quota_guard.rs`: **7/7 passed**, 0 failed, 0 warnings.
- `bash scripts/sexfiles_page_cache_host_gate.sh`: **PASS** (**14/14 passed**).
- `cargo +nightly check -p sexfiles --target x86_64-sex.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 errors, 0 warnings in `snapshot_diff.rs` and `quota_guard.rs`).
