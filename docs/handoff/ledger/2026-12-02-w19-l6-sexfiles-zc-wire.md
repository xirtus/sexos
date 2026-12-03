# Wave 19, Lane 6 — SexFiles Unified Zero-Copy I/O Pipeline Wiring

- **Branch**: `next-wave/w19-l6-sexfiles-zc-wire`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `servers/sexfiles/src/{io_pipeline.rs,lib.rs,main.rs}`, `docs/handoff/ledger/2026-12-02-w19-l6-sexfiles-zc-wire.md`

## Summary of Changes

1. **Unified Zero-Copy I/O Pipeline (`servers/sexfiles/src/io_pipeline.rs`)**:
   - Implemented `#![no_std]` + `alloc` `SexFilesIoPipeline`, `IoPipelineConfig`, `IoPipelineStats`, `IoPipelineError`, `WriteOutcome`, and `ReadOutcome` wiring all five `sexfiles` storage-plane modules cleanly without duplicating logic:
     - `quota_guard::QuotaGuard`: pre-flight write admission & token-bucket IOPS rate limiting using atomic `reserve` -> `commit` (refunding bytes saved by compression) and `rollback` on any post-reserve failure, plus `release` on overwrites and `punch_hole`.
     - `compress`: LZ4-lite block compression (`compress_block_with_config`) with automatic `BlockMode::Raw` incompressible bypass and bounded `decompress_block`.
     - `crypto_extent`: in-place RFC 8439 ChaCha20-Poly1305 per-extent AEAD (`seal_extent_in_place` / `open_extent_in_place`) binding `(inode_id, extent_idx, generation, flags)`, with volatile key zeroization on `Drop`.
     - `extent_btree::ExtentBTree`: $O(\log N)$ logical-to-physical extent translation with automatic adjacent extent coalescing on sequential writes and `punch_hole` reclamation.
     - `readahead::ReadaheadPredictor`: per-inode adaptive sequential/strided prefetch scheduling returning `PrefetchPlan` hints and tracking `prefetch_hits`.
   - Added 6 end-to-end integration tests covering:
     1. Full write -> compress -> encrypt -> B+Tree -> read -> decrypt -> decompress bit-exact round-trip & sub-1.0x write amplification.
     2. Incompressible data raw bypass & bit-exact round-trip.
     3. Single-bit ciphertext and Poly1305 tag tamper rejection (`CryptoError::AuthenticationFailed`).
     4. Quota denial (`DenyQuotaExceeded`, `DenyRateLimited`) and post-reserve fault rollback with zero leaked accounting.
     5. Sequential extent coalescing in `ExtentBTree` and exponential `ReadaheadPredictor` window ramp-up (`0 -> 1 -> 2 -> 4 -> 8`) with prefetch hit accounting.
     6. Copy-on-write overwrite and `punch_hole` physical storage reclamation & quota release.

2. **Module Wiring (`servers/sexfiles/src/lib.rs`, `servers/sexfiles/src/main.rs`)**:
   - Exported `pub mod io_pipeline;` in `lib.rs` and declared `mod io_pipeline;` in `main.rs`.

## Verification Results

- Host unit & integration tests (`rustc --edition=2021 --test servers/sexfiles/src/io_pipeline.rs`): **PASS** (**39/39 passed**: 6 `io_pipeline` integration tests + 33 wired subsystem tests across `compress`, `crypto_extent`, `extent_btree`, `quota_guard`, `readahead`; 0 warnings).
- `bash scripts/sexfiles_page_cache_host_gate.sh`: **PASS** (**14/14 passed**).
- `cargo +nightly check -p sexfiles --target x86_64-sex.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 errors, 0 warnings in `io_pipeline.rs`).
