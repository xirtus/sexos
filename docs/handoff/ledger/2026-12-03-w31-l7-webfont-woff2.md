# Wave 31 Lane 7 — WebFont `@font-face`, WOFF1/WOFF2 Container Validator, and Dynamic `WebFontRegistry`

- **Date**: 2026-12-03
- **Lane**: W31-L7 (`l7-browser-creative`)
- **Branch**: `next-wave/w31-l7-webfont-woff2`
- **Crate**: `sex-font` (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`)

## Summary of Changes

1. **CSS `@font-face` Rule Parser (`crates/sex-font/src/webfont_woff2.rs`)**:
   - Implemented `FontFaceRule::parse_css` and `FontFaceRule::parse_stylesheet` with CSS comment stripping and quote/paren-aware declaration splitting (safe for `data:font/woff2;base64,...` URIs).
   - Added `FontDisplay` (`Auto`, `Block`, `Swap`, `Fallback`, `Optional` with CSS block/swap period timelines), `FontStyle` (`Normal`, `Italic`, `Oblique(i16)`), `FontWeightRange` (static weights, keywords `normal`/`bold`, and variable ranges `100 900`), `FontFormatHint` (`Woff2`, `Woff`, `TrueType`, `OpenType`), `FontSrc` (`Local`, `Url`), and `UnicodeRange` (single codepoints, explicit `U+0025-00FF` ranges, and `U+4??` wildcards).
   - Computes canonical `family_hash` via `sex_font::shared_pool::family_hash` for zero-friction interoperability with `SharedFontPool`.

2. **WOFF1 (`wOFF`) & WOFF2 (`wOF2`) Container Validator & Table Directory Parser (`crates/sex-font/src/webfont_woff2.rs`)**:
   - Implemented `WoffContainer::parse`, `parse_woff1`, and `parse_woff2` supporting TrueType (`0x00010000`), CFF (`OTTO`), Apple TrueType (`true`), and TTC (`ttcf`) flavors.
   - Enforces declared length matching, reserved-field zero checks, table count bounds (`MAX_WOFF_TABLES = 256`), metadata/private block bounds, compressed-vs-original length checks, and SFNT decompression bomb protection (`MAX_SFNT_BYTES = 16 MiB`).
   - Added WOFF2 `decode_uint_base128` (rejecting leading zeros and `u32` overflows), `decode_255_uint16`, full 60-entry `WOFF2_KNOWN_TAGS` lookup plus literal 4-byte tag fallback (`index == 63`), and WOFF2 §5.1 `glyf`/`loca` transform-version validation.

3. **Origin-Scoped `WebFontRegistry` for `SharedFontPool` (`crates/sex-font/src/webfont_woff2.rs`)**:
   - Matches `(origin, family, weight, italic, codepoint)` against registered `@font-face` rules with `unicode-range` subsetting and strict origin isolation.
   - Tracks `FontLoadState` (`Unloaded`, `Loading`, `Loaded`, `Failed`) and computes `FontDisplayAction` (`UseWebFont`, `BlockInvisible`, `UseFallback`) honoring `font-display` block/swap windows.
   - Provides `resolve_with_pool` to seamlessly fall back to `SharedFontPool::find_best` whenever a WebFont is unloaded, failed, or in a swap/fallback window.
   - Enforces per-origin, single-font, and global byte caps with deterministic LRU eviction (`origin_evictions`, `global_evictions`) plus `evict_origin` for tab teardown.

4. **Module Wiring (`crates/sex-font/src/lib.rs`)**:
   - Exposed `#[forbid(unsafe_code)] pub mod webfont_woff2;` and re-exported public types and helpers at the crate root.

5. **Unit Test Verification**:
   - Added 13 unit tests in `webfont_woff2::tests` covering `@font-face` parsing, `unicode-range` wildcards/ranges, `data:` URI stylesheet extraction, WOFF1/WOFF2 valid directory parsing, `UIntBase128`/`255UInt16` decoding, malformed magic/length/SFNT-bomb rejection, `WebFontRegistry` subset matching, `font-display` timelines, `SharedFontPool` fallback, and per-origin + global LRU eviction.
   - `cargo test -p sex-font --lib webfont_woff2`: **13 passed, 0 failed, 0 warnings**
   - `cargo test -p sex-font --lib`: **60 passed, 0 failed, 0 warnings**
   - `cargo test -p sex-font --lib --no-default-features`: **53 passed, 0 failed, 0 warnings**
