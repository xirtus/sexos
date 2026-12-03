# Wave 31, Lane 5 — Web Observers (`IntersectionObserver`, `ResizeObserver`, `PerformanceObserver`) & 240 Hz `rAF` / `rIC` Scheduling

- **Branch**: `next-wave/w31-l5-observers-raf`
- **Worktree**: `/Users/xmacbookm5/Projects/Sex/.worktrees/next-wave/l5-collar-bell-sext`
- **Write Scope**: `crates/sex-html/src/observers_raf.rs` (1,968 lines), `docs/handoff/ledger/2026-12-03-w31-l5-observers-raf.md` (`crates/sex-html/src/lib.rs` untouched for zero-conflict integration)

## Summary of Changes

1. **Web Observers & 240 Hz Frame/Idle Schedulers (`crates/sex-html/src/observers_raf.rs`)**:
   - Pure `#![no_std]` + `alloc` compatible, `#![forbid(unsafe_code)]`, zero external crate dependencies, 1,968 lines (< 2,000-line guardrail).
   - **`IntersectionObserver` (`IntersectionObserver`, `IntersectionObserverInit`, `IntersectionObserverEntry`, `RootMargin`, `Rect`)**:
     - Configurable `root_rect`, `root_margin` (`top`, `right`, `bottom`, `left` expansion/shrink), and clamped/sorted/deduplicated `thresholds` in `[0.0, 1.0]` (defaults to `[0.0]`).
     - Computes exact `intersection_rect`, `intersection_ratio`, and `is_intersecting` (including W3C edge-touching and zero-area target semantics).
     - Emits `IntersectionObserverEntry` strictly on initial observation or threshold-index / `is_intersecting` boundary crossings; supports `observe`, `unobserve`, `disconnect`, `take_records`, `update`, `update_with`, and `deliver`.
   - **`ResizeObserver` (`ResizeObserver`, `ResizeObserverEntry`, `ResizeObserverSize`, `TargetBoxGeometry`, `ResizeObserverBoxOptions`, `ResizeDeliveryOutcome`, `ResizeObserverLoopLimitExceeded`)**:
     - Tracks `border_box_size`, `content_box_size`, and `dpr`-scaled `device_pixel_content_box_size` per observed target with DOM tree `depth`.
     - Implements the W3C depth-ordered delivery loop (`shallowest_depth` progression): converges top-down layout cascades (`depth > last_depth`) and detects ancestor / equal-depth feedback resizes (`depth <= last_depth`), halting immediately and reporting `ResizeObserverLoopLimitExceeded` with skipped target IDs.
   - **`PerformanceTimeline` & `PerformanceObserver` (`PerformanceEntry`, `PerformanceEntryType`, `PaintKind`, `PerformanceObserverOptions`, `PerformanceError`)**:
     - Bounded `VecDeque` ring buffer (`DEFAULT_TIMELINE_CAPACITY = 256`, configurable) supporting `Navigation`, `Resource`, `Paint` (`first-paint`, `first-contentful-paint`, `largest-contentful-paint`), `LongTask` (`duration_ms > 50.0`), `Mark`, and `Measure`.
     - `mark()`, `measure(name, start_mark, end_mark, now_ms)` with `MarkNotFound` error reporting, entry-type filtering, `buffered: true` chronological replay from the ring buffer, `take_records`, and `disconnect`.
   - **240 Hz `RafScheduler` (`request_animation_frame`, `cancel_animation_frame`, `step_vsync`, `step_next_vsync`)**:
     - 240 Hz VSync cadence (`VSYNC_HZ_240 = 240.0`, `FRAME_BUDGET_240HZ_MS = 1000.0 / 240.0`).
     - Snapshots pending callbacks at frame start so callbacks registered inside a `rAF` always defer to the next frame; supports cancelling both pending and in-frame sibling callbacks.
   - **`IdleScheduler` (`request_idle_callback`, `cancel_idle_callback`, `run_idle_period`, `IdleDeadline`, `IdleCallbackOptions`, `IdleRunReport`)**:
     - Computes `IdleDeadline { time_remaining_ms, did_timeout }`, runs queued callbacks in FIFO order while frame budget remains, defers newly scheduled and budget-exhausted callbacks to subsequent idle periods, and force-fires callbacks whose `timeout_ms` expired even with zero remaining budget.

## Verification Results

- `rustc --edition=2021 --test -D warnings crates/sex-html/src/observers_raf.rs -o /tmp/w31_l5_test && /tmp/w31_l5_test`: **PASS**
  - **14/14 passed**, 0 failed, 0 ignored, 0 warnings.
- `#![no_std]` + `#![forbid(unsafe_code)]` + `extern crate alloc` submodule check (`rustc --edition=2021 --crate-type=lib -D warnings`): **PASS** (0 warnings).
- `crates/sex-html/src/lib.rs` left untouched; ready for clean integration (`pub mod observers_raf;`).
