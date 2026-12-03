# Wave 32, Lane 5 — HTML Session History, SPA Router, W3C Navigation API & Back-Forward Cache (BFCache)

- **Branch**: `next-wave/w32-l5-spa-navigation-router`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `crates/sex-web/src/spa_navigation.rs` (1,893 lines), `docs/handoff/ledger/2026-12-03-w32-l5-spa-navigation-router.md` (`crates/sex-web/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **HTML Session History, SPA Router, W3C Navigation API & BFCache (`crates/sex-web/src/spa_navigation.rs`)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies, 1,893 lines (< 2,000-line guardrail).
   - **URL & Origin Engine (`ParsedUrl`, `Origin`, `NavError`)**:
     - Self-contained RFC 3986 / WHATWG URL parser and relative resolver supporting absolute, protocol-relative, root-relative, path-relative (with `.`/`..` dot-segment normalization), query-only, and fragment-only references.
     - Enforces strict tuple origin matching (`scheme`, ASCII-lowercased `host`, normalized default `port`), opaque origins (`about:`, `file:`, `data:`), and same-document fragment-change detection.
   - **Session History Stack (`SessionHistory`, `HistoryEntry`, `HistoryState`, `ScrollPosition`, `ScrollRestoration`, `PopStateEvent`, `HashChangeEvent`)**:
     - `push_state(state, url)` and `replace_state(state, url)` enforce strict same-origin checks, returning `Err(NavError::SecurityError)` on cross-origin attempts without mutating history.
     - Truncates forward history entries on new `push_state` / `push_document`, preserves slot `key` while rotating `id` on `replace_state`, tracks `can_go_back()` / `can_go_forward()` / `can_go(delta)`, supports `back()` / `forward()` / `go(delta)`, and queues/returns `PopStateEvent` and `HashChangeEvent`.
     - Records per-entry `(scroll_x, scroll_y)` coordinates and automatically restores them on traversal when `ScrollRestoration::Auto` (suppressing auto-restore under `ScrollRestoration::Manual`).
   - **W3C Navigation API (`NavigationController`, `NavigateEvent`, `NavigationType`, `NavigateOptions`, `NavigationOutcome`)**:
     - `navigate(url, options, on_navigate)`, `reload(...)`, `back(...)`, `forward(...)`, `go(...)`, and `traverse_to(key, ...)` fire cancelable `NavigateEvent`s (`Push` | `Replace` | `Reload` | `Traverse`).
     - Supports `NavigateEvent::intercept()` / `intercept_with()` for same-origin SPA soft navigations (preserving `document_id` with no full document reload; rejecting cross-origin intercepts with `NavError::SecurityError`) and `prevent_default()` cancellation.
     - Tracks `current_entry` (`key`, `id`, `index`, `url`, `state`, `scroll_position`) and integrates directly with `BfCache` on cross-document Back/Forward traversals.
   - **Back-Forward Cache (`BfCache`, `BfCacheEligibility`, `BfCacheBlockReason`, `BfCacheSignals`, `BfCacheSnapshot`, `BfCacheStats`)**:
     - Evaluates eligibility via `BfCache::evaluate_eligibility`, blocking pages with `Cache-Control: no-store` (case-insensitive RFC 9111 directive parser), active `WebSocket` connections, active `WebRTC` peer connections, `unload` listeners, or non-HTTP(S) schemes.
     - Stores bounded page snapshots (`MAX_BFCACHE_ENTRIES = 6`, `DEFAULT_BFCACHE_MAX_BYTES = 64 MiB`) for instant 0 ms Back/Forward restores and evicts least-recently-used snapshots on capacity limits or `evict_under_memory_pressure(target_bytes)`.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-web/src/spa_navigation.rs -o /tmp/w32_l5_test && /tmp/w32_l5_test`: **PASS**
  - **13/13 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `#![forbid(unsafe_code)]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-web/src/lib.rs` left untouched; ready for clean integration (`pub mod spa_navigation;`).
