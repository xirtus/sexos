# Wave 34 Lane 8 — Kaleidoscope Conquest Release Benchmark Suite

- **Date**: 2026-12-03
- **Branch**: `next-wave/w34-l8-kaleidoscope-benchmarks`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Scope**: `tests/bench_kaleidoscope_conquest.rs`, `docs/handoff/ledger/2026-12-03-w34-l8-kaleidoscope-benchmarks.md`

## Summary

Added a standalone release-mode host benchmark suite in `tests/bench_kaleidoscope_conquest.rs` matching SexOS's standalone benchmark convention (`rustc -O --edition=2021 --test -D warnings`, emitting `BENCH <name> ...` telemetry lines). It directly imports 8 real Wave 30–33 zero-dependency `#![no_std]` + `alloc` production modules via `#[path = "../..."]`:

- `crates/sex-js/src/es2024_parser.rs`
- `crates/sex-js/src/es_stdlib.rs`
- `crates/sex-js/src/webcrypto_subtle.rs`
- `crates/sex-html/src/flexbox_layout.rs`
- `crates/sex-html/src/css4_selectors_funcs.rs`
- `crates/sex-http/src/http_cache_compress.rs`
- `crates/sex-gl/src/wgsl_webgpu_render.rs`
- `crates/sex-gl/src/threejs_scene_graph.rs`

All 8 benchmarks warm up, guard results with `std::hint::black_box`, validate semantic correctness (AST statement count, JSON round-trip, AES-256-GCM plaintext equality, 200-item multi-line flex geometry, CSS4 specificity/finite math, byte-exact GZIP inflate + CRC-32, WGSL struct/binding/entry-point counts, and 1,000-node frustum culling totals), and assert release-mode performance budgets.

## Measured Release Benchmark Results (`-O`, `--test-threads=1`)

| # | Benchmark | Workload | Measured Metric | Budget / Headroom |
|---|-----------|----------|-----------------|-------------------|
| 1 | `bench_es2024_parse_component_bundle` | 22,529 B ES2024 module (24 classes, `#private`, `async`/`await`, `?.`, `??`, destructuring) × 120 | **72.87 MB/s** (**294.83 µs/parse**) | > 1.0 MB/s (72.9×) |
| 2 | `bench_json_parse_and_stringify_api_payload` | 24,183 B REST API JSON (150 nested records) parse + stringify × 150 | **16.24 MB/s** (**2,840.02 µs/roundtrip**) | > 2.0 MB/s (8.1×) |
| 3 | `bench_webcrypto_aes256_gcm_encrypt_decrypt` | 64 KiB chunk AES-256-GCM encrypt + decrypt (128-bit tag + AAD) × 40 | **76.89 MB/s** (**1,625.61 µs/pair**) | > 0.5 MB/s (153.8×) |
| 4 | `bench_flexbox_200_item_responsive_layout` | 200 items, `FlexWrap::Wrap` (42 lines), `order`, `min`/`max`, gaps × 2,000 | **5.05 µs/frame** | **0.12%** of 4,166.67 µs (240 Hz) |
| 5 | `bench_css4_math_calc_and_selector_specificity` | 36,000 evals (`calc`/`clamp`/`min`/`max` + Selectors L4 `:is`/`:where`/`:not`/`:has`/`:nth-child(of)`) | **926,668 evals/s** (1,330,021 evals/s parallel) | > 25,000 evals/s (37.1×) |
| 6 | `bench_http_gzip_inflate_cdn_asset` | 18,228 B GZIP → 65,536 B raw (3.60× RFC 1951 Fixed Huffman + LZ77 + RFC 1952 CRC-32) × 200 | **132.32 MB/s** (**472.32 µs/inflate**) | > 5.0 MB/s (26.5×) |
| 7 | `bench_wgsl_pbr_shader_parse_and_validate` | 2,171 B PBR WGSL shader (5 structs, 10 `@group`/`@binding` resources, 2 entry points) × 2,000 | **9.25 µs/shader** | < 2,000 µs (216×) |
| 8 | `bench_threejs_1000_node_frustum_cull_and_sort` | 1,000 hierarchical nodes (594 opaque + 112 transparent + 294 culled), animated dirty root + WebGPU frustum × 500 | **34.89 µs/frame** | **0.84%** of 4,166.67 µs (240 Hz) |

## Verification

- `rustc -O --edition=2021 --test -D warnings tests/bench_kaleidoscope_conquest.rs -o /tmp/bench_kaleidoscope_conquest && /tmp/bench_kaleidoscope_conquest --nocapture`: **0 warnings**, **110 passed, 0 failed, 0 ignored** (8 release benchmarks + 102 embedded unit tests from the 8 imported Wave 30–33 modules).
- `/tmp/bench_kaleidoscope_conquest bench_ --nocapture --test-threads=1`: **8 passed, 0 failed, 0 ignored**.
