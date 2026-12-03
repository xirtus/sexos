# Wave 23, Lane 8 — `sex-app` Optional Bundled-Fonts Decoupling

- **Branch**: `next-wave/w23-l8-sex-app-fontpool-opt`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l8-office-ai-suite`
- **Exclusive write scope**: `crates/sex-app/Cargo.toml`, `crates/sex-app/src/text_field.rs`, `docs/handoff/ledger/2026-12-02-w23-l8-sex-app-fontpool-opt.md`
- **Status**: COMPLETE

---

## 1. Root Cause

`crates/sex-app/Cargo.toml` previously declared `sex-font = { path = "../sex-font" }` without `default-features = false`, and `crates/sex-app/src/text_field.rs` unconditionally referenced `sex_font::GEIST_SANS` and `sex_font::GEIST_MONO`. Because `sex-font`'s default feature enables `bundled-fonts`, Cargo feature unification transitively re-enabled `sex-font/bundled-fonts` for every app depending on `sex-app` even when the app itself set `sex-font = { path = "../../crates/sex-font", default-features = false }`.

## 2. Changes

- **`crates/sex-app/Cargo.toml`**:
  - Switched `sex-font` to `default-features = false`.
  - Kept `default = ["heap"]` (without `bundled-fonts`) so callers retain the SDK `#[global_allocator]` while no longer pulling bundled font blobs transitively.
  - Added explicit opt-in feature `bundled-fonts = ["sex-font/bundled-fonts"]`.
- **`crates/sex-app/src/text_field.rs`**:
  - Replaced direct `sex_font::GEIST_SANS` / `sex_font::GEIST_MONO` references in `RichTextInput::new` with `bind_font_pool(None)`, backed by `sex_font::FontPoolClient`.
  - Added `RichTextInput::with_font_pool(Option<&'static [u8]>)` and `RichTextInput::bind_font_pool(Option<&'static [u8]>)`: resolves Geist Sans / Geist Mono zero-copy from a mapped `SharedFontPool` via `resolve_font_pool_only` when `bundled-fonts` is off, or via `resolve_font` with static fallback when `bundled-fonts` is enabled.
  - Updated `RichTextInput::draw_text_span` to render using the resolved `self.font_mono` / `self.font_sans` fields directly instead of re-parsing static blobs on each draw call.

## 3. Verification

- `cargo check --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p sex-app --no-default-features`: **PASS (0 warnings)**
- `cargo check --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p sex-app --features bundled-fonts`: **PASS (0 warnings)**
- `cargo check --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p sex-app -p settings -p files -p play -p brootlite`: **PASS (0 errors)**
- `cargo check --target x86_64-sex-app.json -Z build-std=core,compiler_builtins,alloc -Z build-std-features=compiler-builtins-mem -p store -p tether`: **PASS (0 errors)**
- `cargo tree -p sex-app -e features -i sex-font` (plus `settings`, `play`, `brootlite`): confirmed `sex-font` resolves with **no** `bundled-fonts` or `default` feature enabled transitively through `sex-app`.
