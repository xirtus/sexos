# Wave 13, Lane 2 — Kaleidoscope PWA Manifest & Native SXUI App Mode Bridge Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w13-l2-kaleidoscope-pwa-sxui` (base: `02c0c3ba4`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l2-silk-shell-split`
- **Exclusive Scope**: `crates/sex-web/src/pwa_manifest.rs`, `crates/sex-web/src/sxui_bridge.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w13-l2-kaleidoscope-pwa-sxui.md`

## Implemented Changes

### 1. W3C Web App Manifest Parser, Scope Matcher & Installability Evaluator (`crates/sex-web/src/pwa_manifest.rs`)
- Implemented `#![no_std]` + `alloc` recursive-descent JSON parser (`WebAppManifest::parse`) supporting `name`, `short_name`, `id`, `description`, `start_url`, `scope`, `display` (`Fullscreen` / `Standalone` / `MinimalUi` / `Browser`), `display_override` (`WindowControlsOverlay` / `Tabbed` / `Borderless` / standard modes), `theme_color`, `background_color`, `icons` (with multi-size & `purpose` parsing), and `shortcuts`, with UTF-16 surrogate pair decoding and depth limiting (`MAX_JSON_DEPTH = 32`).
- Added CSS color parsing (`parse_css_color`: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`, `rgb(...)`, `rgba(...)`, named colors) returning `0xAARRGGBB`.
- Implemented URL canonicalization and scope enforcement (`resolve_url`, `resolve_start_url`, `resolve_scope`, `is_in_scope`) enforcing same-origin rules (with default port normalization) and path-segment boundaries.
- Added DPI-aware icon selection (`select_best_icon`) ranking exact pixel matches, `"any"` scalable vector assets, smallest larger raster (`>= desired_px`), and largest fallback raster with optional `IconPurpose` filtering.
- Implemented `evaluate_installability` and `evaluate_installability_with_registry` returning `InstallabilityReport` verifying secure context (`https://`, `http://localhost`, `http://*.localhost`, `127.0.0.1`, `[::1]`), valid manifest, `>= 192px` (or `"any"`) icon, app-mode display, and active Service Worker readiness.

### 2. Native SexOS SXUI App-Mode Bridge (`crates/sex-web/src/sxui_bridge.rs`)
- Implemented `PwaWindowDescriptor` and `SxuiAppBridge` mapping a `WebAppManifest` to a native SexOS SXUI App-Mode window:
  - `SxuiChromeStyle` derivation (`Frameless`, `AppTitlebar`, `MinimalControls`, `WindowControlsOverlay`, `StandardBrowser`).
  - Titlebar accent color from `theme_color` plus integer Rec.709 luminance-based `contrasting_foreground`.
  - Deterministic FNV-1a `app_id` (`derive_pwa_app_id`), least-privilege `CollarCapabilityProfile` (`pku_isolated = true`, `allow_notifications` synced with permission state), and `LauncherDesktopEntry` with `.desktop` serialization and in-scope shortcut filtering.
  - App lifecycle (`install_app`, `install_from_manifest`, `uninstall_app`), scope-aware navigation routing (`should_open_in_app_window`), icon badging (`set_badge`, `clear_badge`, `badge_count`), and bounded permission-gated native notification queue (`NotificationPermission`, `enqueue_notification` with Web Notifications `tag` replacement & scope-checked `action_url`, `pop_notification`, `drain_notifications`).

### 3. Public Exports (`crates/sex-web/src/lib.rs`)
- Exported `pub mod pwa_manifest;` and `pub mod sxui_bridge;` and re-exported their primary types and functions at the crate root.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | **PASS** — 0 new warnings; 106 unit tests (incl. 6 new `pwa_manifest` + 3 new `sxui_bridge`) + 29 integration tests = **135 passed, 0 failed** |
