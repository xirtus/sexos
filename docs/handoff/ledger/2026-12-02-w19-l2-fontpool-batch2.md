# Wave 19, Lane 2 — SharedFontPool Migration Batch 2 (10 Apps)

- **Branch**: `next-wave/w19-l2-fontpool-batch2` (worktree `.worktrees/next-wave/l2-silk-shell-split`)
- **Scope**: 10 apps (`drag`, `files`, `filigree`, `gossip`, `hookup`, `jot`, `needle`, `pdf`, `peek`, `play`)
- **Status**: COMPLETE

## Summary

Migrated all 10 assigned apps from `sex-font`'s default `bundled-fonts` feature (static `include_bytes!` TTF blobs) to `default-features = false` (`shared-pool-only` mode) and updated every `src/` callsite to resolve faces through `sex_font::FontPoolClient` (`resolve_font_pool_only` / `resolve_best_pool_only` / `resolve_pool_only`) with clean `Option<Font<'static>>` handling when no `SharedFontPool` is mapped yet.

## Migrated Apps

| App | `Cargo.toml` Change | `src/` Changes | Target Verified | Result |
|---|---|---|---|---|
| `apps/drag` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/noir.rs`: `NoirPainter::with_pool` + `FontPoolClient` resolution for Geist Sans/Mono | `x86_64-sex-app.json` | PASS |
| `apps/files` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/thumbs.rs`, `src/usage.rs`: resolve Geist Sans via `FontPoolClient` | `x86_64-sex-app.json` | PASS |
| `apps/filigree` | `sex-font = { path = "../../crates/sex-font", default-features = false, features = ["inspect"] }` | `src/lib.rs`: replaced `EMBEDDED_FONTS` with `SYSTEM_FONT_SPECS` + `seeded_catalog_from_pool` / `seeded_catalog` via `FontPoolClient` | `x86_64-sex-app.json` + host (`--no-default-features`) | PASS |
| `apps/gossip` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/draw.rs`: `Face::font` -> `Option<Font<'static>>`, added `Face::with_pool` via `FontPoolClient` | `x86_64-sex-app.json` | PASS |
| `apps/hookup` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/draw.rs`: `Fonts::with_pool` + `FontPoolClient` resolution for Geist Sans/Bold/Mono | `x86_64-sex-std.json` | PASS |
| `apps/jot` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/noir.rs`: `NoirFont` faces -> `Option<Font<'static>>`, added `NoirFont::with_pool` with graceful fallback | `x86_64-sex-app.json` | PASS |
| `apps/needle` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/main.rs`: `text_pages` resolves Geist Mono via `FontPoolClient` with blank-page fallback | `x86_64-sex-std.json` + host | PASS |
| `apps/pdf` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/viewer.rs`: `Letters::with_pool` resolves Geist Mono via `FontPoolClient` | `x86_64-sex-std.json` + host | PASS |
| `apps/peek` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/noir.rs`: `NoirRenderer` faces -> `Option<Font<'static>>`, added `NoirRenderer::with_pool` with graceful fallback | `x86_64-sex-app.json` | PASS |
| `apps/play` | `sex-font = { path = "../../crates/sex-font", default-features = false }` | `src/captions.rs` (`Painter::with_pool`), `src/library.rs`, `src/main.rs`: resolve Geist Sans via `FontPoolClient` | `x86_64-sex-app.json` | PASS |

## Verification Commands

1. Zero remaining static bundled-font references in `src/` of all 10 apps:
   ```sh
   git grep -n "GEIST_\|JETBRAINS_\|NOTO_\|EMOJI\|sex_font::geist" \
     apps/drag/src apps/files/src apps/filigree/src apps/gossip/src apps/hookup/src \
     apps/jot/src apps/needle/src apps/pdf/src apps/peek/src apps/play/src
   ```
   Result: **0 matches**.
2. `no_std` SexOS app check (7 apps):
   ```sh
   cargo check --target x86_64-sex-app.json -Z build-std=core,alloc \
     -Z build-std-features=compiler-builtins-mem \
     -p drag -p files -p filigree -p gossip -p jot -p peek -p play
   ```
   Result: **PASS** (`0` errors, `0` new warnings).
3. `std` SexOS app check (3 apps):
   ```sh
   src="$(python3 scripts/sex_std_source.py)"
   __CARGO_TESTS_ONLY_SRC_ROOT="$src" cargo check \
     -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem \
     --target x86_64-sex-std.json -p hookup -p needle -p pdf
   ```
   Result: **PASS** (`0` errors, `0` new warnings).
4. Host check (`needle`, `pdf`, `filigree --no-default-features`):
   ```sh
   cargo check -p needle -p pdf && cargo check -p filigree --no-default-features
   ```
   Result: **PASS** (`0` errors, `0` new warnings).
