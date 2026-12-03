# Wave 30 Lane 10 Handoff Ledger — Kaleidoscope Round-1 Fuzz Targets & CI Hygiene

- **Date:** 2026-12-03
- **Lane:** W30-L10 (`fuzz-ota-hygiene`)
- **Branch:** `next-wave/w30-l10-fuzz-kaleidoscope-r1`
- **Scope:** `fuzz/`, `.github/workflows/assurance.yml`, `docs/handoff/ledger/2026-12-03-w30-l10-fuzz-kaleidoscope-r1.md`

## Summary of Changes

Added 2 new Kaleidoscope Round-1 fuzz targets, their seed corpora (5 seeds each), `fuzz/Cargo.toml` `[[bin]]` registrations, and `.github/workflows/assurance.yml` CI check + smoke loop coverage without modifying `fuzz/Cargo.lock`:

1. **`fuzz/fuzz_targets/fuzz_kaleidoscope_js_dom.rs`** (5 seeds in `fuzz/seeds/fuzz_kaleidoscope_js_dom/`):
   - **`sex-js::es2022_compiler`**: Fuzzes `Es2022Compiler::compile`, `to_fast_function`, `register_on_vm`, `find_handler`, `find_class`, `is_subclass_of`, `execute_chunk_with_exceptions`, and `GeneratorState` (`status`, `next`, `return_val`, `throw`) under bounded VM fuel and call depth.
   - **`sex-js::regexp_engine`**: Fuzzes `RegExpFlags::parse`, `RegExp::new`, `RegExp::with_flags`, `is_match`, `find`, `find_at`, bounded `exec`, `find_all`, `replace`, and `replace_all`, asserting `instruction_count() <= 65_536`, UTF-8 char-boundary span validity, and **zero-ReDoS bounded linear-time completion** against adversarial backtracking patterns (`^(a+)+b$`, `(a|aa)+b`, `([a-zA-Z]+)*$`, `(a*)*b`, `((a+)+)+$`, `(a+){1,8}b`).
   - **`sex-js::collections_proxy`**: Fuzzes `same_value_zero`, `JsMap`, `JsSet` (set algebra), `JsWeakMap` (`sweep_dead`), `ProxyTarget`/`Reflect`, revocable `JsProxy` (asserting post-revocation rejection), `IntlNumberFormat`, and `IntlDateTimeFormat`.
   - **`sex-js::fast_vm`**: Fuzzes `FastVm::with_config` with fuzz-generated `FastOp` bytecode, inline caches, regex ops, promises/microtasks, and incremental GC under bounded fuel.
   - **`sex-html::mutation_range`**: Fuzzes `MutationObserverInit`, `MutationObserver`, `MutationObserverHub`, `node_length`, `compare_points`, `DomRange`, and `DomSelection`.
   - **`sex-html::css_animations`**: Fuzzes `classify_property_dirty_flags`, `TimingFunction` (`CubicBezier`, `Steps`, etc.), `Rgba::lerp`, `Transform2d::lerp`, `KeyframeTrack`, and `AnimationTimeline`.
   - **`sex-html::{shadow_dom,event_dispatch}`**: Fuzzes `CustomElementsRegistry`, `ShadowDom` (open/closed encapsulation, named/manual slot assignment, nested shadow roots), `flatten_composed_tree`, `can_style_match`, `retarget`, `build_propagation_path`, `composed_path_for_listener`, and `EventDispatcher` across light and shadow boundaries.

2. **`fuzz/fuzz_targets/fuzz_kaleidoscope_http_media.rs`** (5 seeds in `fuzz/seeds/fuzz_kaleidoscope_http_media/`):
   - **`sex-http::cookie_jar`**: Fuzzes `parse_http_date`, `domain_matches`, `default_path`, `path_matches`, and `CookieJar` (`set_cookie`, `cookie_header`, `purge_expired`, `clear_session_cookies`) asserting `jar.len() <= limits.max_total_cookies`.
   - **`sex-http::sse_webtransport`**: Fuzzes chunked `SseParser`, `WtDatagram`/`WtCapsule`/`WtCloseCapsule`/`WtBiStream`/`WtUniStream` wire decoders, and client/server `WebTransportSession` state machines.
   - **`sex-http::hpack_dynamic`**: Fuzzes `huffman_decode`, `huffman_decode_into`, `huffman_encode`/`huffman_encoded_len` (asserting exact roundtrip), `DynamicTable` (asserting `current_size() <= max_size()`), raw `HpackDecoder`, and stateful `HpackEncoder` <-> `HpackDecoder` roundtrips across all `IndexingMode` variants and dynamic table resizes.
   - **`sex-codecs::av1_obu_parser`**: Fuzzes `BitReader`, LEB128 roundtrip, `parse_obu_header`, `parse_obu_stream`, `parse_sequence_header`, `parse_frame_header`, `inspect_av1_stream`, and VP9 superframe/keyframe parsing.
   - **`sex-codecs::mp4_fmp4_demux`**: Fuzzes `parse_box_header`, `sample_flags_is_keyframe`, and chunked streaming `Fmp4Demuxer::with_limits` asserting `buffered_bytes() <= max_buffer_bytes`.
   - **`sex-codecs::opus_frame_decode`**: Fuzzes `OpusToc`, `parse_opus_head`, `parse_opus_tags`, `parse_opus_packet`, `audio_decoder_config_from_opus_head`, and `OpusTimingCalculator`.
   - **`sex-gl::{gltf_loader_web,post_process}`**: Fuzzes `trs_to_mat4`, `parse_glb` + world matrices/animation/Three.js renderables, `sanitize_hdr_channel` (finite non-negative invariant), `aces_filmic_safe` (finite `[0.0, 1.0]` invariant), and `PostProcessPipeline` (`compute_ssao_map`, `execute`).

3. **CI & Inventory Counts:**
   - `fuzz/Cargo.toml` `[[bin]]` targets: **93** (up from 91)
   - `.github/workflows/assurance.yml` CI fuzz bins: **67** (up from 65; both `cargo check --locked` and smoke loop updated)
   - Seeded target directories in `fuzz/seeds/`: **93** (up from 91)

## Verification Results

- `cd fuzz && cargo check --locked`: **PASS** (0 errors, 0 warnings in both new targets; `fuzz/Cargo.lock` untouched)
- `ruby -ryaml -e "YAML.load_file('.github/workflows/assurance.yml'); puts 'YAML OK'"`: **PASS (`YAML OK`)**
- `python3 -m unittest scripts/tests/test_competitive_matrix.py scripts/tests/test_wave22_architecture_invariants.py scripts/tests/test_wave29_rc_gate.py`: **PASS (18 tests OK)**
