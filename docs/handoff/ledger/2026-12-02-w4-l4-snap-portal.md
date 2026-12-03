# Wave 4, Lane 4 — APFS-Grade Snapshots, Block Scrubbing & Captive Portal Switcher Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w4-l4-snap-portal` (base: `c8885106e`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `servers/sexfiles/`, `apps/sexdrive/`, `servers/sexnet/`, `docs/handoff/ledger/2026-12-02-w4-l4-snap-portal.md`
- **`servers/sexnet/src/main.rs` SHA-256**: Untouched (pin in `scripts/self_wait_pins.py` preserved; `test_self_wait_source.py` 16/16 PASS).

## Implemented Changes

### 1. CoW Snapshot Planner (`servers/sexfiles/src/snapshot.rs`, `lib.rs`, `main.rs`)
- Implemented a `#![no_std]` + `alloc` bounded [`SnapshotCatalog`] retaining up to `MAX_SNAPSHOTS = 32` named, timestamped snapshots (`MAX_NAME_LEN = 64`, `BLOCK_SIZE = 4096`).
- Tracks per-block reference counts across the live filesystem and all retained snapshots (`BTreeSet<BlockId>` + `BTreeMap<BlockId, u32>`).
- Provides `needs_cow(block_id)` / `cow_decision(block_id)` (`refcount > 1`) and `cow_split(old_block, new_block)` to atomically detach shared blocks from the live filesystem while preserving snapshot immutability.
- Supports snapshot pinning (`set_pinned`) and instant space reclamation via `prune_snapshot(id)` and `prune_oldest_unpinned()`, returning `PruneReport { id, released_refs, reclaimed_blocks, reclaimed_bytes }`.

### 2. Background Block Checksum Scrubber (`servers/sexfiles/src/scrub.rs`, `lib.rs`, `main.rs`)
- Implemented a `#![no_std]`, zero-heap, static-BSS-safe [`BlockScrubber`] (`const fn new()`, `MAX_TRACKED_BLOCKS = 1024`) computing paired 64-bit FNV-1a and Castagnoli CRC32C (`0x82f63b78`) block digests (96-bit combined integrity).
- Runs incremental scrub passes via `scrub_slice()` bounded by both `ScrubSliceBudget { max_blocks, max_us }` using a caller-supplied scratch buffer and `ScrubIo` trait so background scrubbing never allocates or starves foreground I/O.
- Tracks per-pass and lifetime `ScrubReport { scanned, healthy, corrupt, repaired }`, automatically invoking repair and re-verifying repaired blocks to detect silent NVMe bit-rot like ZFS/APFS.

### 3. Captive Portal Detector & Interface Auto-Switcher (`servers/sexnet/src/portal.rs`, `web.rs`)
- Mounted `servers/sexnet/src/portal.rs` via `#[path = "portal.rs"] pub mod portal;` inside `servers/sexnet/src/web.rs` so `servers/sexnet/src/main.rs` remains untouched.
- Implemented `#![no_std]`, zero-heap [`PortalDetector`] analyzing raw HTTP/1.x responses and structured `ProbeResponse`s (HTTP `204 No Content`, `200 OK` expected body signature, `3xx` `Location` redirects, `511 Network Authentication Required`, and transparent HTML `<meta http-equiv="refresh" ... url=...>` hijacks) into `PortalState::{Online, CaptivePortal { login_url }, Offline}`.
- Implemented `#![no_std]` [`LinkArbiter`] scoring active interfaces with strict priority `Ethernet (1000) > WiFi(RSSI, 500..=840) > Tether (350)` (with `-700` captive-portal penalty so any `Online` interface beats a captive-portal link), score-margin + dwell-time hysteresis to prevent flapping, immediate emergency failover on link loss or portal interception, and bounded trusted-SSID profile memory (`MAX_TRUSTED_SSIDS = 16` with LRU eviction and `+40` trust bonus).

## Verification

| Check | Result |
| --- | --- |
| `rustc --edition=2021 --test servers/sexfiles/src/snapshot.rs` | PASS (5/5 tests) |
| `rustc --edition=2021 --test servers/sexfiles/src/scrub.rs` | PASS (4/4 tests) |
| `rustc --edition=2021 --test servers/sexnet/src/portal.rs` | PASS (4/4 tests) |
| `bash scripts/sexfiles_page_cache_host_gate.sh` | PASS (14/14 tests) |
| `bash scripts/sexnet_jobs_host_gate.sh` | PASS (all suites) |
| `python3 -m unittest scripts/tests/test_self_wait_source.py` | PASS (16/16 tests) |
| `cargo check --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -p sexfiles -p sexdrive -p sexnet` | PASS |
