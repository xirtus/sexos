# Lane 4 — Storage & Network High-Throughput Engineering Ledger

- **Branch**: `next-wave/l4-storage-net-speed` (from `origin/master` @ `236e25a3a`)
- **Scope**: `servers/sexfiles/`, `apps/sexdrive/`, `servers/sexnet/`, `docs/handoff/ledger/2026-12-02-l4-storage-net-speed.md`

## Bottlenecks Identified & Fixed

### 1. SexFiles + SexDrive Storage Throughput
- **Write-back coalescing & write-through page cache (`servers/sexfiles/src/page_cache.rs`, `fs_service.rs`, `backends/diskfs.rs`)**:
  - Previously, `Disk::write_run` issued a synchronous `BLOCK_WRITE` PDX RPC on every single write (often 1 block = 4 KiB, bypassing `sexdrive`'s multi-block `nvme_batch` path) AND invalidated `PageCache` instead of updating it, forcing cold disk re-reads on read-after-write.
  - Added `WriteCoalescer` (lazy, heap-budget-gated via `write_coalesce_budget`: 0 bytes on tight 128 KiB fixed heap or memory pressure; 16 → 32 → 64 contiguous 4 KiB blocks when arena-grown) that merges contiguous sequential writes and deduplicates in-place overwrites before flushing in a single batched `BLOCK_WRITE` RPC that engages `sexdrive`'s 64-SQE `ioq.rs` pipelining.
  - Wired `PageCache::write_through` on `Disk::write_run` (when `PAGE_CACHE` is already initialized, preserving lazy 0-byte startup) plus `diskfs_block_write_raw` so read-after-write hits O(1) cache directly.
  - Preserved strict crash-consistency and coherency: `Disk::flush()` and `flush_for_power()` flush `WriteCoalescer` before `BLOCK_SYNC`/`BLOCK_SHUTDOWN`; `Disk::read_run`, `read_data_run`, and `read_data_ahead` flush overlapping dirty blocks before device reads (passing `staging` directly with zero `&mut` aliasing).
- **Partial-hit sequential read-ahead continuity (`servers/sexfiles/src/page_cache.rs`)**:
  - Previously, a multi-block read `[first, first + count)` whose prefix hit prefetched pages and whose tail missed at `run_first` called `tracker.observe_miss(first, ...)`, failing to match `stream.next_block == run_first` and resetting the adaptive read-ahead window back to 0.
  - Added `ReadAheadTracker::observe_miss_at(first, miss_first, ...)` and wired `read_cached_run` to pass `run_first`, preserving and doubling the adaptive window (`4 -> 8 -> 16 -> 32`) across partial-hit reads.
- **SexDrive NVMe I/O queue slot lookup (`apps/sexdrive/src/ioq.rs`)**:
  - Replaced linear `0..limit` scans in `InFlight::free_slot()` and `InFlight::find()` with O(1) `(!self.used).trailing_zeros()` and O(popcount) set-bit iteration.

### 2. SexNet Throughput & Cleanup
- **TTL-respecting L1 DNS response cache (`servers/sexnet/src/dns_cache.rs`, `web.rs`, `main.rs`)**:
  - Added a zero-heap, BSS-resident, 64-entry (16 buckets × 4-way LRU) `DnsCache` with case-insensitive FNV-1a lookup, trailing-dot normalization, IPv4/IPv6 + negative caching, strict TTL clamping (`[1s, 3600s]`, `ttl == 0` uncached), and clock-rollback flush safety.
  - Wired into `web::Service` (`RESOLVE`/`RESOLVE_ALL`, `pump_secure_resolve`, `DNS_STATS`, `reset_link`) and removed the redundant second `engine.open_cache_lookup` on secure DNS paths.
- **Batched RX/TX ring draining & copy reduction (`servers/sexnet/src/virtio_net.rs`, `ethernet.rs`, `nic.rs`, `link.rs`, `main.rs`)**:
  - `virtio_net::Driver`: Added `drain_rx_batch` (drains up to 16 RX descriptors per wakeup with 1 Acquire fence, 1 refill doorbell, and zero-copy `&[u8]` DMA slice delivery — eliminating per-packet 1,514-byte stack zero-init and intermediate `Frame` struct copy) and `send_deferred` + `flush_tx` (batches up to 16 TX frames behind a single TX doorbell).
  - `ethernet::Driver`: Added `drain_rx_batch` (reuses a single stack scratch buffer and updates Intel `RDT` once per batch instead of per frame).
  - `nic::Live`: Replaced byte-by-byte volatile loops in `load_bytes`/`store_bytes` with `core::ptr::copy_nonoverlapping` (already bracketed by `acquire()`/`publish()`).
  - Wired batched RX drain and batched TX submission into `servers/sexnet/src/main.rs`'s main loop via `link::Link`.

## Verification Results

- **Host unit tests**:
  - `bash scripts/sexfiles_page_cache_host_gate.sh`: **14/14 passed** (0 warnings), covering `PageCache`, `ReadAheadTracker` partial-hit continuity, and `WriteCoalescer` batching/dedup/overlap/budgeting.
  - `rustc --test apps/sexdrive/src/ioq.rs` & `tests/sexdrive_ioq.rs`: **14/14 passed**, covering O(1) `InFlight` bit-scan and 64-SQE / 32-in-flight `Batch` pipelining.
  - `rustc --test servers/sexnet/src/dns_cache.rs`: **4/4 passed**, covering case-insensitive lookup, TTL expiry/clamping, negative caching, clock-rollback flush, and LRU eviction.
  - `servers/sexnet/src/virtio_net.rs` host harness: **1/1 passed**, covering 12-frame batched RX drain with backpressure, single RX refill doorbell, and 8-frame deferred TX with single TX doorbell.
  - `tests/sexnet_ethernet.rs`: **21/21 passed**.
- **Bare-metal `x86_64-sex.json` compilation (`cargo +nightly check -Z build-std=core,alloc`)**:
  - `sexdrive`: **PASS**
  - `sexnet`: **PASS**
  - `sexfiles`: **PASS**
