# Wave 3, Lane 7 — Browser Privacy Blocker, Tab Suspender & Splicy 4K Proxy Planner

- **Branch**: `next-wave/w3-l7-privacy-proxy`
- **Worktree**: `.worktrees/next-wave/l7-browser-creative`
- **Scope**: `crates/sex-web/`, `apps/splicy/`, `docs/handoff/ledger/2026-12-02-w3-l7-privacy-proxy.md`

## Summary of Changes

### 1. Built-In Browser Privacy Blocker (`crates/sex-web/src/blocker.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Added `#![no_std]` + `alloc` `DomainBlocker` with zero-allocation, O(labels) 64-bit FNV-1a hashed suffix-label matching (`a.b.c` -> `b.c` -> `c`) and zero regex overhead.
- Added `extract_host`, `fnv1a_lower_bytes`, `fnv1a_domain`, built-in starter tracker/ad ruleset (`DEFAULT_TRACKER_RULES`, 54 domains via `DomainBlocker::with_default_rules()`), per-site allowlist exceptions, global domain exceptions, scoped `(site, target)` exceptions, `BlockDecision`, and live `BlockStats` (`checked`, `blocked`, `allowed_by_exception`, `blocked_permille()`).
- Added 4 host unit tests covering URL/host extraction, case-insensitive suffix-label boundaries, per-site/scoped/global exceptions with stats tracking, and toggle/removal behavior.

### 2. Idle Tab Suspender Policy (`crates/sex-web/src/tab_suspend.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Added `#![no_std]` + `alloc` `TabSuspender`, `TabSuspendConfig`, `TabRecord`, `TabState` (`Active | Background | Suspended`), `SuspendReason` (`IdleTimeout | MemoryBudget`), and `SuspendDecision`.
- Automatically selects LRU background tabs to suspend when idle `> idle_timeout_ms` or when total browser memory exceeds `mem_budget_bytes`, while strictly protecting active, pinned, audio-playing, and dirty-form (`has_unsaved_form`) tabs from ever being suspended.
- Added tab lifecycle helpers (`upsert_tab`, `remove_tab`, `activate_tab`, `wake_tab`, flag/memory mutators) and 4 host unit tests.

### 3. Splicy 4K Proxy-Clip Planner & Frame-Rate Conformer (`apps/splicy/src/proxy.rs`, re-exported from `apps/splicy/src/lib.rs`)
- Added `no_std`-compatible, `#![forbid(unsafe_code)]` `ProxyPlanner`, `ProxyClipPlan`, `ProxyScale` (`Auto`, `Half`, `Quarter`), `ProxyCodec` (`ProResProxy`, `DnxhdLb`, `H264Intra`, `HevcProxy`), `RenderPurpose` (`Playback`, `Scrubbing`, `Export`), `ProxyStatus`, and `MediaSource`.
- Computes macroblock-16 aligned `1/2` or `1/4` proxy dimensions (`align_macroblock_16`, `compute_proxy_dimensions`), exact `u128` bitrate & storage estimates (`estimate_bitrate_bps`, `estimate_storage_bytes`), and playback-vs-export source selection (export always routes to `Original` unless `OfflineOriginal`).
- Added exact reduced-rational `FrameRate` and `FrameRateConformer` supporting 23.976 / 24 / 25 / 29.97 / 30 / 50 / 59.94 / 60 fps (`timeline_to_source_floor`, `timeline_to_source_nearest`, `timeline_to_source_exact`, inverse mappings) with zero drift over 10-hour+ timelines.
- Added 3 host unit tests covering macroblock-16 alignment, bitrate/storage and playback-vs-export routing, and 10-hour zero-drift verification across all 64 frame-rate pairs.

## Verification

| Command | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | PASS (35 lib tests + all integration tests passed, 0 failed; +8 new tests: 4 `blocker`, 4 `tab_suspend`) |
| `cargo test --locked --no-default-features --lib -p splicy` | PASS (26 passed, 0 failed; +3 new `proxy` tests) |
