# W23-L3 Handoff Ledger: Storage, Network & X9 Fabric Microbenchmarks

- **Date:** 2026-12-02
- **Lane:** W23-L3 (`next-wave/w23-l3-bench-storage-net`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`

## Summary of Changes

1. **`tests/bench_storage_and_net.rs`:**
   - Standalone host-runnable microbenchmark suite compiled with `rustc -O --edition=2021 --test -D warnings`, importing `servers/sexfiles/src/io_pipeline.rs`, `servers/sexnet/src/net_pipeline.rs`, and `apps/tether/src/fabric_session.rs` directly via `#[path = ...]`.
   - **Benchmark 1 (`bench_sexfiles_lz4_chacha20_pipeline`):** Exercises `SexFilesIoPipeline` end-to-end across 2,000 × 4 KiB extents (8,192,000 logical bytes / 7.81 MiB) covering QuotaGuard reserve/commit, LZ4-lite compression, RFC 8439 ChaCha20-Poly1305 AEAD sealing/opening, `ExtentBTree` indexing/lookup, LZ4-lite decompression, and adaptive readahead with bit-exact boundary verification.
   - **Benchmark 2 (`bench_sexnet_wg_qos_pipeline`):** Exercises `SexNetPipeline` across 100,000 mixed-priority packets (Realtime, Interactive X9, Bulk) covering `QosShaper` classify/enqueue/dequeue, 4-peer overlapping-CIDR (`/8`, `/16`, `/24`, `/12`) WireGuard `AllowedIPs` longest-prefix match (LPM) + Type-4 transport encapsulation, and loopback `process_wg_ingress` RFC 6479 `ReplayWindow` + reverse-path LPM validation.
   - **Benchmark 3 (`bench_x9_fabric_tile_and_adpcm`):** Exercises `X9FabricSession` over 500 frames (`640×360` RGBA8888 desktop framebuffer with animated `64×48` active damage region encoded via 16×16 tile delta-XOR + RLE, plus 48 kHz / 60 fps = 800 stereo PCM16 sample pairs/frame encoded via 4:1 IMA-ADPCM + RTP-lite) multiplexed through strict 4-tier `SXP9` wire framing.
2. **Test-only module visibility fixes (`#[cfg(test)]` only):**
   - `servers/sexfiles/src/io_pipeline.rs`: made `#[cfg(test)]` sibling module imports `pub mod` (matching `servers/sexnet/src/net_pipeline.rs`) so external `#[path = ...]` test harnesses can construct `QuotaLimits` with `-D warnings`.
   - `apps/tether/src/fabric_session.rs`: made `#[cfg(test)]` sibling module imports `pub mod` and updated internal test import `crate::render_offload` -> `super::render_offload` so the module compiles cleanly both standalone and as a `#[path = ...]` submodule.

## Measured Results (`rustc -O --edition=2021 --test -D warnings`)

### Isolated Single-Threaded Pass (`/tmp/bench_st_net --nocapture --test-threads=1 bench_`)

| Benchmark | Workload | Exact Measured Performance | Compression / Integrity |
| :--- | :--- | :--- | :--- |
| **`bench_sexfiles_lz4_chacha20_pipeline`** | 2,000 × 4 KiB extents (8,192,000 B / 7.81 MiB) | **Write:** `925.31 MB/s` (`882.44 MiB/s`, `8.853 ms`)<br>**Read:** `3,054.86 MB/s` (`2,913.35 MiB/s`, `2.682 ms`) | **19.56x** (`8,192,000` → `418,713` stored bytes, `7,805,287` B saved); `2,002` AEAD verified, `0` failures |
| **`bench_sexnet_wg_qos_pipeline`** | 100,000 packets (egress QoS + WG LPM/encap + ingress ReplayWindow) | **`3.933 M pkts/s`** (`254.3 ns/pkt`, `25.427 ms`) | `100,000` shaped, `100,000` WG encapped, `100,000` ingress accepted, `0` replay drops |
| **`bench_x9_fabric_tile_and_adpcm`** | 500 frames (`640×360` 16×16 delta-XOR+RLE + 48 kHz stereo IMA-ADPCM) | **`126.42 µs/frame`** (`7,909.8 fps` equiv., `63.212 ms`) | **319.95x** combined (`462,400,000` → `1,445,210` wire bytes; Display `453.00x`, Audio `3.74x` incl. RTP-lite/SXP9 headers) |

### Full Parallel Suite Pass (`/tmp/bench_st_net --nocapture`, 104 tests concurrent)

- **Bench 1 (`SexFilesIoPipeline`):** Write `564.35 MB/s` (`538.21 MiB/s`, `14.516 ms`), Read `1,605.83 MB/s` (`1,531.44 MiB/s`, `5.101 ms`), Compression `19.56x`.
- **Bench 2 (`SexNetPipeline`):** `2.688 M pkts/s` (`372.0 ns/pkt`, `37.204 ms`).
- **Bench 3 (`X9FabricSession`):** `198.59 µs/frame` (`5,035.4 fps` equiv., `99.296 ms`), Combined compression `319.95x`.

## Verification

- `rustc -O --edition=2021 --test -D warnings tests/bench_storage_and_net.rs -o /tmp/bench_st_net && /tmp/bench_st_net --nocapture`: **PASS** (`104 passed; 0 failed; 0 warnings` — 3 microbenchmarks + 101 embedded subsystem unit tests).
- `/tmp/bench_st_net --nocapture --test-threads=1 bench_`: **PASS** (`3 passed; 0 failed`).
