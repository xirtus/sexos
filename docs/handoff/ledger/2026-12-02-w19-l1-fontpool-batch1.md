# Wave 19, Lane 1 — `SharedFontPool` Migration Batch 1 (10 Apps)

- **Branch:** `next-wave/w19-l1-fontpool-batch1`
- **Scope:** Strictly 10 apps (`aftercare`, `batik`, `bodice`, `brootlite`, `burlesque`, `calendar`, `climax`, `corset`, `crossdress`, `crush`)
- **Feature Gate:** `crates/sex-font` defaults to `bundled-fonts` (25 static `include_bytes!` blobs, ~9.17 MiB). Setting `default-features = false` enters `shared-pool-only` mode, gating `GEIST_*`, `JETBRAINS_*`, `NOTO_*`, `EMOJI*`, `geist()`, `geist_weight()`, `ColorEmoji::embedded()`, and `Fallback::embedded*()` while keeping `SharedFontPool` / `FontPoolClient` (`resolve_font_pool_only`, `try_bind_bytes`, etc.) available zero-copy.

## Migrated Apps (10 / 10)

| # | App | Target | `Cargo.toml` | `src/` Migration | `cargo check` |
|---|---|---|---|---|---|
| 1 | `apps/aftercare` | `x86_64-sex-std.json` (`std,panic_abort`) | `sex-font` -> `default-features = false` | `src/noir.rs`: `NoirPainter::from_shared_pool` via `FontPoolClient::try_bind_bytes` + `resolve_font_pool_only` (`"Geist Sans"`, `"Geist Mono"`) | PASS (0 errors, 0 warnings) |
| 2 | `apps/batik` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | No direct `sex_font::` references | PASS (0 errors, 0 warnings) |
| 3 | `apps/bodice` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/draw.rs`: `Face.font` -> `Option<Font<'static>>`, added `Face::from_shared_pool` resolving `"Geist Mono"` via `FontPoolClient`; graceful `None` in `coverage()` | PASS (0 errors, 0 warnings) |
| 4 | `apps/brootlite` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/draw.rs`: `TextPainter::from_shared_pool` via `FontPoolClient::try_bind_bytes` + `resolve_font_pool_only` (`"Geist Sans"` Regular & Bold) | PASS (0 errors, 0 warnings) |
| 5 | `apps/burlesque` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | No direct `sex_font::` references | PASS (0 errors, 0 warnings) |
| 6 | `apps/calendar` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/draw.rs`: `Face.font` -> `Option<Font<'static>>`, added `Face::from_shared_pool` resolving `"Geist Mono"` via `FontPoolClient`; graceful `None` in `coverage()` | PASS (0 errors, 0 warnings) |
| 7 | `apps/climax` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | No direct `sex_font::` references | PASS (0 errors, 0 warnings) |
| 8 | `apps/corset` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/noir.rs`: `NoirPainter::from_shared_pool` via `FontPoolClient::try_bind_bytes` + `resolve_font_pool_only` (`"Geist Sans"`, `"Geist Mono"`) | PASS (0 errors, 0 warnings) |
| 9 | `apps/crossdress` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/noir.rs`: `NoirPainter::from_shared_pool` via `FontPoolClient::try_bind_bytes` + `resolve_font_pool_only` (`"Geist Sans"`, `"Geist Mono"`) | PASS (0 errors, 0 warnings) |
| 10 | `apps/crush` | `x86_64-sex-app.json` (`core,compiler_builtins,alloc`) | `sex-font` -> `default-features = false` | `src/draw.rs`: `Face.font` -> `Option<Font<'static>>`, added `Face::from_shared_pool` resolving `"Geist Mono"` via `FontPoolClient`; graceful `None` in `coverage()` | PASS (0 errors, 0 warnings) |

## Subtleties & Notes

- **Zero static `bundled-fonts` references remain** in any of the 10 apps (`rg` confirmed zero matches for `GEIST_*`, `JETBRAINS_*`, `NOTO_*`, `EMOJI*`, `sex_font::geist*`, `Fallback::embedded*`, `ColorEmoji::embedded`).
- **Transitive `sex-app` note:** `crates/sex-app/Cargo.toml` currently still depends on `sex-font` with default features enabled (out of scope for W19-L1). Because all 10 apps here have both `default-features = false` in their own `Cargo.toml` and zero `bundled-fonts`-gated symbol references in `src/`, they will automatically drop all static font blobs once `crates/sex-app` is switched to `default-features = false` without requiring any further app changes.
- **Unmapped fallback behavior:** `NoirPainter::new()`, `TextPainter::new()`, and `Face::new()` delegate to `from_shared_pool(None)` and degrade cleanly without panicking or calling `sex_pdx::task_finish(4)` when no `SXFP` v1 pool region is mapped yet.

## Verification Commands

```bash
cargo check --target x86_64-sex-app.json \
  -Z build-std=core,compiler_builtins,alloc \
  -Z build-std-features=compiler-builtins-mem \
  -p batik -p bodice -p brootlite -p burlesque -p calendar -p climax -p corset -p crossdress -p crush

cargo check --target x86_64-sex-std.json \
  -Z build-std=std,panic_abort \
  -p aftercare
```

Both commands exited `0` with 0 errors and 0 warnings in all 10 migrated apps.
