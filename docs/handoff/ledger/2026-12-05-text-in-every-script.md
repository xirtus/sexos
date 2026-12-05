# Text in every script: one shared font pack, per-script fallback

Thread "Let SexOS switch display language", stage 2a (on top of PR #1099).

Why: Tatami and most apps draw with Geist only, which has no Greek, Georgian, Hebrew or
CJK, so those languages showed '?'. Noto had no Georgian at all, the CJK subset had only
Simplified shapes and 2,350 Hangul syllables.

What:
- `crates/sex-font/src/stack.rs`: script faces (Greek, Georgian, Hebrew with bold, Arabic,
  Devanagari, Thai, CJK SC/TC/JP/KR, mono, symbols), chosen per character; Han shapes
  follow the display language. Faces parse lazily on first use, so English never parses
  one.
- `scripts/gen_script_fonts.py`: the new Noto cuts (see assets/fonts/noto/README.md).
- `fonts.pack` (SXFP, ~12 MB, `make_font_pack` example, build stage `font_pack`) is a
  Limine module. `kernel/src/boot_memory.rs init_font_pack` maps it read-only (one copy)
  into Display, Shell, Spindle and every program row; `sex_pdx::fonts::pack()` finds it.
  ABI: new region id 0x6200, slot 1100 (spec/abi_inputs.sha256 refreshed).
- `sex_app::fonts::pick(primary, ch, bold)`: primary face first, then the stack.
- Tatami `noir_ui::Glyphs` draws and measures through it, and lays right-to-left runs in
  visual order with mirrored brackets (`sex_shape::bidi`).

Measured (host, release, 17 pages x 30 rounds, 1280x800, English): 2.80 ms per full
page render after vs 2.83 ms before (noise). Tatami program 1,590,760 -> 1,648,160 bytes.
Boot-time cost of loading the 12 MB module still to be measured on the x17.

Test: `cargo test -p settings every_language_draws_its_own_letters` (with
TATAMI_SNAP_DIR it dumps languages.ppm); `bench_english_pages` (ignored) times pages.
