# Wave 40 Lane 1 — Zero-Drop Server Live-Hotswap Protocol (`SXSX` v1 State Capsule + Quiesce/Drain/Replay Gate)

- **Date:** 2026-12-03
- **Lane:** `W40-L1`
- **Branch:** `next-wave/w40-l1-sxsx-capsule-core`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`
- **Kernel Budget:** `Kernel=GREEN` (`kernel/src/` untouched; zero `Cargo.toml` or `lib.rs` edits)

## Summary

Implemented SexOS's pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, zero-dependency, integer-only (`+soft-float` safe) Zero-Drop Server Live-Hotswap Protocol in `crates/sex-hotswap/src/sxsx_capsule.rs`.

## Architecture & Implemented Components

1. **Pure-Rust FIPS 180-4 SHA-256 & Capability-Set Hashing (`Sha256`, `sha256`, `hash_capability_set`, `ct_eq_32`):**
   - Incremental and one-shot FIPS 180-4 SHA-256 verified against official NIST known-answer vectors (`""`, `"abc"`, and 448-bit multi-block message).
   - `hash_capability_set` canonically sorts and deduplicates capability descriptors with domain separation (`SXSX-CAP-V1\0`) to produce a deterministic 32-byte `capability_mask_hash`.
   - `ct_eq_32` performs constant-time 32-byte digest comparison for both capsule integrity verification and zero-capability-inflation enforcement.
2. **`SXSX` v1 Binary Capsule Codec (`SXSX_MAGIC`, `SxsxHeader`, `SxsxSection`, `SxsxCapsule`, `encode_capsule`, `decode_capsule`):**
   - Fixed 72-byte little-endian `SxsxHeader` carrying `magic` (`*b"SXSX"`), `version` (`1`), `flags` (`0`), `service_id`, `pd_id`, `generation_epoch`, `writer_schema_ver`, `min_reader_schema_ver`, 32-byte `capability_mask_hash`, and `section_count`.
   - Length-prefixed TLV `SxsxSection` records (`tag: u16`, `reserved: u16`, `len: u32`, `payload: Vec<u8>`) followed by a 32-byte SHA-256 integrity trailer covering the entire header + TLV body.
   - Enforces `MAX_CAPSULE_BYTES = 16 MiB`, minimum frame length, constant-time SHA-256 tamper refusal (single-bit sensitivity across header, TLV payload, and trailer), schema compatibility (`reader_schema_ver >= min_reader_schema_ver`), exact `capability_mask_hash` equality (zero capability inflation), and strict zero-trailing-bytes bounds checks.
3. **Quiesce / Drain / Hold / Replay Gate (`QuiesceGate`, `GatePhase`, `HeldIpcCall`, `ServerGeneration`, `SwapTarget`, `RollbackResult`, `HotswapStats`):**
   - Deterministic phase machine: `Running -> Draining -> Quiesced -> Hydrating -> Running`, with instant failure recovery `Hydrating -> RollingBack -> Running`.
   - During `Draining`, waits up to `max_drain_us` (default `2_000 us`) for in-flight requests to complete and auto-transitions to `Quiesced` on final completion, while buffering newly arriving IPC calls into a bounded FIFO `held_queue` (default capacity `4_096`) without returning `PEER_RESTARTED` unless the queue overflows.
   - During `Quiesced -> Hydrating`, pre-verifies `target_capability_mask_hash` equality, decodes and integrity-verifies the exported `SxsxCapsule`, records a rollback snapshot, and stages the next monotonic `generation_epoch`.
   - On `commit_swap_and_replay(true)`: promotes the new generation, returns to `Running`, and replays all `HeldIpcCall`s in exact FIFO order with zero duplicates and zero drops.
   - On `fail_hydrate(...)` or `commit_swap_and_replay(false)`: transitions to `RollingBack` and `complete_rollback_and_replay()` restores the exact prior generation + verified prior capsule bytes and replays all held callers in exact FIFO order with zero dropped callers.

## Verification Evidence

```sh
rustc --edition=2021 --test -D warnings crates/sex-hotswap/src/sxsx_capsule.rs -o /tmp/w40_l1_test && /tmp/w40_l1_test
# test result: ok. 14 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s

# #![no_std] submodule compile check with -D warnings:
rustc --edition=2021 --crate-type=lib -D warnings /tmp/w40_l1_nostd_harness.rs -o /tmp/libw40_l1_nostd.rlib
# 0 warnings, exit code 0 (NO_STD_SUBMODULE_OK)
```

## Files Created

- `crates/sex-hotswap/src/sxsx_capsule.rs`
- `docs/handoff/ledger/2026-12-03-w40-l1-sxsx-capsule-core.md`
