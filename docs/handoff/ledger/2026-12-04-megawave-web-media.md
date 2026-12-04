# Megawave port: sex-web, sex-codecs, sex-webaudio and Kaleidoscope modules

2026-12-04. Modules from Gemini's `backup/megawave/integrated` branch (fork
point `236e25a3`), brought over as a diff onto master. Apart from the paint
changes below, they are library modules with their own tests that the browser
does not call yet.

What came over:
- sex-web paint path (wave 1, `02db78f52`): item culling against the viewport
  and clips (with counters), a text-width cache in `Fonts`, a reused glyph
  buffer in `text_run`, span fills for opaque rectangles and rounded-rect
  middles, a nearest-neighbour image blit without per-pixel division, plus
  `cache` (bounded asset cache), `find_in_page`, `smooth_scroll` and the
  `paint_culling` test. **This changes what `apps/web` draws each frame** (same
  pixels intended; host tests pass) and wants a look on the x17.
- sex-web modules: `blocker`, `tab_suspend` (wave 3); `downloads`,
  `reader_mode` (wave 4); `bookmarks` (wave 5); `session_tabs` (wave 6);
  `mse_buffer`, `yt_compat` (wave 7); `page_pipeline` (wave 8);
  `pku_tab_sandbox` (wave 9); `devtools`, `service_worker` (wave 11);
  `webauthn`, `webrtc` (wave 12); `pwa_manifest`, `sxui_bridge` (wave 13);
  `frame_scheduler`, `memory_compactor` (wave 16); `cinema_handoff`,
  `media_session` (wave 17); `autofill_passkey`, `privacy_shields` (wave 18);
  `fetch_streams`, `websocket_client` (wave 20); `history_clipboard`,
  `mv3_extensions` (wave 24); `web_workers` (wave 30); `accessibility_ime`
  (wave 31); `client_hints_shields`, `oauth_auth_flow`, `oopif_isolation`,
  `spa_navigation` (wave 32); `webrtc_realtime` (wave 33);
  `collar_web_permissions`, `devtools_profiler` (wave 34); the origin-isolation
  test file (wave 22). `lib.rs` gains the module list and re-exports.
- sex-codecs: `mp4_fmp4_demux`, `webcodecs_api` (wave 20); `av1_obu_parser`,
  `opus_frame_decode` (wave 24); `h264_vp9_nal`, `video_4k60_eme` (wave 33).
  Bitstream parsers and state machines; they do not decode video.
- sex-webaudio: `quantum_graph` (wave 9); `audio_worklet`, `spatial_panner`
  (wave 20); `voice_aec_jitter` (wave 33).
- apps/kaleidoscope gains a `lib.rs` so its new modules can be host-tested
  (`cargo test -p kaleidoscope --lib --no-default-features`); the binary's
  `sex-pdx`, `sex-graphics` and `silk-client` deps move behind a default `sexos`
  feature (on for the image build) and `sex-web` becomes a dependency. Modules:
  `browser_session`, `cinema_bridge` (wave 20), `site_compat_harness` (wave 24),
  `local_ai_copilot`, `x9_tab_teleport` (wave 34). `main.rs` is unchanged, so
  the binary does not include them (megawave added four of them to `main.rs` as
  dead code).
- Fuzz: `fuzz_4k60_eme_webrtc_h264_vp9`, `fuzz_copilot_devtools_collar_perms`,
  `fuzz_oopif_spa_shields_oauth`, `fuzz_pwa_sxui`, `fuzz_reader_downloads`,
  `fuzz_web_autofill_shields`, `fuzz_web_blocker`, `fuzz_web_cache`,
  `fuzz_webrtc_webauthn`, `fuzz_yt_mse` with their seeds and `[[bin]]` entries;
  `fuzz/Cargo.toml` gains `sex-web`, `sex-codecs`, `sex-webaudio`.

Reworded:
- `formal_origin_isolation.rs` is now `property_origin_isolation.rs`, an
  invariant/property test suite; its `proof_*` tests are `check_*`.
- `pku_tab_sandbox` and `oopif_isolation` say they compute PKU keys and PKRU
  values but do not program the hardware.
- `collar_web_permissions`: the "hardware privacy shutter" is a state the caller
  reports.
- `reader_mode` lost "Safari-grade"; `yt_compat` "Conquers heavy JS video
  sites" became "extracts player metadata"; `mse_buffer` "never OOMs" became a
  byte budget; `webrtc_realtime` and `voice_aec_jitter` no longer name Discord
  or Google Meet; `video_4k60_eme` is a "media pipeline model"; BFCache
  "instant 0 ms" restores became restores without reloading.
- Kaleidoscope: `site_compat_harness` is synthetic web conformance fixtures
  (offline pages shaped like five popular sites, not live pages) and its
  "pass 100 percent" test name lost the percentage; `local_ai_copilot` "100%
  Private On-Device AI" is an on-device copilot with extractive summaries and
  TF-IDF retrieval (there is no model).

Fixed on the way (found by running the fuzz targets, which did not run clean):
- `smooth_scroll`: with bounce on, shrinking the range (`set_bounds`) left the
  position far past the overscroll band, and a glide started with leftover
  fling velocity could overshoot it. Both now stay inside the band. Test added.
- `downloads::sanitize_filename`: truncating a long name could cut on a dot and
  form `..` with the extension (`aaa..bin`); dots at the cut are dropped. Test
  added.
- `fuzz_web_blocker` asserted that `sub.<host>` always matches a rule added for
  `<host>`, which does not hold for hosts with `:` or IPv6 forms; the check is
  now limited to plain DNS names. The targets' own byte readers and string
  slicing were fixed as in the other slices.

Left out:
- `sex-web/tests/bench_kaleidoscope.rs` (wave 23): wall-clock budgets asserted
  in debug builds fail in the container (3 of 6), and it needs sex-html/sex-js
  modules from the other slices.
- Kaleidoscope `top20_conquest_harness` (wave 32): scores 20 "top sites"
  against a hard-coded capability list, so its 20/20 is a constant.
- Kaleidoscope `unified_conquest_engine` (wave 34) and `conquest_ui_controller`
  (wave 35): a parallel simulation of the browser (own toy HTML parser; "script
  execution" counts scripts), not the real engine.
- Kaleidoscope `x9_sync_vault` (wave 24): syncs passkeys with a home-made
  SHA-256-CTR stream cipher; needs a rewrite on a vetted AEAD.
- Kaleidoscope `live_fetch_pipeline` (wave 36): needs the sex-http slice's
  modules; can follow once both land.
- Fuzz targets needing other slices or lanes: `fuzz_es2022_dom_mv3`,
  `fuzz_gc_intern_sched`, `fuzz_editing_observers_woff2_a11y`,
  `fuzz_wasm_jit_workers_loop`, `fuzz_web_fetch_ws_fmp4`, `fuzz_web_pipeline`,
  `fuzz_webaudio_canvas_gl`, `fuzz_kaleidoscope_http_media`,
  `fuzz_av1_opus_sse_glb`, `fuzz_bookmarks_color`, `fuzz_interop_bridges`,
  `fuzz_session_subtitles`, `fuzz_splicy_timeline`,
  `fuzz_kaleidoscope_silk_glass_ui`, `fuzz_conquest_engine_teleport`.

Checks: `cargo test -p sex-web -p sex-codecs -p sex-webaudio` and
`cargo test -p kaleidoscope --lib --no-default-features` (host); release builds
of `apps/web` (`x86_64-sex-app.json`) and `apps/kaleidoscope` (`x86_64-sex.json`
with the stage's `--cfg aes_force_soft --cfg polyval_force_soft`); the ten fuzz
targets built without sanitizer (debug assertions on), run over their seeds and
fuzzed 30-60 s each, clean after the fixes above.

Review fixes (Codex review on the PR):
- `audio_worklet::SpscQueue` was `Sync` with `push`/`pop` on `&self`, so two
  threads could pop the same slot (double drop). The queue is no longer `Sync`;
  `push`/`pop` take `&mut self`, and `split` gives one `Producer` and one
  `Consumer` (each `Send`, neither `Clone` nor `Sync`). `MessagePort` methods
  and `AudioWorkletProcessor::process`'s port take `&mut`; the node gains
  `port_mut`. Test moves boxed items across threads through the split ends.
- `oauth_auth_flow`: a code-flow callback carries no ID token, so the nonce
  check rejected every valid OIDC callback and burned its state. The callback
  now checks a nonce only when an ID token came on the redirect;
  `VerifiedOAuthSession` carries the expected nonce and
  `verify_id_token_nonce` checks the token-exchange ID token. Test.
