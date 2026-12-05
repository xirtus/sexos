# Megawave port: Weft, sex-font and silk-client library modules

Ported from Gemini's `backup/megawave/integrated` (fork point `236e25a3`) as a diff, waves 16-40.
Commits: 4613d54c, 78258fcd (wave 16 glyph atlas), 5ff3c4c4, 48890605 (wave 16 layout arena),
26cb9a62, 308e313d, 71cd18d9, 9476be0c, f0f5df46, 05b8e8dc (sex-font); 0a25fbbe, 82b7415e,
f45a459b, b3193cf0, 77baa888, 217995e7, c117cf74, b770062d (Weft); 56794a44 (silk-client).

## What came over
- sex-font: `GlyphAtlas` (shelf-packed, LRU), `ShaperFast` (kerning/ligatures/wrapping),
  `bidi_layout` (UAX #9 subset), `emoji_color_table` (COLR/CPAL), `shared_pool` (the `SXFP` v1
  font-pool format) and `FontPoolClient`, `webfont_woff2` (`@font-face` parser, WOFF1/WOFF2
  container validator; it does not decompress WOFF2), an LRU in `cache`, and a
  `bundled-fonts` feature that is on by default, so every existing user keeps its fonts.
- Weft: `LayoutArena`, `LayoutCache`, `SpringAnimator`, motion presets, design tokens with a
  WCAG contrast check, focus ring, code editor model, chart widget, command bar, split view,
  drag and drop with its overlay, breadcrumbs and context menus, virtual list / data table,
  theme presets, shortcut registry and toast queue.
- silk-client (`silkclient`): `batch_codec` (CRC-checked frame batches).
- Fuzz targets `fuzz_sexfont_atlas_shaper`, `fuzz_weft_widgets`, `fuzz_weft_editor_chart`.

## Left out
- `crates/weft/tests/bench_ui_layout.rs`: wall-clock benchmarks that assert timings; one
  fails in a debug build on a shared machine.
- The apps' switch to pool-only fonts (`FontPoolClient::unmapped().resolve_font_pool_only`)
  and `default-features = false` on sex-font: nothing on SexOS maps an `SXFP` pool yet, so
  those apps would draw no text. The pool code is here for when a server publishes one.

## Changed while porting
- `zc_transport` (SPSC descriptor ring) taken out after review: the channel is `Sync` with `&self`
  push/pop, so safe code could run two producers on one slot (data race), and the doorbell can be
  lost when the consumer drains while the producer publishes. Nothing uses it yet; it stays on
  backup/megawave/integrated until it gets owned producer/consumer handles and a wakeup handshake.
- `webfont_woff2::strip_css_comments` kept bytes as `char`s, which mangled non-ASCII names
  (`Café` -> `CafÃ©`); it now keeps UTF-8 bytes whole (test added).

## Tests
`cargo test -p sex-font`, `-p weft`, `-p silkclient`; `cargo check` of the three fuzz targets;
`cargo check` of Weft's users (velvet, filigree, cabaret, leather-samples, moan, kaleidoscope).

## Fix after first CI run
sexdisplay has no allocator, and the ported sex-font made `extern crate alloc` unconditional, so the
image build failed ("no global memory allocator found"). The allocating sex-font modules (bidi_layout,
emoji_color_table, glyph_atlas, pool_client, shaper_fast, webfont_woff2) now sit behind a new `alloc`
feature (off by default; on under `cfg(test)` and for the fuzz crate). sexdisplay builds again for x86_64-sex.
