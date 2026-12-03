# Wave 24, Lane 9 — SexFont UAX #9 BiDi Layout & `COLR`/`CPAL` Color Emoji

- **Branch**: `next-wave/w24-l9-sexfont-bidi-emoji`
- **Exclusive write scope**: `crates/sex-font/`, `docs/handoff/ledger/2026-12-02-w24-l9-sexfont-bidi-emoji.md`
- **Status**: COMPLETE

---

## 1. UAX #9 Bidirectional Layout Engine (`crates/sex-font/src/bidi_layout.rs`)

- `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`.
- Implements core UAX #9 classification (`BidiClass::{L, R, AL, EN, AN, ES, ET, CS, WS, ON, LRI, RLI, FSI, PDI}`), paragraph base direction detection (`BaseDirection::{Auto, Ltr, Rtl}`, P2/P3), explicit isolate level stack (`LRI`/`RLI`/`FSI`/`PDI`, X1–X8), isolating run sequences (BD13/X10), weak type resolution (W2–W7), paired-bracket & neutral resolution (N0/BD16, N1, N2), implicit level assignment (I1/I2), and visual left-to-right reordering (L1/L2).
- Supports RTL paired-bracket mirroring (`()[]{}<>`, `«»`, `‹›`) via `mirror_bracket`, `BidiRun::visual_chars`, and `visual_reorder_text`.
- Outputs visually-ordered `BidiRun` slices (`byte_range`, `level`, `is_rtl()`, `slice()`).

## 2. `COLR` v0 / `CPAL` v0 Color Emoji & Sequence Resolver (`crates/sex-font/src/emoji_color_table.rs`)

- `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`.
- Strict bounds-checked big-endian binary parsers for OpenType `CPAL` v0 (`CpalTable`, BGRA-to-`Rgba8`) and `COLR` v0 (`ColrTable`, `ColorLayer`, `ResolvedColorLayer`, `PALETTE_FOREGROUND = 0xFFFF`), rejecting truncated headers/arrays, unsupported versions, and out-of-bounds indices.
- `EmojiSequenceResolver`: clusters ZWJ sequences (`U+200D`), Fitzpatrick skin-tone modifiers (`U+1F3FB..=U+1F3FF`), variation selectors (`U+FE0F` / `U+FE0E`), and regional indicator flag pairs (`U+1F1E6..=U+1F1FF`).
- Integer-only Porter-Duff source-over RGBA8 compositor (`blend_src_over`, `composite_color_layers`) for painter's-order multi-layer glyph compositing.

## 3. Exports (`crates/sex-font/src/lib.rs`)

- Exported `pub mod bidi_layout;` and `pub mod emoji_color_table;` under `#[forbid(unsafe_code)]` with crate-root re-exports for core types and functions.

---

## Verification

- `cargo test --locked -p sex-font`: **61 passed, 0 failed, 0 new warnings** (47 unit tests including 11 new BiDi + COLR/CPAL/emoji tests, plus 3 `fallback`, 5 `render`, 6 `styles` integration tests).
- `cargo test --locked -p sex-font --no-default-features`: **40 passed, 0 failed, 0 new warnings** (all 11 new tests run unconditionally in `shared-pool-only` mode).
