# W23-L2 Handoff Ledger — Kaleidoscope Web Engine Microbenchmarks

- **Date**: 2026-12-02
- **Lane**: W23-L2 (Kaleidoscope Web Engine Microbenchmark Engineer)
- **Worktree**: `.worktrees/next-wave/l2-silk-shell-split`
- **Branch**: `next-wave/w23-l2-bench-browser-engine`

## Summary

Added a release-mode integration microbenchmark suite in `crates/sex-web/tests/bench_kaleidoscope.rs` (6 benchmark tests covering all 4 core Kaleidoscope engine subsystems plus `sex-js` and `sex-html` direct dependencies of `sex-web`), with quantitative SLA assertions and zero compiler warnings in `sex-web`.

## Crate Dependency Audit (`crates/sex-web/Cargo.toml`)

`sex-web` directly depends on:
- `sex-html` (used for `ShadowDom` + `EventDispatcher` composed event dispatch benchmark)
- `sex-js` (used for `FastVm` inline-cache hot loop + `RegExp` Thompson NFA anti-ReDoS benchmark)
- `sex-font`, `sex-image`, `sex-canvas`, `libm`
- `sex-fetch` (`[dev-dependencies]`)

## Measured Benchmark Results (`--release --locked`)

### Uncontended Single-Threaded Run (`-- --nocapture --test-threads=1`)

| Benchmark | Workload | Elapsed | Latency | Throughput | SLA / Invariant |
| --- | --- | --- | --- | --- | --- |
| `bench_privacy_shields_and_blocker` (`DomainBlocker`) | 50,000 URLs (mixed benign/tracker/exception) | 9.441 ms | **0.1888 µs/req** (188.8 ns/req) | **5.30 M req/s** | `< 2.0 µs/req` (**PASS**, 10.6× headroom) |
| `bench_privacy_shields_and_blocker` (`PrivacyShields` + CNAME) | 50,000 URLs + CNAME unwrap | 24.385 ms | **0.4877 µs/req** (487.7 ns/req) | **2.05 M req/s** | `< 2.0 µs/req` (**PASS**, 4.1× headroom) |
| `bench_frame_scheduler_240hz` | 10,000 frames @ 240 Hz (rAF coalescing + idle preemption) | 0.950 ms | **0.0950 µs/frame** (95.0 ns/frame) | **10,524.48 k frames/s** | `< 50.0 µs/frame`, `janky=0`, `raf_coalesced=30000`, `input_preemptions=2500` (**PASS**, 526× headroom) |
| `bench_fetch_streams_and_websocket` (`ReadableStream` pipe) | 50,000 × 512 B chunks (backpressure `pipe_to`) | 1.712 ms | — | **14,264.37 MB/s** / **29,213.44 k chunks/s** | Exact byte accounting (**PASS**) |
| `bench_fetch_streams_and_websocket` (`WsClient` RFC 6455) | 50,000 round-trips (100,000 × 512 B masked encode + decode) | 25.059 ms | — | **1,948.49 MB/s** / **3,990.50 k frames/s** | RFC 6455 masked round-trip (**PASS**) |
| `bench_cinema_handoff_sxch_codec` | 50,000 `SXCH` v1 round-trips (415 B packet) + origin security verify | 108.287 ms | **2.1657 µs/op** (2,165.7 ns/op) | **461.74 k ops/s** | `< 5.0 µs/op` (**PASS**, 2.3× headroom) |
| `bench_js_fast_vm_ic_and_regexp_antiredos` (`FastVm` IC loop) | 100,000 iters / 800,011 insts (299,997 IC hits) | 3.502 ms | — | **228.47 M inst/s** | **99.998%** IC hit rate (`> 99.9%`, **PASS**) |
| `bench_js_fast_vm_ic_and_regexp_antiredos` (`RegExp` anti-ReDoS) | `(a+)+b` vs 1,000×`'a'`+`'c'` (500 runs) | 100.993 ms | **201.99 µs/match** | — | `< 500 µs/match` linear-time bound (**PASS**) |
| `bench_html_shadow_dom_event_dispatch` | 20,000 composed dispatches across nested Open+Closed `ShadowDom` | 16.509 ms | **0.8254 µs/dispatch** | **1,211.47 k dispatches/s** | 120,000 listener invocations (**PASS**) |

### Default Parallel Run (`-- --nocapture`)

- `bench_privacy_shields_and_blocker`: `DomainBlocker` **0.2631 µs/req** (**3.80 M req/s**); `PrivacyShields+CNAME` **0.6029 µs/req** (**1.66 M req/s**)
- `bench_frame_scheduler_240hz`: **0.4576 µs/frame** (**2,185.49 k frames/s**)
- `bench_fetch_streams_and_websocket`: `ReadableStream` **6,539.77 MB/s** (**13,393.45 k chunks/s**); `WsClient` **1,235.84 MB/s** (**2,530.99 k frames/s**)
- `bench_cinema_handoff_sxch_codec`: **2.5314 µs/op** (**395.04 k ops/s**)
- `bench_js_fast_vm_ic_and_regexp_antiredos`: `FastVm` **254.37 M inst/s** (**99.998%** IC hit rate); `RegExp` **217.44 µs/match**
- `bench_html_shadow_dom_event_dispatch`: **1.0844 µs/dispatch** (**922.13 k dispatches/s**)

## Verification

- `cargo test --release --locked -p sex-web --test bench_kaleidoscope -- --nocapture` — **6 passed, 0 failed, 0 warnings in `sex-web`**
- `cargo test --release --locked -p sex-web --test bench_kaleidoscope -- --nocapture --test-threads=1` — **6 passed, 0 failed, 0 warnings in `sex-web`**

## Files Touched

- `crates/sex-web/tests/bench_kaleidoscope.rs` (new)
- `docs/handoff/ledger/2026-12-02-w23-l2-bench-browser-engine.md` (new)
