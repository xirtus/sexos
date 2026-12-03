# W21-L10 Handoff Ledger: FastVM/ESM/ShadowDOM & Fetch/WebSocket/fMP4/SVG Fuzz Targets

- **Date:** 2026-12-02
- **Lane:** W21-L10 (`next-wave/w21-l10-fuzz-vm-fetch-fmp4`)
- **Worktree:** `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **CI Fuzz Bins:** 47 -> **49** (75 total fuzz targets, 75/75 seeded)

## Summary of Changes

1. **`fuzz/fuzz_targets/fuzz_js_fastvm_esm.rs`:**
   - Fuzzes `sex_js::fast_vm` (`FastVm` bytecode execution across all 18 `FastOp` variants with bounded fuel cap, inline caches, incremental GC safepoints/write barriers, `RegExp`, and `Promise` microtask draining).
   - Fuzzes `sex_js::es_modules` (`parse_module_source`, `ImportMap` exact/prefix lookup, `ModuleGraph` resolver/Tarjan SCC/linking/freeze lock, and `LiveBindingStore`).
   - Fuzzes `sex_html::shadow_dom` (`ShadowDom` open/closed attachment, named & manual slot assignment, composed tree flattening, style scoping selectors, and `CustomElementsRegistry` lifecycle reactions) and `sex_html::event_dispatch` (`EventDispatcher` capture/target/bubble dispatch, `retarget`, `build_propagation_path`, and `composed_path_for_listener`).

2. **`fuzz/fuzz_targets/fuzz_web_fetch_ws_fmp4.rs`:**
   - Fuzzes `sex_web::fetch_streams` (`Headers` across all `HeaderGuard` modes, CORS/validation helpers, `AbortController`/`AbortSignal::any`, and `ReadableStream` backpressure/`tee`/`pipe_through`/`pipe_to`).
   - Fuzzes `sex_web::websocket_client` (SHA-1/Base64 handshake helpers, `WsFrame::decode`/`encode`, and `WsClient` RFC 6455 chunked frame decode, interleaved control frames, and fragmented message reassembly).
   - Fuzzes `sex_codecs::mp4_fmp4_demux` (`parse_box_header`, `Fmp4Demuxer` streaming `push`/`finish`/`drain_samples` with bounded limits) and `sex_codecs::webcodecs_api` (`VideoDecoder` with B-frame reorder window and `AudioDecoder` configure/decode/step/flush/reset/close).
   - Fuzzes `sex_canvas::svg_raster` (`parse_svg_path_d`, `rasterize_svg_path` into a bounded 32x32 pixel buffer, and `arc_to_cubics`).

3. **Build, CI & Seed Registration:**
   - Added `sex-codecs` (`default-features = false, features = ["std"]`) and both `[[bin]]` targets to `fuzz/Cargo.toml` (and updated `fuzz/Cargo.lock`).
   - Registered `fuzz_js_fastvm_esm` and `fuzz_web_fetch_ws_fmp4` in `.github/workflows/assurance.yml` (path triggers, `cargo check --locked`, and time-capped fuzz smoke loop), bringing CI fuzz bins to **49**.
   - Added 4 seed files each under `fuzz/seeds/fuzz_js_fastvm_esm/` and `fuzz/seeds/fuzz_web_fetch_ws_fmp4/`.

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in `sexos-fuzz`)
- `.github/workflows/assurance.yml` YAML validation (`ruby -ryaml`): **PASS** (`YAML OK`)
- `python3 scripts/tests/test_competitive_matrix.py -v`: **PASS** (6/6 tests OK; `ci_fuzz_bin_count=49`, `total_fuzz_targets=75`, `seeded_fuzz_targets=75`)
