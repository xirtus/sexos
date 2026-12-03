# Wave 19, Lane 3 — `SharedFontPool` Migration Batch 3 & Direct Font Embed Cleanup

- **Branch**: `next-wave/w19-l3-fontpool-batch3` (from `40422bd77`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Status**: COMPLETE

---

## 1. `sex-font` `default-features = false` (`shared-pool-only`) Migration (8 Apps)

Switched all 8 apps' `sex-font` dependency in `Cargo.toml` to `default-features = false` and replaced static `sex_font::GEIST_*` references with zero-copy `sex_font::FontPoolClient` (`resolve_font_pool_only` over `"Geist Sans"` / `"Geist Mono"` with `Weight::Regular` / `Weight::Bold`) and optional `SXFP` pool binding hooks:

| # | App | Manifest | Source Changes |
|---|---|---|---|
| 1 | `apps/quil` (`quil-app`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/quil/src/main.rs`: `Painter.font` -> `Option<Font<'static>>`, added `bind_font_pool()`, resolved via `FontPoolClient::unmapped().resolve_font_pool_only(...)` with fallback glyph rendering when unmapped |
| 2 | `apps/settings` (`settings`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/settings/src/noir_ui.rs`: replaced `GEIST_SANS` / `GEIST_SANS_BOLD` / `GEIST_MONO` in `Glyphs::ensure_fonts()` with `FontPoolClient::unmapped().resolve_font_pool_only(...)`, added `bind_font_pool()` |
| 3 | `apps/shuttle` (`shuttle-app`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/shuttle/src/noir.rs`: replaced `GEIST_SANS` / `GEIST_MONO` in `NoirPainter::new()` with `with_font_pool(None)` backed by `FontPoolClient::try_bind_bytes(...)` |
| 4 | `apps/store` (`store`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/store/src/noir_ui.rs`: replaced `GEIST_SANS` / `GEIST_SANS_BOLD` / `GEIST_MONO` in `Glyphs::new()` with `with_font_pool(None)` backed by `FontPoolClient::try_bind_bytes(...)` |
| 5 | `apps/tailor` (`tailor`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/tailor/src/ui.rs`: replaced `GEIST_SANS` in `TailorUi::new()` with `with_font_pool(None)` backed by `FontPoolClient::try_bind_bytes(...)` |
| 6 | `apps/talk` (`talk`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/talk/src/ui.rs`: replaced `GEIST_SANS` / `GEIST_SANS_BOLD` / `GEIST_MONO` in `Fonts::new()` with `with_font_pool(None)` backed by `FontPoolClient::try_bind_bytes(...)` |
| 7 | `apps/tether` (`tether`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/tether/src/ui.rs`: replaced `GEIST_SANS` in `TetherUi::new()` with `with_font_pool(None)` backed by `FontPoolClient::try_bind_bytes(...)` |
| 8 | `apps/view` (`view`) | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `apps/view/src/canvas.rs`: added `font_pool: FontPoolClient<'static>` and `with_font_pool()` to `FontPainter`; replaced `GEIST_MONO` / `GEIST_SANS` in `lookup_or_draw()` with `self.font_pool.resolve_font_pool_only(...)` |

---

## 2. Bundled-Font Flag & Direct `.ttf` `include_bytes!` Cleanup (4 Apps)

| # | App | Changes |
|---|---|---|
| 9 | `apps/gestalt` (`gestalt`) | `apps/gestalt/Cargo.toml`: removed `features = ["bundled-fonts"]` from `vectorcraft-engine` |
| 10 | `apps/moan-studio` (`moan-studio-sexos`) | `apps/moan-studio/Cargo.toml`: removed `features = ["default_fonts"]` from `egui`; `apps/moan-studio/src/extras.rs`: removed both static `.ttf` `include_bytes!` embeds (`Geist-Regular.ttf`, `GeistMono-Regular.ttf`) and replaced with runtime `std::fs::read` from `/system/fonts/` (and `assets/fonts/geist/` fallback), cleanly skipping font override when absent |
| 11 | `apps/tassel` (`tassel`) | `apps/tassel/Cargo.toml`: removed `features = ["default_fonts"]` from `egui` |
| 12 | `apps/vegavis` (`vegavis`) | `apps/vegavis/Cargo.toml`: removed `features = ["default_fonts"]` from `egui` |

---

## 3. Verification Results

- **8 `sex-font` `no_std` SexOS apps** (`x86_64-sex-app.json`):
  ```bash
  cargo check --target x86_64-sex-app.json \
    -Z build-std=core,compiler_builtins,alloc \
    -Z build-std-features=compiler-builtins-mem \
    -p quil-app -p settings -p shuttle-app -p store -p tailor -p talk -p tether -p view
  ```
  Result: **PASS** (exit 0, 0 new warnings across all 8 apps).
- **4 `std` / `hermit` SexOS apps** (`x86_64-sex-std.json`):
  ```bash
  cargo check --target x86_64-sex-std.json \
    -Z build-std=std,panic_abort \
    -p tassel -p gestalt -p moan-studio-sexos -p vegavis
  ```
  Result: **PASS** (exit 0).
- **Host check** (`gestalt`, `moan-studio-sexos`, `vegavis`):
  - `gestalt`, `moan-studio-sexos`, and `vegavis` all check cleanly on host (`aarch64-apple-darwin`); `tassel` is `hermit`-only (`sex_egui::run_ui`) and verified on `x86_64-sex-std.json`.
- **Static embed & feature-flag sweep**:
  - Confirmed zero `GEIST_*` / `JETBRAINS_*` references, zero `bundled-fonts` / `default_fonts` Cargo feature flags, and zero `.ttf` `include_bytes!` embeds remain across all 12 migrated apps.
