# Wave 20 Lane 5 — Kaleidoscope Live Browser Session & Cinema Bridge Wiring

- **Date**: 2026-12-02
- **Branch**: `next-wave/w20-l5-kaleidoscope-live-app`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Scope**: `apps/kaleidoscope/Cargo.toml`, `apps/kaleidoscope/src/lib.rs`, `apps/kaleidoscope/src/main.rs`, `apps/kaleidoscope/src/browser_session.rs`, `apps/kaleidoscope/src/cinema_bridge.rs`

## Summary

Wired `sex-web`'s core browser engines into Kaleidoscope (`#![no_std]` + `alloc`, preserving the 19,000-byte `Browser` stack budget in `main.rs`):

1. **Live Multi-Tab Browser Session (`apps/kaleidoscope/src/browser_session.rs`)**:
   - `BrowserSession` unifies `PagePipeline`, `FrameScheduler`, `TabMemoryCompactor`, `PrivacyShields`, `AutofillController`, `MediaSessionHub`, and `SxuiAppBridge` into a single cohesive tab/window runtime:
     - **Navigation pre-flight**: Runs `PrivacyShields::check_request_with_cname` (direct trackers + CNAME-cloaking unwrapping), `PagePipeline::before_request` (`DomainBlocker` + `SiteCompatRules` URL rewrite/tracking-param stripping/Qupid hints + `AssetCache`), and attaches `Sec-GPC: 1`.
     - **Active/background tab lifecycle**: Drives `FrameScheduler` at 120/240 Hz in foreground and throttles to 60 Hz when backgrounded; synchronizes tab protection flags into `TabMemoryCompactor` so memory-pressure compaction freezes/discards idle background tabs while strictly preserving active, pinned, audible, media-playing, and unsaved-form tabs.
     - **Autofill & Passkey gating**: Routes tab autofill queries and fills through `AutofillController` enforcing same-origin frames/form-actions, HTTPS secure contexts, explicit user gestures, and punycode/lookalike phishing warnings.
     - **PWA installability & SXUI native-app promotion**: Evaluates W3C/Kaleidoscope installability (`evaluate_installability`) and promotes qualifying tabs to native SXUI app windows via `SxuiAppBridge`.
2. **1-Click Cinema Mode Bridge (`apps/kaleidoscope/src/cinema_bridge.rs`)**:
   - `CinemaBridge` extracts active video stream metadata from `PagePipeline`'s `DocumentOutcome::NativeMedia` (`YtVideoInfo`) or an explicit stream URL, extrapolates exact millisecond position/rate from `MediaSession`, constructs and validates a `SXCH` v1 `CinemaHandoffPayload` enforcing strict same-origin cookie/referrer scoping, cleanly pauses the source tab in `MediaSessionHub` while reclaiming L1/L2 caches in `TabMemoryCompactor` to save RAM, and queues the `SXCH` v1 packet for Qupid (`apps/play`).
3. **Host-Testable Library & Binary Wiring (`apps/kaleidoscope/src/lib.rs`, `apps/kaleidoscope/src/main.rs`, `apps/kaleidoscope/Cargo.toml`)**:
   - Added `sex-web` dependency and gated x86_64-only `sex-pdx`/`sex-graphics`/`silkclient` behind default feature `sexos` so host unit tests run cleanly with `--no-default-features` while SexOS target builds retain all defaults unchanged.
   - Mounted `browser_session` and `cinema_bridge` in both `src/lib.rs` and `src/main.rs`.

## Verification

- `cargo test -p kaleidoscope --lib --no-default-features`: **7 passed, 0 failed** (tracker/CNAME-cloaked navigation blocking + `Sec-GPC: 1`, memory-pressure compaction preserving audible/pinned/active tabs, phishing/cross-origin/insecure/no-gesture autofill refusal, 240/120/60 Hz `FrameScheduler` pacing, PWA installability & SXUI promotion, 1-click `SXCH` v1 Cinema handoff round-trip with tab pause + RAM reclamation, and cross-origin token/referrer leakage refusal).
- `cargo check -p kaleidoscope --target x86_64-sex.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings in new modules).
- `python3 scripts/check_tls_platform.py`: **PASS**.
