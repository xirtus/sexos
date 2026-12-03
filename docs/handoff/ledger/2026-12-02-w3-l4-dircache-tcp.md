# Wave 3, Lane 4 — Directory Listing Cache & Adaptive TCP Autotuning Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w3-l4-dircache-tcp` (base: `88cc61856`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `servers/sexfiles/`, `apps/sexdrive/`, `servers/sexnet/`, `docs/handoff/ledger/2026-12-02-w3-l4-dircache-tcp.md`
- **`servers/sexnet/src/main.rs` SHA-256**: Untouched (pin in `scripts/self_wait_pins.py` preserved; `test_self_wait_source.py` 16/16 PASS).

## Implemented Changes

### 1. O(1) Directory Listing Cache (`servers/sexfiles/src/dir_cache.rs`, `fs_service.rs`, `lib.rs`, `main.rs`)
- Implemented a `#![no_std]`, zero-heap, static-BSS-safe bounded LRU `DirCache` (`CAPACITY = 32` listing pages, `MAX_PAYLOAD_BYTES = 4000`, `DEFAULT_BYTE_BUDGET = 64 KiB`) caching serialized `w::LIST` directory entry payloads keyed by `(normalized_path, cursor)`.
- Enforces global LRU eviction whenever either the 32-entry slot cap or the 64 KiB total payload byte budget would be exceeded, with clean bypass for unnormalizable (`..`, relative, NUL) or oversized payloads.
- Strict parent-directory and sibling-safe subtree-prefix invalidation helpers (`on_create`, `on_mkdir`, `on_write`, `on_remove`, `on_rename`, `clear`), clearing all cached pagination cursors for any affected directory.
- Wired into `servers/sexfiles/src/fs_service.rs`:
  - `w::LIST` on the system filesystem checks `dir_cache().lookup(path, r.offset, data)` first and populates `dir_cache().insert(...)` on miss, avoiding repeated `fs.read_dir` + per-child `fs.stat` disk traversals.
  - Pre-mutation invalidation runs alongside `dentry_cache` on `CREATE`, `MKDIR`, `REMOVE`, `RENAME`, `MOVE_IF_ID`, `ORGANIZE_MOVE`, plus `WRITE` / `TRUNCATE` (so embedded child file sizes never go stale) and global `forget_stats(None)`.
  - Encrypted home (`home.rs`) and external volumes (`volumes.rs`) remain isolated via `run_on()`.

### 2. Adaptive TCP Receive-Window Autotuning & Flow Telemetry (`servers/sexnet/src/tcp_autotune.rs`, `web.rs`)
- Mounted `servers/sexnet/src/tcp_autotune.rs` via `#[path = "tcp_autotune.rs"] pub mod tcp_autotune;` inside `servers/sexnet/src/web.rs` so `servers/sexnet/src/main.rs` remains untouched.
- Implemented `#![no_std]`, zero-heap, integer-only `TcpAutotune`:
  - RFC 6298 EWMA RTT estimator (`srtt_us`, `rtt_var_us`, `min_rtt_us`) with `MIN_RTT_US = 100 µs` floor.
  - Smoothly scales `rcv_win` from `64 KiB` (`MIN_RCV_WIN`) up to `1 MiB` (`MAX_RCV_WIN`) toward `2 * BDP` in 4 KiB-aligned steps (bounded at 2× per RTT epoch).
  - Gentle shrink under `MemoryPressure::Moderate` (−25%/epoch), `MemoryPressure::High` (−50%/epoch), and idle epochs (−12.5%/epoch), floored at `64 KiB`.
- Implemented `FlowTelemetry`, `FlowTelemetrySnapshot`, and `NetTelemetrySummary`:
  - Tracks per-flow connect/EWMA RTT (µs), cumulative TX/RX bytes, independent TX/RX instantaneous Mbps (and centi-Mbps `x100`), and current/peak autotuned receive window for Monitor/Tatami.
- Wired into `servers/sexnet/src/web.rs`:
  - Added `autotune` and `telemetry` fields directly on `Slot` (reset on `new`, `free`, and `CONNECT`/`CONNECT_TO`).
  - Samples connect RTT on `CONNECT` -> `OpenState::Open`, records TX/RX bytes on `SEND`/`RECEIVE`, ticks autotuning and memory pressure in `Service::pump()`, and exposes `Service::flow_telemetry()` and `Service::aggregate_telemetry()`.

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexfiles/src/dir_cache.rs` | PASS (6/6 tests) |
| `rustc --edition=2021 --test servers/sexfiles/src/dentry_cache.rs` | PASS (7/7 tests) |
| `rustc --edition=2021 --test servers/sexnet/src/tcp_autotune.rs` | PASS (4/4 tests) |
| `rustc --edition=2021 --test servers/sexnet/src/loopback.rs` | PASS (4/4 tests) |
| `bash scripts/sexfiles_page_cache_host_gate.sh` | PASS (14/14 tests) |
| `bash scripts/sexnet_jobs_host_gate.sh` | PASS (all suites) |
| `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16 tests) |
| `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexfiles -p sexdrive -p sexnet` | PASS |
