# Noto fallback fonts

Drawn by Display when Geist lacks a character (`crates/sex-font/src/fallback.rs`).
All are Noto fonts by Google and Adobe under the SIL Open Font License 1.1 (`OFL.txt`),
taken from Ubuntu's `fonts-noto-core`, `fonts-noto-cjk` and `fonts-noto-color-emoji`
packages by `scripts/gen_fallback_fonts.py`:

- `NotoSansMono-Regular.ttf`, `NotoSansSymbols2-Regular.ttf`: unchanged.
- `NotoSansCJK-SC-Subset.otf`: Noto Sans CJK SC cut to GB2312, JIS X 0208, KS X 1001 and
  Big5 level 1 characters, kana, Hangul compatibility jamo and full-width forms (a
  modified version, as the OFL allows; the reserved name is kept in its name table only
  as the source's).
- `emoji-36.sxe`: the single-scalar emoji of Noto Color Emoji as 36x36 4-bit coverage,
  shaded by lightness, for monochrome text. Format in `fallback.rs`.
- `emoji-color-32.sxc`: the same emoji in colour, 32x32, a 16-colour palette (one
  entry transparent) and 4-bit indices each, for colour text (Weft's `color-emoji`).
  Format in `fallback.rs` (`ColorEmoji`).

Script faces for the shared font pack (`crates/sex-font/src/stack.rs`, packed into
`fonts.pack` by `crates/sex-font/examples/make_font_pack.rs`), built by
`scripts/gen_script_fonts.py` from the same packages. The pack carries the
`*-UI.otf` cuts of Chinese, Japanese and Korean (only the characters of SexOS's own
words); the larger cuts below serve host builds and the coming language packs:

- `NotoSansGreek-UI-Regular.ttf`, `NotoSansGreek-UI-Bold.ttf`: Noto Sans cut to Greek and
  Coptic plus Greek Extended, for Greek interface text.
- `NotoSansGeorgian-Regular.ttf`, `NotoSansGeorgian-Bold.ttf`: Mkhedruli, Mtavruli and
  Asomtavruli, unchanged otherwise.
- `NotoSansHebrew-Bold.ttf`: the bold weight beside the regular one.
- `NotoSansCJK-TC-Subset.otf`: Noto Sans CJK TC cut to Big5 (both levels) and Bopomofo,
  so Taiwan Chinese gets Traditional shapes.
- `NotoSansCJK-JP-Subset.otf`: Noto Sans CJK JP cut to JIS X 0208 and kana, so Japanese
  gets Japanese shapes.
- `NotoSansCJK-KR-Hangul.otf`: Noto Sans CJK KR cut to all 11,172 Hangul syllables and
  jamo, so any Korean word draws; the SC subset only had 2,350. Hanja come from the SC face.

The face for a Han character follows the display language (Simplified, Traditional,
Japanese or Korean); Hangul always uses the KR face and Bopomofo the TC face.
