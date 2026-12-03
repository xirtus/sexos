# Wave 16, Lane 3 — Kaleidoscope 240 Hz Frame Scheduler & Tab Memory Compactor Ledger

- **Date**: 2026-12-02
- **Branch**: `next-wave/w16-l3-sexweb-frame-budget` (base: `67cbe129e`)
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l3-sexdisplay-simd`
- **Exclusive Scope**: `crates/sex-web/src/frame_scheduler.rs`, `crates/sex-web/src/memory_compactor.rs`, `crates/sex-web/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w16-l3-sexweb-frame-budget.md`

## Implemented Changes

### 1. High-Refresh (`60..=360 Hz`) Browser Frame Scheduler (`crates/sex-web/src/frame_scheduler.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Implemented `#![no_std]` + `alloc` [`FrameScheduler`] with deterministic integer microsecond timing (`16_666 us` @ 60 Hz, `8_333 us` @ 120 Hz, `4_166 us` @ 240 Hz, `2_777 us` @ 360 Hz) and `60..=360 Hz` refresh-rate clamping.
- **Per-Frame Phase Budget Allocator**: Partitions every frame across [`FramePhase`] in strict pipeline order (`Input` -> `TimersAndMicrotasks` -> `AnimationFrames` -> `StyleLayoutPaint` -> `Idle`) via [`PhaseBudgetWeights`] and [`PhaseBudgets`], preserving exact integer sum equality to `frame_period_us`.
- **`requestAnimationFrame` Coalescing & Cancellation**: Supports keyed coalescing (`request_animation_frame_coalesced`), cancellation (`cancel_animation_frame`), and snapshot-at-frame-start semantics (`take_animation_frames` / `run_animation_frames`) so callbacks registered mid-rAF defer cleanly to the next frame.
- **Cooperative `requestIdleCallback` & Input-Priority Preemption**: Delivers remaining-time [`IdleDeadline`] (with timeout expiration support) and yields idle work immediately whenever pointer, wheel, touch, or keyboard input arrives (`enqueue_input` / `should_yield_for_input`).
- **Jank & Dropped-Frame Telemetry**: Tracks [`FrameTelemetry`] and per-frame [`FrameReport`] including janky frames, dropped vsync intervals, worst/average frame duration, jank per-mille rate, and max input dispatch latency.
- Added 5 unit tests covering 120/240 Hz budgeting & clamping, rAF coalescing/cancellation/deferral, idle deadline exhaustion & timeout dispatch, immediate input preemption, and 240 Hz jank/dropped-frame telemetry.

### 2. Pressure-Driven Tiered Tab Memory Compactor (`crates/sex-web/src/memory_compactor.rs`, re-exported from `crates/sex-web/src/lib.rs`)
- Implemented `#![no_std]` + `alloc` [`TabMemoryCompactor`] responding to OS [`MemoryPressure`] (`Nominal`, `Warning`, `Critical`) with deterministic LRU ordering and target RSS watermark enforcement (`target_rss_bytes`, `recommend_pressure`, `enforce_watermark`).
- **Three-Tier Eviction Cascade**:
  - **L1 (`EvictionTier::L1Caches`)**: Evicts shared and per-tab off-screen decoded image bitmaps and font glyph caches.
  - **L2 (`EvictionTier::L2RuntimeAndBfCache`)**: Evicts inactive `bfcache` entries and shrinks JS/CSS runtime caches (configurable percentage under `Warning`, 100% under `Critical`).
  - **L3 (`EvictionTier::L3TabFreezeDiscard`)**: Under `Critical` pressure only, freezes and (if still above target RSS) discards non-protected LRU background tabs while strictly protecting active, pinned, audible (`playing_audio`), media-playing (`playing_media`), and unsaved-form (`has_unsaved_form`) tabs.
- **Exact Accounting & Bounded Audit Log**: Tracks per-action, per-tier, per-run ([`CompactionReport`]), and cumulative ([`CompactorStats`]) reclaimed bytes in a bounded [`EvictionAuditEntry`] log.
- Added 4 unit tests covering `Nominal` no-op/gentle L1 trimming, `Warning` L1+L2 eviction without tab freezing, `Critical` L3 freeze/discard with active/pinned/audible/media/dirty-form protection, and early stop on watermark satisfaction + bounded audit log eviction.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked -p sex-web` | **PASS** (115 unit tests incl. 9 new + 29 integration tests = 144 passed, 0 failed, 0 new warnings) |
