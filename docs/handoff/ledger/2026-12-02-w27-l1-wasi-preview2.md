# W27-L1 Handoff Ledger — WASI Preview 2 & Component Model Canonical ABI

- **Date:** 2026-12-02
- **Lane:** W27-L1 (WASI Preview 2 & Component Model Canonical ABI Engineer)
- **Branch:** `next-wave/w27-l1-wasi-preview2`
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l1-kernel-pass2`

## Summary of Changes

1. **Created `crates/sex-wasm/src/wasi_preview2.rs`** (`#![no_std]` + `alloc`):
   - **Capability Host Runtime (`WasiCtx`, `WasiPreopen`, `WasiStream`, `WasiPollable`, `WasiError`)**:
     - `wasi:clocks/monotonic-clock` & `wasi:clocks/wall-clock` (`WasiClock`, `WallDatetime` with nanosecond rollover and optional hardware monotonic source).
     - `wasi:random` (`WasiRandom`, `EntropySource`: deterministic SplitMix64 PRNG or hardware entropy callback plug with per-request byte limit).
     - `wasi:io/streams` (`InputStream` & `OutputStream` bounded non-blocking read/write/skip/check-write/flush with `WouldBlock`, `TooLarge`, and `Closed` EOF semantics).
     - `wasi:io/poll` (`WasiPollable` & `WasiCtx::poll_list` ready-index multiplex over streams, monotonic clock deadlines, and always-ready pollables; rejects empty lists and invalid handles).
     - `wasi:filesystem/preopens` (`WasiPreopen`, `normalize_jailed_path`, `open_at`): Collar-jailed preopen directories that normalize interior `..` / `.` segments while unconditionally rejecting root escapes (`..` past root), absolute paths, backslashes, and NUL bytes, and enforcing read/write directory capability permissions.
     - `wasi:cli/environment` & `wasi:cli/exit`: strictly allowlist-only environment variables (no ambient env), argument list, initial cwd, and exit status recording.
   - **Unit tests (4 tests):** preopen `..`/absolute/NUL escape rejection & permission gating, `poll_list` stream + timer readiness multiplexing, bounded non-blocking stream EOF/skip behavior, and clocks/random/allowlisted CLI environment.

2. **Created `crates/sex-wasm/src/component_model.rs`** (`#![no_std]` + `alloc`):
   - **Resource Handle Table (`ResourceTable`, `ResourceRep`, `OwnHandle`, `BorrowHandle`, `ResourceTypeId`, `ResourceError`)**:
     - Tracks per-owner active `lend_count` across concurrent borrows and unconditionally refuses `drop_own` and `transfer_own` with `ResourceError::ActiveBorrowsRemain` while any `BorrowHandle` is live, preventing cross-component use-after-free.
   - **Canonical ABI `lift` / `lower` Codec (`CanonType`, `CanonVal`, `CanonMemory`, `CanonError`, `lift`, `lower`, `lower_alloc`)**:
     - Exact power-of-two alignment, linear-memory bounds, `cabi_realloc` allocation, UTF-8 string validation, Unicode scalar `char` validation, discriminant bounds, and recursion depth guards across primitives, `string`, `list<T>`, `option<T>`, `result<T, E>`, `record`, `variant`, `own<R>`, and `borrow<R>`.
   - **Unit tests (3 tests):** Own/Borrow use-after-free refusal across multiple borrows, complex `record`/`string`/`list`/`option`/`result`/`variant` lift/lower round-trips with mixed alignment padding, and rejection of unaligned pointers, OOB spans, invalid UTF-8, surrogate `char`, and bad discriminants.

3. **Exported modules in `crates/sex-wasm/src/lib.rs`**:
   - Added `pub mod component_model;` and `pub mod wasi_preview2;`.

## Guardrails Checked

- `/Users/xmacbookm5/Projects/Sex` (main checkout): untouched.
- `servers/sexgpu-nv/`: untouched.
- Zero new compiler warnings in `sex-wasm`.

## Verification

| Check | Result |
|---|---|
| `cargo test --locked -p sex-wasm` | **67 passed, 0 failed** (38 unit tests including 7 new W27-L1 tests; 7 `formal_guard_elision`; 4 `layout`; 18 `run`; 0 warnings in `sex-wasm`) |
