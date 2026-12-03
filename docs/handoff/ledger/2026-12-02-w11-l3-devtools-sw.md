# Wave 11, Lane 3 — Kaleidoscope DevTools Inspector & Service Worker Cache API

- **Branch**: `next-wave/w11-l3-devtools-sw`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Scope**: `crates/sex-web/`, `docs/handoff/ledger/2026-12-02-w11-l3-devtools-sw.md`

## Summary of Changes

1. **Built-in Browser DevTools Inspector (`crates/sex-web/src/devtools.rs`)**:
   - `#![no_std]` + `alloc` implementation re-exported from `crates/sex-web/src/lib.rs`.
   - **DOM Box-Model Inspector**: `BoxRect`, `EdgeInsets`, `BoxModel` (`from_content_box` / `from_border_box` deriving `content`, `padding`, `border`, and `margin` rects), and `DomBoxInspector` with specificity-aware `hit_test(px, py)` and translucent 4-band DevTools overlay painting directly onto `sex_web::Target` (`paint_selected_overlay` / `paint_box_model`).
   - **Network Waterfall Timeline Recorder**: `NetworkWaterfall`, `NetworkEntry`, `NetworkSummary`, and `ResourceKind` recording `dns_us`, `tls_us`, `ttfb_us`, `download_us`, `status`, `bytes`, `from_cache`, and `blocked`, plus bounded ring eviction, `slowest(limit)`, and aggregate transfer/span summaries.
   - **Console Ring Log**: Fixed-capacity `ConsoleRing` with `ConsoleLevel::{Log, Warn, Error}`, `source`, `line`, `timestamp_us`, drop tracking, level filtering, and per-level counts.
   - **Performance Flame-Slice Profiler**: `FlameProfiler`, `FlameSlice`, and `Hotspot` with nested `begin_span`/`end_span`, automatic unwinding of unclosed inner spans, accurate `self_us` vs inclusive `duration_us` attribution, and deterministic `top_hotspots` / `top_hotspots_by_total` ranking.
   - **Unified Facade**: `DevTools` combining all four panels with `clear_all()`.

2. **Service Worker & Offline Cache API (`crates/sex-web/src/service_worker.rs`)**:
   - `#![no_std]` + `alloc` implementation re-exported from `crates/sex-web/src/lib.rs`.
   - **Scope-Prefix URL Routing**: `ServiceWorkerRegistry` with `register(scope, script_url)`, same-origin enforcement, path-boundary longest-prefix `match_scope(url)` across `SwState::Activated` registrations, versioned updates, lifecycle state transitions, `unregister`, and per-route `RouteRule` strategy/bucket overrides.
   - **Cache Storage Named Buckets**: `CacheStorage` (`open`, `get`, `has`, `put`, `match_request`, `match_in`, `delete`, `delete_cache`, `keys`) and `CacheBucket` with `#fragment` normalization, `ignore_search` matching, freshness metadata (`CachedResponse::is_fresh`, `etag`), and optional per-bucket byte-budget LRU eviction.
   - **Offline PWA Fetch Strategies**: `FetchStrategy::{CacheFirst, NetworkFirst, StaleWhileRevalidate}`, `fetch_with_strategy`, and `ServiceWorkerEngine` with an `offline` toggle and `SwStats` telemetry so PWAs work offline natively in Kaleidoscope.

## Verification

Commands:
- `cargo check --locked -p sex-web` — passed with 0 warnings in `sex-web`.
- `cargo test --locked -p sex-web`:
  - **Unit tests (`src/lib.rs`)**: `86 passed; 0 failed` (6 new `devtools::tests`, 4 new `service_worker::tests`, 76 existing)
  - **Integration tests (8 suites)**: `29 passed; 0 failed`
  - **Total**: **115 passed; 0 failed; 0 ignored**
