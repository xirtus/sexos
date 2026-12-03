# Wave 25 Lane 10 — Wave 24 Web Stack Fuzz Targets (57 CI Fuzz Bins)

- **Date**: 2026-12-02
- **Branch**: `next-wave/w25-l10-fuzz-w24-web-stack`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l10-fuzz-ota-hygiene`
- **Scope**: `fuzz/fuzz_targets/fuzz_es2022_dom_mv3.rs`, `fuzz/fuzz_targets/fuzz_av1_opus_sse_glb.rs`, `fuzz/Cargo.toml`, `.github/workflows/assurance.yml`, `fuzz/seeds/fuzz_es2022_dom_mv3/*`, `fuzz/seeds/fuzz_av1_opus_sse_glb/*`

## Summary

Added two new libFuzzer targets covering the Wave 24 web stack modules, bringing CI fuzz bins from 55 to **57** and total seeded fuzz targets to **83/83**:

1. **`fuzz/fuzz_targets/fuzz_es2022_dom_mv3.rs`** (4 seeds under `fuzz/seeds/fuzz_es2022_dom_mv3/`):
   - Fuzzes `sex_js::{es2022_compiler,collections_proxy}`: `Es2022Compiler::compile`, `execute_chunk_with_exceptions`, `GeneratorState` (`next`/`return_val`/`throw`), `same_value_zero`, `JsMap`, `JsSet` (union/intersection/difference), `JsWeakMap`, `ProxyTarget`/`Reflect`/`JsProxy` (including revocable revocation paths), `IntlNumberFormat`, and `IntlDateTimeFormat`/`DateTimeParts`.
   - Fuzzes `sex_html::{mutation_range,css_animations}`: `MutationObserverInit`, `MutationObserver`, `MutationObserverHub`, `DomRange`, `DomSelection`, `classify_property_dirty_flags`, `TimingFunction`, `KeyframeTrack`, and `AnimationTimeline` (add/transition/sample/pause/resume/prune/cancel).
   - Fuzzes `sex_web::{mv3_extensions,history_clipboard}`: `HostPermission`, `ExtensionManifest::parse_json`/`parse_userscript`, `CollarExtensionGrant`, `ExtensionRegistry` (DNR evaluation & content script scheduling), `HistoryStack`, `UrlSearchParams`/percent codec, and `ClipboardApi`/`ClipboardLease`.
2. **`fuzz/fuzz_targets/fuzz_av1_opus_sse_glb.rs`** (4 seeds under `fuzz/seeds/fuzz_av1_opus_sse_glb/`):
   - Fuzzes `sex_codecs::{av1_obu_parser,opus_frame_decode}`: `BitReader`, LEB128 codec, AV1 OBU header/stream/sequence/frame parsers, VP9 superframe/keyframe inspection, `OpusToc`, `parse_opus_head`/`parse_opus_tags`/`parse_opus_packet`, and `OpusTimingCalculator`.
   - Fuzzes `sex_http::{sse_webtransport,cookie_jar}`: chunked `SseParser`, WebTransport datagram/capsule/bi-stream/uni-stream decoders & `WebTransportSession` state machine, and `CookieJar` (`Set-Cookie`, `Cookie` header, HTTP date/domain/path matching, SameSite & CHIPS partitioning).
   - Fuzzes `sex_gl::{gltf_loader_web,post_process}`: `parse_glb`, `GltfWebScene` world matrices/animation/Three.js renderables, `trs_to_mat4`, ACES filmic tone mapping, SSAO, bloom, FXAA, and `PostProcessPipeline::execute`.
   - Fuzzes `sex_canvas::{canvas_filters,offscreen_canvas}`: `parse_css_filter_list`, `ColorMatrix`, `gaussian_blur`, `apply_css_filter`, `GlobalCompositeOperation`/`composite_buffer`, `OffscreenCanvas`, and `ImageBitmap` transfer/close semantics.
   - Fuzzes `sex_font::{bidi_layout,emoji_color_table}`: UAX #9 BiDi classification, bracket mirroring, `resolve_bidi_runs`/`visual_reorder_text`, `EmojiSequenceResolver`, `CpalTable`/`ColrTable` parsing, and `composite_color_layers`.
3. **CI & Cargo Registration**:
   - Registered both `[[bin]]` targets in `fuzz/Cargo.toml` (all crate dependencies already present in `fuzz/Cargo.lock`).
   - Added `fuzz_es2022_dom_mv3` and `fuzz_av1_opus_sse_glb` to both `cargo check --locked` and the time-capped fuzz smoke loop in `.github/workflows/assurance.yml`.

## Verification

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings on `sexos-fuzz`)
- `ruby -ryaml -e "YAML.safe_load(File.read('.github/workflows/assurance.yml'))"`: **PASS** (`YAML OK`)
- `python3 scripts/tests/test_competitive_matrix.py`: **PASS** (7/7 tests OK; `ci_fuzz_bin_count=57`, `total_fuzz_targets=83`, `seeded_fuzz_targets=83`)
