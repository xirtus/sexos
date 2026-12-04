# Megawave port: sexdisplay library modules and SilkBar status pills

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`) as new files, waves 1-36.
Commits: 1cce4504 (SIMD blits), 4a89f04c (springs, corner/shadow LUTs), a0cedd0d (frame pacer),
70ad8fe4 (Night Shift, a11y filters, wallpaper cache), d4499fa4 (monitors), 2c5e479e (status pills),
0a975d1b (capture), d3dbc721 (scene graph), 3badaa86 (frame pipeline), b770e059 (HDR/P3, subpixel
text, VRR pacer), cdb47ec3 (damage regions, cursor plane), 885c8673 (live compositor),
0b937648 (liquid glass, wallpaper accent), 35e2f9e5 (glass compositor pass), 1586de58 (WebGPU
surface bridge).

## What came over
- `servers/sexdisplay/src/`: a11y_filter, capture, color_temp, cursor_plane, damage_regions,
  decor_lut, frame_pace, frame_pipeline, glass_compositor_pass, hdr_gamut, liquid_glass,
  live_compositor, monitors, scene_graph, simd_blit, spring, subpixel_text, vrr_pacer,
  wallpaper_accent, wallpaper_cache, webgpu_surface_bridge.
  They are `pub mod`s of the sexdisplay **library** (`lib.rs`) only. `main.rs` (held by #969)
  is not touched, so the Display binary that ships in the image is unchanged and still has no
  heap; several of these modules use `alloc` and must not be added to `main.rs` as they are.
- `servers/silkbar/src/status_pills.rs`, compiled into SilkBar as an unused module
  (`#[allow(dead_code)]`; it uses no heap). Nothing draws the pills yet.
- `scripts/display_modules_host_gate.sh` (runs `cargo test -p sexdisplay --lib` and the
  status-pill tests) and a CI step for it.

## Left out
- `hotswap_state.rs` (W40 "SXSX zero-drop live hotswap state capsule"): carries a home-made
  SHA-256 as its integrity trailer, and nothing restores Display state from it.
- `compositor.rs`, `row_raster.rs`, `panel_render.rs`, `font_5x7.rs` and the 2,500-line
  `main.rs` slimming (W5): code moved out of `main.rs`, which is held by #969. The additions to
  `bitmap_stores.rs`, `bitmap_transaction.rs` and `chrome_candy.rs` only serve that move and wait
  with it.
- Wall-clock benchmarks: `simd_blit::microbenchmark_simd_vs_scalar`, the timed half of the
  row-diff test, and the timings/println of the 1080p frame-pipeline benchmark (its pixel and
  occlusion asserts stay, now fed a fixed synthetic frame time).
- The `#[path = "..."]` copies that `frame_pipeline` and `live_compositor` made of their
  sibling modules for stand-alone builds: they compiled `glass_compositor_pass` twice in the
  library. The modules now use `crate::` paths.
- Live-path changes (damage band coalescing, decoration LUTs, SilkBar idle wake, glass/frost
  SIMD, Space-slide springs) are separate PRs or follow-ups; see their own ledger notes.
  glass/frost SIMD is held: the image target is built `-sse,-sse2,+soft-float`, so SSE2/AVX2
  paths in a live server first need the kernel to save vector state for user tasks.

## Changed while porting
- Unused `mut`/assignment warnings in `simd_blit` silenced (three AVX2 `asm!` spans write back
  pointers they do not read again).

## Fixed after Codex review
- `simd_blit`: the hand-written SSE2/AVX2 `asm!` blocks now declare every XMM/YMM register as
  clobbered (they overwrote registers the compiler could hold live values in), and the x86
  vector paths compile only when the build target has SSE2. On the soft-float image target
  every entry point uses the scalar path.
- `scene_graph`: removing, replacing or clearing nodes marks the graph dirty, so
  `FramePipeline::render_if_dirty` redraws when a window goes away.
- `frame_pipeline`: the back buffer is cleared unless opaque, resolvable ops tile the viewport
  (translucent ops used to count, so they blended over the previous frame); node opacity now
  applies to premultiplied and straight-alpha buffers.

## Tests
`cargo test -p sexdisplay --lib` (151 pass), status_pills and idle_wake via `rustc --test`,
`scripts/tests/` files that mention silkbar or sexdisplay (409 pass), image builds of sexdisplay
and silkbar for `x86_64-sex.json` with the image builder's flags, `scripts/key_bytes.py` on silkbar.
