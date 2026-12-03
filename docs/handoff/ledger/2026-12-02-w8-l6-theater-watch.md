# Wave 8, Lane 6 — Qupid Theater Mode & Brootlite Watchlist

- **Branch**: `next-wave/w8-l6-theater-watch`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/play/`, `apps/brootlite/`, `docs/handoff/ledger/2026-12-02-w8-l6-theater-watch.md`

## Summary of Changes

### 1. Qupid Theater Mode (`apps/play/src/theater.rs`, mounted in `apps/play/src/main.rs`)
- Built a pure `#![no_std]` (zero-allocation) `TheaterController`:
  - **OSD Auto-Hide Timer**: `OSD_HIDE_MS = 2_500` ms countdown via `note_activity`, `set_paused`, `set_osd_hovered`, and `tick_osd`; stays visible indefinitely while paused or hovered and restarts the countdown on resume/unhover.
  - **`SkipSegment` (`SkipKind::{Intro, Recap, Credits}`)**: Sorted fixed-capacity segment table (`MAX_SKIP_SEGMENTS = 16`) with automatic prompt lookup (`active_skip_prompt`), non-destructive dismissal (`dismiss_active_skip`), and 1-key skip action (`trigger_skip`) returning the target `end_ms`.
  - **Subtitle Sync Fine-Tuning**: `sub_delay_ms` adjusted in `±50 ms` steps (`step_sub_earlier`, `step_sub_later`, `nudge_sub_delay`, `reset_sub_delay`) clamped to `±10_000 ms`, plus `subtitle_lookup_ms` cue timestamp translation.
  - **Playback Speed Step Table**: Canonical 7-step table (`0.50x, 0.75x, 1.00x, 1.25x, 1.50x, 1.75x, 2.00x`) represented in both permille (`500..=2000`) and Q8 fixed-point (`128..=512`), with `speed_up`, `speed_down`, `reset_speed`, and `media_advance_ms`.
  - **Picture-in-Picture**: `PipCorner::{TopLeft, TopRight, BottomLeft, BottomRight}` with clockwise cycling (`cycle_pip_corner`) and 16:9 `PipRect` clamping strictly within `[0, screen_w) x [0, screen_h)`.
- Added 5 host unit tests (`rustc --test`).

### 2. Brootlite Watchlist & Up-Next Auto-Advance (`apps/brootlite/src/watchlist.rs`, mounted in `apps/brootlite/src/main.rs`)
- Built a pure `#![no_std]` + `alloc` `WatchlistStore`:
  - **Personal Watchlist**: `add`, `remove`, `contains`, and `list_by_added` (sorted by `added_at_ms` descending with deterministic ID tie-breaking, bounded to `MAX_WATCHLIST_ENTRIES = 512`).
  - **Continue Watching Shelf**: `record_progress`, `remove_continue_watching`, and `continue_watching` sorted by `last_watched_ms` descending, automatically dropping items at `>= 92%` completion (`WATCHED_COMPLETE_PCT = 92`).
  - **Series Next-Episode Resolver**: `next_episode(season, episode, season_lengths)` and `resolve_up_next(...)` advancing mid-season episodes, rolling across season finales (skipping empty seasons), returning `None` at series finale, and generating canonical Stremio v3 `<series_id>:<season>:<episode>` handoff targets for Qupid.
- Added 3 host unit tests (`rustc --test`).

## Verification Results

- `rustc --test --edition 2021 apps/play/src/theater.rs`: **PASS** (5 passed, 0 failed)
- `rustc --test --edition 2021 apps/brootlite/src/watchlist.rs`: **PASS** (3 passed, 0 failed)
- `cargo check --manifest-path apps/play/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 new warnings)
- `cargo check --manifest-path apps/brootlite/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings)
