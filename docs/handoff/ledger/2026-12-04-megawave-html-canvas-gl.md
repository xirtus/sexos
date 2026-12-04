# Megawave port: sex-html, sex-canvas and sex-gl modules

2026-12-04. New host-tested modules from Gemini's `backup/megawave/integrated`
branch (fork point `236e25a3`), brought over as a diff onto master. Apart from
the layout text-width cache below, they are standalone library modules with
their own tests; the browser does not call them yet.

What came over:
- sex-html: `invalidation` (wave 1, `2d567da27`); `css_modern`, `grid`
  (wave 9, `35086c2c5`); `a11y_tree`, `aria_roles` (wave 12, `81ce335e7`);
  `cascade_layers`, `container_queries` (wave 15, `ccf42c710`); `event_dispatch`,
  `shadow_dom` (wave 20, `dd88f53dd`); `css_animations`, `mutation_range`
  (wave 24, `b40b06b2e`); `css4_selectors_funcs`, `editing_forms`,
  `flexbox_layout`, `html5_tree_builder`, `observers_raf`, `stacking_scroll` and
  the `wpt_html_css_conformance` integration test (wave 31).
- sex-html layout (wave 1, `02db78f52`): `CachingHost`, a direct-mapped cache in
  front of `Host::text_width` and `Host::metrics` used by `layout_in`, plus the
  `text_cache` test that counts host calls. This changes the live layout path
  (same results, fewer host calls). It also uses the `vertical_bp` value that
  master computes but never reads (removes that warning), and drops one
  `parent.clone()` in the style pass in `lib.rs`.
- sex-canvas: `path_fast` (wave 11); `svg_raster`, `text_canvas` (wave 20);
  `canvas_filters`, `offscreen_canvas` (wave 24); `svg2_canvas2d_gpu` (wave 33).
- sex-gl: `webgl2_ext` (wave 9); `webgpu_compute` (wave 10); `threejs_materials`
  (wave 11); `webxr_stereo` (wave 15); `canvas_gl_bridge` (wave 20);
  `gltf_loader_web`, `post_process` (wave 24); `threejs_scene_graph`,
  `webgl2_glsl300`, `wgsl_webgpu_render` and the `wpt_3d_graphics` test
  (wave 33). All are CPU-side: there is no GPU backend behind them.
- Fuzz: `fuzz_css_container_xr`, `fuzz_html5_flex_stacking_css4`,
  `fuzz_html_a11y_tree`, `fuzz_wgsl_webgl2_threejs_svg2` with their seeds and
  `[[bin]]` entries; `fuzz/Cargo.toml` gains `sex-canvas` and `sex-gl`.

Reworded:
- `svg2_canvas2d_gpu`: "Hardware-Accelerated" and "GPU-ready" dropped (it emits a
  backend-neutral command list).
- `flexbox_layout` "Complete W3C" and `webgl2_glsl300` "Full State Machine" lost
  "Complete"/"Full".
- `wpt_html_css_conformance.rs` and `wpt_3d_graphics.rs` say they are
  hand-written cases modelled on WPT (and Three.js usage), not the upstream
  suite, with no pass-rate figure.

Fixed on the way (found by running the fuzz targets, which did not run clean):
- `html5_tree_builder` panicked on markup like `<!do€type`: the `<!doctype`,
  `public` and `system` checks sliced the string by bytes through a multi-byte
  character. They compare bytes now (same for `span` in `grid`). Test added.
- `a11y_tree::compute_accessible_description` panicked for an id outside the
  DOM, unlike `compute_accessible_name`; it now returns an empty string. Test
  added.
- The fuzz targets' own byte readers read the length byte after computing the
  bytes left (slicing past the end), and some sliced strings inside a UTF-8
  character. Fixed in the targets.

Left out (cross-crate, to follow once the other crates land):
- Fuzz targets that also need new sex-js, sex-http, sex-web, sex-codecs,
  sex-webaudio or sex-font modules: `fuzz_es2022_dom_mv3`,
  `fuzz_editing_observers_woff2_a11y`, `fuzz_js_fastvm_esm`,
  `fuzz_kaleidoscope_js_dom`, `fuzz_kaleidoscope_http_media`,
  `fuzz_threejs_canvas_idb`, `fuzz_wasm_webgpu`, `fuzz_webaudio_canvas_gl`,
  `fuzz_web_fetch_ws_fmp4`, `fuzz_av1_opus_sse_glb`.
- `fuzz_gltf_pbr` (needs polyamour, creative lane).

Checks: `cargo test -p sex-html -p sex-canvas -p sex-gl` (host); release build
of `apps/web` for `x86_64-sex-app.json`; the four fuzz targets built without
sanitizer (debug assertions on), run over their seeds and fuzzed 45-60 s each,
clean after the fixes above.

Review fixes (Codex review on the PR):
- `css4_selectors_funcs`: `[attr^=..]`, `[attr$=..]` and `[attr|=..]` sliced
  the attribute value by the expected value's byte length and panicked on
  values like "é"; they compare bytes now (case-insensitive path too). Test.
- `offscreen_canvas::fill_rect` without a filter only composited inside the
  rectangle, so `copy`, `source-in`, `destination-in` and the like left the
  outside untouched; operators that change pixels under a transparent source now
  composite the whole canvas (transparent outside the rect), as the filtered
  path already did. Test.
- `canvas_filters::apply_filter_chain` fused consecutive colour matrices and so
  skipped the clamp between them (`brightness(2) brightness(0.5)` came out
  unchanged). A matrix is fused with the next only when it can never leave
  `[0, 1]`; otherwise it is applied first. Test.
