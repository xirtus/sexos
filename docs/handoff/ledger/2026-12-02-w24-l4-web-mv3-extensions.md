# Wave 24, Lane 4 — Manifest V3 Extensions, Session History API & Async Clipboard Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w24-l4-web-mv3-extensions` (base: `ee1062fa5`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l4-storage-net-speed`
- **Exclusive Scope**: `crates/sex-web/src/mv3_extensions.rs`, `crates/sex-web/src/history_clipboard.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w24-l4-web-mv3-extensions.md`

## Implemented Changes

### 1. Collar-Sandboxed Manifest V3-Lite Extension & Userscript Runtime (`crates/sex-web/src/mv3_extensions.rs`)
- Implemented `#![no_std]` + `alloc` Manifest V3-lite extension and userscript runtime re-exported from `crates/sex-web/src/lib.rs`:
  - **`ExtensionManifest`**: Recursive-descent `#![no_std]` JSON parser (`parse_json`) requiring `manifest_version == 3`, plus Greasemonkey/Tampermonkey `==UserScript==` metadata block parser (`parse_userscript`).
  - **`HostPermission`**: Strict least-privilege MV3 match-pattern parser and URL matcher (`https://*.example.com/*`, exact hosts, default-port normalization, wildcard paths) with containment checks (`is_subsumed_by`).
  - **Privileged Scheme Protection**: Unconditionally blocks `sexos://`, `about:`, `chrome://`, `javascript:`, `data:`, `blob:`, `file:`, and other internal schemes both at manifest/pattern/redirect registration time and at runtime evaluation (including under `<all_urls>`).
  - **`ExtensionRegistry` & `CollarExtensionGrant`**: Enforces Collar host-scope containment and capability flags (`allow_dnr`, `allow_redirect`, `allow_modify_headers`, `allow_content_scripts`), denying undeclared hosts or ungranted actions.
  - **`DeclarativeNetRequest` (`DnrRule`, `DnrAction::{Block, Redirect, ModifyHeaders, Allow}`)**: Priority-ordered `evaluate_request` selecting highest numeric `priority`, with MV3 tie-breaking (`Allow` > `Block` > `Redirect` > `ModifyHeaders`) and full telemetry (`ExtensionStats`).
  - **`ContentScriptSpec` Scheduler**: Phase-ordered `schedule_content_scripts` / `schedule_all_phases` (`RunAt::DocumentStart` -> `RunAt::DocumentEnd` -> `RunAt::DocumentIdle`) respecting `exclude_matches`, `all_frames`, host permissions, and privileged-scheme isolation.
- Added 6 unit tests covering wildcard & least-privilege host matching, `sexos://`/`about:` scheme blocking, Collar capability/host denials, DNR priority + `Allow` override + header modification, phased content script scheduling, and userscript header parsing + redirect scheme guard.

### 2. W3C Session History, WHATWG `UrlSearchParams` & Gesture-Gated Async Clipboard (`crates/sex-web/src/history_clipboard.rs`)
- **`HistoryStack`**: W3C HTML session history (`push_state`, `replace_state`, `back`, `forward`, `go(delta)`) with relative URL and dot-segment resolution, strict same-origin enforcement (`HistoryError::CrossOriginUrl`), forward-branch truncation, configurable max entry cap (`DEFAULT_MAX_HISTORY_ENTRIES = 256`), and `PopStateEvent` emission.
- **`UrlSearchParams`**: WHATWG ordered multi-map with `application/x-www-form-urlencoded` percent-encode/decode (`+` <-> space), `append`, `set` (in-place update + duplicate removal), `delete` / `delete_value`, `get` / `get_all`, `has` / `has_value`, stable `sort`, and `to_query_string`.
- **`ClipboardApi`**: Gesture-gated W3C Async Clipboard (`read_text`, `write_text`) requiring a W3C secure context (`https://` / `http://localhost`), focused document, active transient user gesture, valid non-expired/non-revoked per-origin Collar `ClipboardLease`, and payload byte cap (`DEFAULT_MAX_CLIPBOARD_BYTES = 1 MiB`), rejecting silent background clipboard scraping and recording `ClipboardStats`.
- Added 4 unit tests covering `HistoryStack` same-origin enforcement + back/forward/go + `PopStateEvent`, max entry cap eviction + `replace_state`, `UrlSearchParams` round-trip & mutations, and gesture-gated clipboard security (no gesture, unfocused tab, insecure HTTP, missing/expired/revoked lease, size cap).

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web --lib` | **PASS** (152 passed, 0 failed, 0 new warnings; includes 10 new unit tests: 6 `mv3_extensions` + 4 `history_clipboard`) |
| `cargo test --locked --release -p sex-web` | **PASS** (152 unit tests + 47 integration/formal/bench tests = **199 passed, 0 failed**, 0 warnings in `sex-web`) |
