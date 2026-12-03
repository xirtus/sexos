# Wave 16, Lane 5 — SexFont LRU Glyph Atlas & Fast Kerning/Ligature Shaper

- **Branch**: `next-wave/w16-l5-sexfont-glyph-atlas`
- **Exclusive write scope**: `crates/sex-font/`, `docs/handoff/ledger/2026-12-02-w16-l5-sexfont-glyph-atlas.md`
- **Status**: COMPLETE

---

## 1. Pure-Rust 2D Shelf-Packed LRU Glyph Atlas (`crates/sex-font/src/glyph_atlas.rs`)

- `#![forbid(unsafe_code)]`, `#![no_std]` + `alloc`.
- **Types**:
  - `AtlasKey { font_id: u32, glyph_id: u16, px_size_q6: u32, subpixel_bin: u8 }`
  - `AtlasRegion { x: u32, y: u32, w: u32, h: u32 }` with `intersects`, `union`, `area`, `is_empty`, `right`, `bottom`
  - `AtlasTelemetry` (`width`, `height`, `entry_count`, `shelf_count`, `hits`, `misses`, `evictions`, `shelf_evictions`, `repacks`, `used_pixels`, `total_pixels`, `hit_rate`, `fill_ratio`)
  - `AtlasError` (`OversizedGlyph`, `BitmapLengthMismatch`)
- **Behavior**:
  - Packs 8-bit coverage bitmaps into a single contiguous row-major `Vec<u8>` texture with configurable inter-glyph padding (default `1` texel) and zero-area glyph support (e.g. space).
  - Tracks minimal dirty upload bounding rectangle via `dirty_rect()` and `take_dirty_rect()` for incremental GPU texture uploads.
  - Under capacity pressure, evicts the least-recently-used shelf tall enough for the incoming glyph (zeroing its band and expanding dirty rect), or repacks the hottest resident entries when a taller shelf is required.
  - Exposes `get`, `peek`, `insert`, `get_or_insert_with`, `copy_region`, `clear`, `hit_rate`, `fill_ratio`, and `telemetry`.

## 2. Fast Latin/ASCII + Programming-Ligature Shaper (`crates/sex-font/src/shaper_fast.rs`)

- `#![forbid(unsafe_code)]`, `#![no_std]` + `alloc`, zero-regex.
- **Types**:
  - `ShaperFast`, `ShapedGlyph`, `AsciiGlyphMetric`, `KernTable`, `LigatureRule`, `WrapMode` (`WordBoundary`, `Greedy`), `LineMetrics`, `WrappedText`.
- **Behavior**:
  - **O(1) ASCII fast path**: direct `[AsciiGlyphMetric; 128]` array lookup with `ShaperFast::monospace`, `ShaperFast::proportional_default`, and `ShaperFast::from_font`.
  - **Pairwise kerning**: `KernTable` with `default_latin(px_size)` (`AV`, `To`, `We`, `fi`, `VA`, `LT`, etc.) and `from_font_ascii(&Font, size_q6)`.
  - **Programming ligatures**: toggleable longest-match byte-prefix substitution for `->`, `=>`, `!=`, `==`, `<=`, `>=`, `::` plus `add_ligature` for custom multi-character rules, preserving monospace total advance width.
  - **Line wrapping**: `WordBoundary` (breaking on ASCII whitespace with oversized-word character fallback and hard `\n` support) and `Greedy` modes returning per-line `LineMetrics` and baseline-relative `ShapedGlyph` positions.

## 3. Exports (`crates/sex-font/src/lib.rs`)

- Unconditionally enabled `extern crate alloc;` alongside `#![no_std]`.
- Exported `pub mod glyph_atlas;` and `pub mod shaper_fast;` and re-exported primary public types.

## 4. Verification

- `cargo test --locked -p sex-font`: **50 passed, 0 failed, 0 warnings** (36 unit + 3 fallback + 5 render + 6 styles; +11 new unit tests).
- `cargo check --locked -p sex-font --no-default-features`: **PASS (0 warnings)**.
- `cargo test --locked -p sex-font --no-default-features`: **29 passed, 0 failed, 0 warnings**.
- `cargo test --locked -p sex-font --features inspect`: **55 passed, 0 failed, 0 warnings**.
