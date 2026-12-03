# Wave 7, Lane 6 — Qupid & Brootlite Slick Integrated Media Experience

- **Branch**: `next-wave/w7-l6-qupid-brootlite`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l6-toolkit-spindle`
- **Write Scope**: `apps/play/`, `apps/brootlite/`, `docs/handoff/ledger/2026-12-02-w7-l6-qupid-brootlite.md`

## Summary of Changes

### 1. Qupid Unified Playback Engine (`apps/play/src/queue_sync.rs`, mounted in `apps/play/src/main.rs`)
- Built a pure `#![no_std]` + `alloc` `QupidEngine` composing:
  - **`PlaybackQueue`**: Up Next insertion (`insert_up_next`), deterministic Fisher-Yates shuffle (`set_shuffle(enabled, seed)` using SplitMix64 while keeping the active item anchored at index 0), `RepeatMode::{Off, One, All}`, and seamless Brootlite stream handoff (`enqueue_brootlite_stream` with immediate `play_now` or Up Next placement).
  - **`ResumeStore`**: Bounded LRU (`MAX_RESUME_ENTRIES = 256`) tracking exact `position_ms` per media ID/path; skips/clears resume points under `MIN_RESUME_MS` (5,000 ms) and automatically marks watched & clears resume points at `>= 92%` completion (`WATCHED_THRESHOLD_PCT = 92`).
  - **`ChapterIndex`**: Sorted O(log N) binary-searched chapter index supporting `active_chapter_at`, `next_chapter`, and `prev_chapter`.
  - **`AvSyncController`**: Computes signed `video_pts_ms - audio_pts_ms` drift and emits `SyncDecision::{Hold { wait_ms }, Present, DropFrame { behind_ms }}` within ±22 ms (`LIP_SYNC_TOLERANCE_MS = 22`) lip-sync tolerance, with rolling presentation/hold/drop telemetry.
- Added 6 host unit tests (`rustc --test`).

### 2. Brootlite Instant-Play Stream Ranker & Poster Prefetcher (`apps/brootlite/src/catalog_rank.rs`, mounted & wired in `apps/brootlite/src/main.rs`)
- Built a pure `#![no_std]` + `alloc` `StreamRanker` and `PosterPrefetcher`:
  - **`StreamRanker`**: Parses and scores candidate streams by direct instant-play readiness, resolution (`2160p/1080p/720p/480p`), SexOS native decode-speed codec weighting (`H264 > VP9 > HEVC > AV1`), seeder/swarm health curve, audio channels (`Atmos/7.1/5.1/2.0/1.0`), HDR preference, and file-size sanity cap (`12 GiB` default). Wired `StreamRanker::new().rank_in_place(...)` into `BrootLiteApp::open_detail` so the #1 instant-play stream surfaces at index `0` for 1-click Qupid launch.
  - **`PosterPrefetcher`**: Bounded LRU prefetch window (`window_indices`, `plan_prefetch`, `record_cached`, `touch`, `record_failed`) centered on the focused catalog grid row (focused row first, then adjacent rows) so scrolling Brootlite stays instant with zero poster pop-in.
- Added 4 host unit tests (`rustc --test`).

## Verification Results

- `rustc --test --edition 2021 apps/play/src/queue_sync.rs`: **PASS** (6 passed, 0 failed)
- `rustc --test --edition 2021 apps/brootlite/src/catalog_rank.rs`: **PASS** (4 passed, 0 failed)
- `cargo check --manifest-path apps/play/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 new warnings)
- `cargo check --manifest-path apps/brootlite/Cargo.toml --target x86_64-sex-app.json -Z build-std=core,alloc -Z build-std-features=compiler-builtins-mem -Z json-target-spec`: **PASS** (0 warnings)
