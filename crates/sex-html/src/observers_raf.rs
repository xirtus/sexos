// SPDX-License-Identifier: GPL-3.0-only
//! W3C Web Observers (`IntersectionObserver`, `ResizeObserver`, `PerformanceObserver`)
//! and 240 Hz `requestAnimationFrame` / `requestIdleCallback` Scheduling
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Provides:
//! - [`IntersectionObserver`]: Configurable `root_rect`, `root_margin`
//!   (`top`, `right`, `bottom`, `left`), and sorted `thresholds` in `[0.0, 1.0]`.
//!   Computes exact `intersection_rect`, `intersection_ratio`, and `is_intersecting`,
//!   emitting [`IntersectionObserverEntry`] only on initial observation or threshold
//!   boundary / intersection-state crossings (`observe`, `unobserve`, `disconnect`,
//!   `take_records`).
//! - [`ResizeObserver`]: Tracks `border_box_size`, `content_box_size`, and
//!   `dpr`-scaled `device_pixel_content_box_size` per observed target with DOM tree
//!   `depth`. Implements the W3C depth-ordered delivery loop (`shallowest_depth`
//!   progression) and reports [`ResizeObserverLoopLimitExceeded`] when a callback
//!   resizes an ancestor or equal-depth node (`depth <= last_depth`).
//! - [`PerformanceTimeline`] & [`PerformanceObserver`]: Bounded ring buffer of
//!   [`PerformanceEntry`] (`Navigation`, `Resource`, `Paint` FP/FCP/LCP,
//!   `LongTask > 50 ms`, `Mark`, `Measure`), `mark()`, `measure(name, start, end)`,
//!   entry-type filtering, and `buffered: true` replay.
//! - [`RafScheduler`]: 240 Hz VSync frame dispatch (`request_animation_frame`,
//!   `cancel_animation_frame`, `step_vsync`, `step_next_vsync`) with queue
//!   snapshotting so callbacks registered inside a `rAF` always fire on the next
//!   frame.
//! - [`IdleScheduler`]: Cooperative idle scheduling (`request_idle_callback`,
//!   `cancel_idle_callback`, `run_idle_period`) computing [`IdleDeadline`]
//!   (`time_remaining_ms`, `did_timeout`), running callbacks while frame budget
//!   remains, and force-firing callbacks whose `timeout_ms` expired.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

// ===========================================================================
// Shared Geometry & no_std Float Helpers
// ===========================================================================

/// Opaque DOM target identifier used by observers.
pub type TargetId = u64;

/// 240 Hz VSync refresh rate.
pub const VSYNC_HZ_240: f64 = 240.0;

/// Single-frame duration in milliseconds at 240 Hz (`1000.0 / 240.0` ≈ 4.1667 ms).
pub const FRAME_BUDGET_240HZ_MS: f64 = 1000.0 / VSYNC_HZ_240;

/// W3C Long Tasks threshold in milliseconds (`duration > 50.0 ms`).
pub const LONG_TASK_THRESHOLD_MS: f64 = 50.0;

/// Default ring-buffer capacity for [`PerformanceTimeline`].
pub const DEFAULT_TIMELINE_CAPACITY: usize = 256;

#[inline]
fn round_f32(x: f32) -> f32 {
    if x.is_nan() {
        return 0.0;
    }
    if x >= 0.0 {
        ((x + 0.5) as i64) as f32
    } else {
        ((x - 0.5) as i64) as f32
    }
}

#[inline]
fn clamp_f32(x: f32, lo: f32, hi: f32) -> f32 {
    if x.is_nan() || x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

#[inline]
fn cmp_f32_total(a: f32, b: f32) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

/// Axis-aligned rectangle in CSS pixels (`DOMRectReadOnly` equivalent).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    /// Constructs a new [`Rect`].
    #[inline]
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }
    /// Constructs a zero-sized rectangle at the origin.
    #[inline]
    pub const fn zero() -> Self { Self::new(0.0, 0.0, 0.0, 0.0) }
    /// Left edge (`x`).
    #[inline]
    pub fn left(&self) -> f32 { self.x }
    /// Top edge (`y`).
    #[inline]
    pub fn top(&self) -> f32 { self.y }
    /// Right edge (`x + width`).
    #[inline]
    pub fn right(&self) -> f32 { self.x + self.width }
    /// Bottom edge (`y + height`).
    #[inline]
    pub fn bottom(&self) -> f32 { self.y + self.height }
    /// Area in square CSS pixels (`0.0` if either dimension is `<= 0`).
    #[inline]
    pub fn area(&self) -> f32 {
        if self.width <= 0.0 || self.height <= 0.0 { 0.0 } else { self.width * self.height }
    }

    /// Expands (positive margin) or shrinks (negative margin) this rectangle by `margin`.
    /// Negative resulting dimensions are clamped to `0.0`.
    #[inline]
    pub fn expand_margin(&self, margin: RootMargin) -> Self {
        let left = self.left() - margin.left;
        let top = self.top() - margin.top;
        let right = self.right() + margin.right;
        let bottom = self.bottom() + margin.bottom;
        let width = (right - left).max(0.0);
        let height = (bottom - top).max(0.0);
        Self::new(left, top, width, height)
    }

    /// Computes the intersection of `self` and `other`.
    ///
    /// Returns `Some(intersection_rect)` if the two rectangles intersect or touch
    /// along an edge/corner (per W3C IntersectionObserver §2.2.3), or `None` if
    /// they are strictly disjoint.
    #[inline]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let left = self.left().max(other.left());
        let top = self.top().max(other.top());
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right >= left && bottom >= top {
            Some(Self::new(left, top, right - left, bottom - top))
        } else {
            None
        }
    }
}

// ===========================================================================
// 1. W3C IntersectionObserver
// ===========================================================================

/// Margin applied to [`IntersectionObserverInit::root_rect`] before computing
/// intersections (positive values expand the root box; negative values shrink it).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RootMargin {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl RootMargin {
    /// Constructs a [`RootMargin`] with explicit `top`, `right`, `bottom`, `left`.
    #[inline]
    pub const fn new(top: f32, right: f32, bottom: f32, left: f32) -> Self {
        Self { top, right, bottom, left }
    }
    /// Constructs a uniform margin on all four edges.
    #[inline]
    pub const fn uniform(px: f32) -> Self { Self::new(px, px, px, px) }
}

/// Configuration for [`IntersectionObserver`].
#[derive(Clone, Debug, PartialEq)]
pub struct IntersectionObserverInit {
    /// Viewport / root container rectangle.
    pub root_rect: Rect,
    /// Margin applied to `root_rect`.
    pub root_margin: RootMargin,
    /// Threshold ratios in `[0.0, 1.0]`. Empty defaults to `[0.0]`.
    pub thresholds: Vec<f32>,
}

impl IntersectionObserverInit {
    /// Creates an [`IntersectionObserverInit`] with default `root_margin` (0) and
    /// threshold `[0.0]`.
    pub fn new(root_rect: Rect) -> Self {
        Self {
            root_rect,
            root_margin: RootMargin::default(),
            thresholds: vec![0.0],
        }
    }

    /// Sets the root margin.
    pub fn with_root_margin(mut self, margin: RootMargin) -> Self {
        self.root_margin = margin;
        self
    }

    /// Sets the threshold ratios (clamped to `[0.0, 1.0]`, sorted, deduplicated).
    pub fn with_thresholds(mut self, thresholds: Vec<f32>) -> Self {
        self.thresholds = thresholds;
        self
    }
}

/// Snapshot emitted by [`IntersectionObserver`] when a target is first observed
/// or crosses a configured threshold / intersection-state boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct IntersectionObserverEntry {
    pub target: TargetId,
    pub time_ms: f64,
    pub root_bounds: Rect,
    pub bounding_client_rect: Rect,
    pub intersection_rect: Rect,
    pub intersection_ratio: f32,
    pub is_intersecting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IntersectionState {
    threshold_index: usize,
    is_intersecting: bool,
}

/// W3C `IntersectionObserver` with root-margin expansion and threshold-crossing
/// deduplication.
#[derive(Clone, Debug)]
pub struct IntersectionObserver {
    root_rect: Rect,
    root_margin: RootMargin,
    thresholds: Vec<f32>,
    targets: BTreeMap<TargetId, Option<IntersectionState>>,
    pending_records: Vec<IntersectionObserverEntry>,
}

impl IntersectionObserver {
    /// Creates a new [`IntersectionObserver`] from `init`.
    ///
    /// Thresholds are clamped to `[0.0, 1.0]`, sorted ascending, and deduplicated.
    /// If `init.thresholds` is empty, defaults to `[0.0]` per W3C spec.
    pub fn new(init: IntersectionObserverInit) -> Self {
        let mut thresholds: Vec<f32> = init
            .thresholds
            .into_iter()
            .map(|t| clamp_f32(t, 0.0, 1.0))
            .collect();
        if thresholds.is_empty() {
            thresholds.push(0.0);
        }
        thresholds.sort_by(|a, b| cmp_f32_total(*a, *b));
        thresholds.dedup();
        Self {
            root_rect: init.root_rect,
            root_margin: init.root_margin,
            thresholds,
            targets: BTreeMap::new(),
            pending_records: Vec::new(),
        }
    }

    /// Effective root bounds after applying `root_margin`.
    #[inline]
    pub fn effective_root_bounds(&self) -> Rect { self.root_rect.expand_margin(self.root_margin) }
    /// Updates the root rectangle (e.g., on viewport resize or scroll container change).
    #[inline]
    pub fn set_root_rect(&mut self, root_rect: Rect) { self.root_rect = root_rect; }
    /// Returns the sorted, deduplicated thresholds in `[0.0, 1.0]`.
    #[inline]
    pub fn thresholds(&self) -> &[f32] { &self.thresholds }
    /// Returns the configured [`RootMargin`].
    #[inline]
    pub fn root_margin(&self) -> RootMargin { self.root_margin }
    /// Begins observing `target`. If already observed, this is a no-op.
    pub fn observe(&mut self, target: TargetId) { self.targets.entry(target).or_insert(None); }
    /// Stops observing `target`.
    pub fn unobserve(&mut self, target: TargetId) -> bool { self.targets.remove(&target).is_some() }
    /// Stops observing all targets and clears pending records.
    pub fn disconnect(&mut self) {
        self.targets.clear();
        self.pending_records.clear();
    }
    /// Drains and returns all queued [`IntersectionObserverEntry`] records.
    pub fn take_records(&mut self) -> Vec<IntersectionObserverEntry> {
        core::mem::take(&mut self.pending_records)
    }
    /// Number of currently observed targets.
    #[inline]
    pub fn observed_count(&self) -> usize { self.targets.len() }

    /// Evaluates all observed targets against `rects` at `time_ms`, queuing entries
    /// only for initial observations or threshold / intersection-state crossings.
    ///
    /// Returns the number of newly queued entries.
    pub fn update(&mut self, time_ms: f64, rects: &BTreeMap<TargetId, Rect>) -> usize {
        self.update_with(time_ms, |id| rects.get(&id).copied())
    }

    /// Evaluates all observed targets using a geometry lookup closure `rect_of`.
    ///
    /// Returns the number of newly queued entries.
    pub fn update_with<F>(&mut self, time_ms: f64, mut rect_of: F) -> usize
    where
        F: FnMut(TargetId) -> Option<Rect>,
    {
        let root_bounds = self.effective_root_bounds();
        let mut newly_queued = 0usize;

        for (&target, prev_state) in self.targets.iter_mut() {
            let Some(target_rect) = rect_of(target) else {
                continue;
            };

            let (is_intersecting, intersection_rect, intersection_ratio) =
                compute_intersection(root_bounds, target_rect);

            let threshold_index =
                compute_threshold_index(&self.thresholds, is_intersecting, intersection_ratio);

            let next_state = IntersectionState {
                threshold_index,
                is_intersecting,
            };

            let should_notify = match *prev_state {
                None => true, // Initial observation always reports.
                Some(prev) => {
                    prev.threshold_index != next_state.threshold_index
                        || prev.is_intersecting != next_state.is_intersecting
                }
            };

            if should_notify {
                *prev_state = Some(next_state);
                self.pending_records.push(IntersectionObserverEntry {
                    target,
                    time_ms,
                    root_bounds,
                    bounding_client_rect: target_rect,
                    intersection_rect,
                    intersection_ratio,
                    is_intersecting,
                });
                newly_queued += 1;
            }
        }

        newly_queued
    }

    /// Drains pending records and delivers them to `callback` if non-empty.
    pub fn deliver<F>(&mut self, mut callback: F) -> usize
    where
        F: FnMut(&[IntersectionObserverEntry]),
    {
        let records = self.take_records();
        let count = records.len();
        if count > 0 {
            callback(&records);
        }
        count
    }
}

/// Computes `(is_intersecting, intersection_rect, intersection_ratio)` per W3C spec.
fn compute_intersection(root_bounds: Rect, target_rect: Rect) -> (bool, Rect, f32) {
    match root_bounds.intersect(&target_rect) {
        None => (false, Rect::zero(), 0.0),
        Some(inter) => {
            let target_area = target_rect.area();
            let ratio = if target_area > 0.0 {
                clamp_f32(inter.area() / target_area, 0.0, 1.0)
            } else {
                // W3C IntersectionObserver §2.2.3: if target area is 0,
                // intersectionRatio is 1 if intersecting else 0.
                1.0
            };
            (true, inter, ratio)
        }
    }
}

/// Computes the W3C threshold index for `(is_intersecting, intersection_ratio)`.
///
/// - When `!is_intersecting`, returns `0`.
/// - When `is_intersecting` and `intersection_ratio == 1.0`, returns `thresholds.len()`.
/// - Otherwise, returns the count of `t` in `thresholds` such that `t <= intersection_ratio`.
fn compute_threshold_index(thresholds: &[f32], is_intersecting: bool, ratio: f32) -> usize {
    if !is_intersecting {
        return 0;
    }
    if ratio >= 1.0 {
        return thresholds.len();
    }
    thresholds.iter().filter(|&&t| t <= ratio).count()
}

// ===========================================================================
// 2. W3C ResizeObserver (Depth-Ordered Delivery & Loop-Limit Detection)
// ===========================================================================

/// Box model observed by a [`ResizeObserver`] registration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResizeObserverBoxOptions {
    #[default]
    ContentBox,
    BorderBox,
    DevicePixelContentBox,
}

/// Logical inline/block box size (`ResizeObserverSize`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ResizeObserverSize {
    pub inline_size: f32,
    pub block_size: f32,
}

impl ResizeObserverSize {
    /// Constructs a new [`ResizeObserverSize`].
    #[inline]
    pub const fn new(inline_size: f32, block_size: f32) -> Self {
        Self {
            inline_size,
            block_size,
        }
    }

    /// Scales this size by device pixel ratio (`dpr`) and rounds to device pixels.
    #[inline]
    pub fn scale_dpr(&self, dpr: f32) -> Self {
        let scale = if dpr.is_nan() || dpr <= 0.0 { 1.0 } else { dpr };
        Self {
            inline_size: round_f32(self.inline_size * scale),
            block_size: round_f32(self.block_size * scale),
        }
    }
}

/// Complete box-size geometry for an observed target at a given `dpr`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TargetBoxGeometry {
    pub border_box_size: ResizeObserverSize,
    pub content_box_size: ResizeObserverSize,
    pub device_pixel_content_box_size: ResizeObserverSize,
}

impl TargetBoxGeometry {
    /// Builds [`TargetBoxGeometry`] from border-box and content-box sizes,
    /// computing `device_pixel_content_box_size` by scaling `content_box_size` by `dpr`.
    #[inline]
    pub fn from_boxes(
        border_box_size: ResizeObserverSize,
        content_box_size: ResizeObserverSize,
        dpr: f32,
    ) -> Self {
        Self {
            border_box_size,
            content_box_size,
            device_pixel_content_box_size: content_box_size.scale_dpr(dpr),
        }
    }

    /// Selects the size corresponding to `box_opt`.
    #[inline]
    pub fn size_for(&self, box_opt: ResizeObserverBoxOptions) -> ResizeObserverSize {
        match box_opt {
            ResizeObserverBoxOptions::ContentBox => self.content_box_size,
            ResizeObserverBoxOptions::BorderBox => self.border_box_size,
            ResizeObserverBoxOptions::DevicePixelContentBox => self.device_pixel_content_box_size,
        }
    }
}

/// Entry delivered by [`ResizeObserver`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeObserverEntry {
    pub target: TargetId,
    pub depth: usize,
    pub border_box_size: ResizeObserverSize,
    pub content_box_size: ResizeObserverSize,
    pub device_pixel_content_box_size: ResizeObserverSize,
}

/// Error emitted when a [`ResizeObserver`] callback resizes an ancestor or
/// equal-depth target (`depth <= last_depth`), preventing an infinite layout loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResizeObserverLoopLimitExceeded {
    /// Targets whose active resize observations were skipped because `depth <= last_depth`.
    pub skipped_targets: Vec<TargetId>,
    /// The `last_depth` threshold at which the loop was halted.
    pub last_depth: usize,
    /// Number of delivery iterations executed before halting.
    pub iterations: usize,
}

/// Outcome of [`ResizeObserver::deliver_loop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResizeDeliveryOutcome {
    /// All resize observations converged cleanly within the frame.
    Completed {
        delivered_count: usize,
        iterations: usize,
    },
    /// Delivery halted because one or more active observations had `depth <= last_depth`.
    LoopLimitExceeded(ResizeObserverLoopLimitExceeded),
}

#[derive(Clone, Copy, Debug)]
struct ResizeObservation {
    depth: usize,
    observed_box: ResizeObserverBoxOptions,
    last_reported: Option<ResizeObserverSize>,
}

/// W3C `ResizeObserver` implementing depth-ordered delivery and loop-limit detection.
#[derive(Clone, Debug, Default)]
pub struct ResizeObserver {
    observations: BTreeMap<TargetId, ResizeObservation>,
}

impl ResizeObserver {
    /// Creates a new empty [`ResizeObserver`].
    pub fn new() -> Self { Self::default() }
    /// Begins observing `target` at DOM tree `depth` for changes to `observed_box`.
    pub fn observe(&mut self, target: TargetId, depth: usize, observed_box: ResizeObserverBoxOptions) {
        self.observations.insert(target, ResizeObservation { depth, observed_box, last_reported: None });
    }
    /// Stops observing `target`.
    pub fn unobserve(&mut self, target: TargetId) -> bool { self.observations.remove(&target).is_some() }
    /// Stops observing all targets.
    pub fn disconnect(&mut self) { self.observations.clear(); }
    /// Number of currently observed targets.
    #[inline]
    pub fn observed_count(&self) -> usize { self.observations.len() }

    /// Executes the W3C ResizeObserver depth-ordered delivery loop.
    ///
    /// - `geometry_of` queries the current [`TargetBoxGeometry`] for each observed
    ///   target (called at the start of every iteration so layout changes made by
    ///   `callback` are immediately visible).
    /// - `callback` receives each batch of active [`ResizeObserverEntry`] items
    ///   ordered by `(depth, target)`.
    /// - Progresses `last_depth` to `shallowest_depth` of each delivered batch.
    ///   If `callback` mutates layout such that an ancestor or equal-depth target
    ///   (`depth <= last_depth`) changes size, the loop stops immediately and returns
    ///   [`ResizeDeliveryOutcome::LoopLimitExceeded`] instead of hanging.
    pub fn deliver_loop<G, C>(&mut self, mut geometry_of: G, mut callback: C) -> ResizeDeliveryOutcome
    where
        G: FnMut(TargetId) -> Option<TargetBoxGeometry>,
        C: FnMut(&[ResizeObserverEntry]),
    {
        let mut last_depth: Option<usize> = None;
        let mut delivered_count = 0usize;
        let mut iterations = 0usize;

        loop {
            let mut active: Vec<(TargetId, usize, ResizeObserverSize, TargetBoxGeometry)> =
                Vec::new();
            let mut skipped_targets: Vec<TargetId> = Vec::new();

            for (&target, obs) in self.observations.iter() {
                let Some(geom) = geometry_of(target) else {
                    continue;
                };
                let current_size = geom.size_for(obs.observed_box);
                let changed = match obs.last_reported {
                    None => true,
                    Some(prev) => prev != current_size,
                };
                if !changed {
                    continue;
                }

                let deeper = match last_depth {
                    None => true,
                    Some(d) => obs.depth > d,
                };
                if deeper {
                    active.push((target, obs.depth, current_size, geom));
                } else {
                    skipped_targets.push(target);
                }
            }

            if active.is_empty() {
                if !skipped_targets.is_empty() {
                    return ResizeDeliveryOutcome::LoopLimitExceeded(
                        ResizeObserverLoopLimitExceeded {
                            skipped_targets,
                            last_depth: last_depth.unwrap_or(0),
                            iterations,
                        },
                    );
                }
                return ResizeDeliveryOutcome::Completed {
                    delivered_count,
                    iterations,
                };
            }

            // Sort deterministically by DOM depth ascending, then TargetId ascending.
            active.sort_by_key(|&(target, depth, _, _)| (depth, target));

            let shallowest_depth = active[0].1;
            let mut entries = Vec::with_capacity(active.len());

            for (target, depth, current_size, geom) in active {
                if let Some(obs) = self.observations.get_mut(&target) {
                    obs.last_reported = Some(current_size);
                }
                entries.push(ResizeObserverEntry {
                    target,
                    depth,
                    border_box_size: geom.border_box_size,
                    content_box_size: geom.content_box_size,
                    device_pixel_content_box_size: geom.device_pixel_content_box_size,
                });
            }

            iterations += 1;
            delivered_count += entries.len();
            last_depth = Some(shallowest_depth);

            callback(&entries);
        }
    }
}

// ===========================================================================
// 3. W3C PerformanceTimeline & PerformanceObserver
// ===========================================================================

/// Category of a [`PerformanceEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PerformanceEntryType {
    Navigation,
    Resource,
    Paint,
    LongTask,
    Mark,
    Measure,
}

/// Specific paint milestone recorded in a [`PerformanceEntryType::Paint`] entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintKind {
    FirstPaint,
    FirstContentfulPaint,
    LargestContentfulPaint,
}

impl PaintKind {
    /// Standard W3C Paint Timing entry name.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FirstPaint => "first-paint",
            Self::FirstContentfulPaint => "first-contentful-paint",
            Self::LargestContentfulPaint => "largest-contentful-paint",
        }
    }
}

/// Type-specific payload attached to a [`PerformanceEntry`].
#[derive(Clone, Debug, PartialEq)]
pub enum PerformanceEntryDetail {
    Navigation {
        dom_interactive_ms: f64,
        load_event_end_ms: f64,
    },
    Resource {
        transfer_size: u64,
        initiator_type: String,
    },
    Paint(PaintKind),
    LongTask {
        attribution: String,
    },
    Mark,
    Measure {
        start_mark: Option<String>,
        end_mark: Option<String>,
    },
}

/// Single entry stored in [`PerformanceTimeline`].
#[derive(Clone, Debug, PartialEq)]
pub struct PerformanceEntry {
    pub name: String,
    pub entry_type: PerformanceEntryType,
    pub start_time_ms: f64,
    pub duration_ms: f64,
    pub detail: PerformanceEntryDetail,
}

/// Error returned by [`PerformanceTimeline::measure`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PerformanceError {
    /// Named start or end mark was not found in the timeline.
    MarkNotFound(String),
}

/// Identifier of a registered [`PerformanceObserver`] on a [`PerformanceTimeline`].
pub type PerformanceObserverId = u64;

/// Subscription options for [`PerformanceObserver`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerformanceObserverOptions {
    /// Entry types to observe.
    pub entry_types: Vec<PerformanceEntryType>,
    /// If `true`, immediately replay matching entries already in the timeline ring buffer.
    pub buffered: bool,
}

impl PerformanceObserverOptions {
    /// Creates options observing `entry_types` with `buffered: false`.
    pub fn new(entry_types: Vec<PerformanceEntryType>) -> Self {
        Self {
            entry_types,
            buffered: false,
        }
    }

    /// Enables or disables buffered replay of existing timeline entries.
    pub fn with_buffered(mut self, buffered: bool) -> Self {
        self.buffered = buffered;
        self
    }
}

/// Registered `PerformanceObserver` instance storing filtered pending entries.
#[derive(Clone, Debug)]
pub struct PerformanceObserver {
    id: PerformanceObserverId,
    entry_types: BTreeSet<PerformanceEntryType>,
    buffered: bool,
    pending: Vec<PerformanceEntry>,
}

impl PerformanceObserver {
    /// Returns this observer's unique identifier.
    #[inline]
    pub fn id(&self) -> PerformanceObserverId { self.id }
    /// Returns whether `buffered` replay was requested.
    #[inline]
    pub fn is_buffered(&self) -> bool { self.buffered }
    /// Returns `true` if this observer subscribes to `entry_type`.
    #[inline]
    pub fn matches(&self, entry_type: PerformanceEntryType) -> bool {
        self.entry_types.contains(&entry_type)
    }
    /// Drains and returns all queued [`PerformanceEntry`] items.
    pub fn take_records(&mut self) -> Vec<PerformanceEntry> { core::mem::take(&mut self.pending) }
    /// Number of queued entries awaiting delivery.
    #[inline]
    pub fn pending_count(&self) -> usize { self.pending.len() }
}

/// Bounded ring-buffer performance timeline with `mark`, `measure`, `LongTask`,
/// `Paint`, `Navigation`, `Resource`, and [`PerformanceObserver`] dispatch.
#[derive(Clone, Debug)]
pub struct PerformanceTimeline {
    capacity: usize,
    entries: VecDeque<PerformanceEntry>,
    next_observer_id: PerformanceObserverId,
    observers: BTreeMap<PerformanceObserverId, PerformanceObserver>,
}

impl Default for PerformanceTimeline {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_TIMELINE_CAPACITY)
    }
}

impl PerformanceTimeline {
    /// Creates a new [`PerformanceTimeline`] with [`DEFAULT_TIMELINE_CAPACITY`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new [`PerformanceTimeline`] with ring-buffer capacity `capacity` (at least 1).
    pub fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: VecDeque::with_capacity(cap),
            next_observer_id: 1,
            observers: BTreeMap::new(),
        }
    }

    /// Maximum number of entries retained in the ring buffer.
    #[inline]
    pub fn capacity(&self) -> usize { self.capacity }
    /// Current number of entries in the ring buffer.
    #[inline]
    pub fn len(&self) -> usize { self.entries.len() }
    /// Returns `true` if the ring buffer is empty.
    #[inline]
    pub fn is_empty(&self) -> bool { self.entries.is_empty() }

    /// Pushes `entry` into the ring buffer (evicting the oldest entry if full)
    /// and fans it out to all matching [`PerformanceObserver`]s.
    pub fn record_entry(&mut self, entry: PerformanceEntry) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        for obs in self.observers.values_mut() {
            if obs.matches(entry.entry_type) {
                obs.pending.push(entry.clone());
            }
        }
        self.entries.push_back(entry);
    }

    /// Records a `Mark` entry at `now_ms`.
    pub fn mark(&mut self, name: &str, now_ms: f64) -> PerformanceEntry {
        let entry = PerformanceEntry {
            name: name.to_string(),
            entry_type: PerformanceEntryType::Mark,
            start_time_ms: now_ms,
            duration_ms: 0.0,
            detail: PerformanceEntryDetail::Mark,
        };
        self.record_entry(entry.clone());
        entry
    }

    /// Computes and records a `Measure` entry between `start_mark` and `end_mark`.
    ///
    /// - If `start_mark` is `None`, starts at `0.0` (navigation start).
    /// - If `end_mark` is `None`, ends at `now_ms`.
    /// - Resolves the most recent `Mark` matching each provided mark name.
    pub fn measure(
        &mut self,
        name: &str,
        start_mark: Option<&str>,
        end_mark: Option<&str>,
        now_ms: f64,
    ) -> Result<PerformanceEntry, PerformanceError> {
        let start_time = match start_mark {
            None => 0.0,
            Some(mark_name) => self
                .find_latest_mark(mark_name)
                .ok_or_else(|| PerformanceError::MarkNotFound(mark_name.to_string()))?,
        };
        let end_time = match end_mark {
            None => now_ms,
            Some(mark_name) => self
                .find_latest_mark(mark_name)
                .ok_or_else(|| PerformanceError::MarkNotFound(mark_name.to_string()))?,
        };

        let entry = PerformanceEntry {
            name: name.to_string(),
            entry_type: PerformanceEntryType::Measure,
            start_time_ms: start_time,
            duration_ms: end_time - start_time,
            detail: PerformanceEntryDetail::Measure {
                start_mark: start_mark.map(ToString::to_string),
                end_mark: end_mark.map(ToString::to_string),
            },
        };
        self.record_entry(entry.clone());
        Ok(entry)
    }

    /// Records a `Paint` milestone (`FirstPaint`, `FirstContentfulPaint`, or
    /// `LargestContentfulPaint`).
    pub fn record_paint(&mut self, kind: PaintKind, start_time_ms: f64) -> PerformanceEntry {
        let entry = PerformanceEntry {
            name: kind.as_str().to_string(),
            entry_type: PerformanceEntryType::Paint,
            start_time_ms,
            duration_ms: 0.0,
            detail: PerformanceEntryDetail::Paint(kind),
        };
        self.record_entry(entry.clone());
        entry
    }

    /// Records a `LongTask` entry ONLY if `duration_ms > 50.0`
    /// ([`LONG_TASK_THRESHOLD_MS`]). Returns `Some(entry)` if recorded.
    pub fn record_task(
        &mut self,
        name: &str,
        start_time_ms: f64,
        duration_ms: f64,
        attribution: &str,
    ) -> Option<PerformanceEntry> {
        if duration_ms <= LONG_TASK_THRESHOLD_MS {
            return None;
        }
        let entry = PerformanceEntry {
            name: name.to_string(),
            entry_type: PerformanceEntryType::LongTask,
            start_time_ms,
            duration_ms,
            detail: PerformanceEntryDetail::LongTask {
                attribution: attribution.to_string(),
            },
        };
        self.record_entry(entry.clone());
        Some(entry)
    }

    /// Records a `Navigation` timing entry.
    pub fn record_navigation(
        &mut self,
        name: &str,
        start_time_ms: f64,
        duration_ms: f64,
        dom_interactive_ms: f64,
        load_event_end_ms: f64,
    ) -> PerformanceEntry {
        let entry = PerformanceEntry {
            name: name.to_string(),
            entry_type: PerformanceEntryType::Navigation,
            start_time_ms,
            duration_ms,
            detail: PerformanceEntryDetail::Navigation {
                dom_interactive_ms,
                load_event_end_ms,
            },
        };
        self.record_entry(entry.clone());
        entry
    }

    /// Records a `Resource` timing entry.
    pub fn record_resource(
        &mut self,
        name: &str,
        start_time_ms: f64,
        duration_ms: f64,
        transfer_size: u64,
        initiator_type: &str,
    ) -> PerformanceEntry {
        let entry = PerformanceEntry {
            name: name.to_string(),
            entry_type: PerformanceEntryType::Resource,
            start_time_ms,
            duration_ms,
            detail: PerformanceEntryDetail::Resource {
                transfer_size,
                initiator_type: initiator_type.to_string(),
            },
        };
        self.record_entry(entry.clone());
        entry
    }

    /// Registers a [`PerformanceObserver`] with `options`.
    ///
    /// When `options.buffered == true`, all existing entries in the ring buffer
    /// matching `options.entry_types` are immediately replayed into the observer's
    /// queue in chronological order.
    pub fn observe(&mut self, options: PerformanceObserverOptions) -> PerformanceObserverId {
        let id = self.next_observer_id;
        self.next_observer_id += 1;

        let entry_types: BTreeSet<PerformanceEntryType> = options.entry_types.into_iter().collect();
        let mut pending = Vec::new();
        if options.buffered {
            for entry in &self.entries {
                if entry_types.contains(&entry.entry_type) {
                    pending.push(entry.clone());
                }
            }
        }

        self.observers.insert(
            id,
            PerformanceObserver {
                id,
                entry_types,
                buffered: options.buffered,
                pending,
            },
        );
        id
    }

    /// Drains pending records for observer `id`.
    pub fn take_records(&mut self, id: PerformanceObserverId) -> Vec<PerformanceEntry> {
        self.observers
            .get_mut(&id)
            .map(PerformanceObserver::take_records)
            .unwrap_or_default()
    }

    /// Disconnects and removes observer `id`.
    pub fn disconnect(&mut self, id: PerformanceObserverId) -> bool {
        self.observers.remove(&id).is_some()
    }

    /// Borrows a registered observer by `id`.
    pub fn observer(&self, id: PerformanceObserverId) -> Option<&PerformanceObserver> {
        self.observers.get(&id)
    }

    /// Returns all entries currently in the ring buffer.
    pub fn get_entries(&self) -> Vec<PerformanceEntry> {
        self.entries.iter().cloned().collect()
    }

    /// Returns all entries matching `entry_type`.
    pub fn get_entries_by_type(&self, entry_type: PerformanceEntryType) -> Vec<PerformanceEntry> {
        self.entries
            .iter()
            .filter(|e| e.entry_type == entry_type)
            .cloned()
            .collect()
    }

    /// Returns all entries matching `name` (and optional `entry_type`).
    pub fn get_entries_by_name(
        &self,
        name: &str,
        entry_type: Option<PerformanceEntryType>,
    ) -> Vec<PerformanceEntry> {
        self.entries
            .iter()
            .filter(|e| e.name == name && entry_type.map_or(true, |ty| e.entry_type == ty))
            .cloned()
            .collect()
    }

    fn find_latest_mark(&self, name: &str) -> Option<f64> {
        self.entries
            .iter()
            .rev()
            .find(|e| e.entry_type == PerformanceEntryType::Mark && e.name == name)
            .map(|e| e.start_time_ms)
    }
}

// ===========================================================================
// 4. 240 Hz requestAnimationFrame Scheduler
// ===========================================================================

/// Unique handle returned by [`RafScheduler::request_animation_frame`].
pub type RafId = u64;

/// Callback type executed on VSync; receives `(timestamp_ms, &mut RafScheduler)`
/// so callbacks can schedule next-frame animations or cancel sibling callbacks.
pub type RafCallback = Box<dyn FnOnce(f64, &mut RafScheduler)>;

struct RafEntry {
    id: RafId,
    callback: RafCallback,
}

/// 240 Hz VSync `requestAnimationFrame` / `cancelAnimationFrame` scheduler.
///
/// Snapshots the pending queue at the start of each [`Self::step_vsync`] call so
/// any callback registered *inside* an active `rAF` is strictly deferred to the
/// next frame.
pub struct RafScheduler {
    next_id: RafId,
    frame_interval_ms: f64,
    frame_count: u64,
    last_vsync_ms: Option<f64>,
    pending: Vec<RafEntry>,
    cancelled: BTreeSet<RafId>,
}

impl Default for RafScheduler {
    fn default() -> Self {
        Self::new_240hz()
    }
}

impl RafScheduler {
    /// Creates a new [`RafScheduler`] configured for 240 Hz VSync
    /// ([`FRAME_BUDGET_240HZ_MS`]).
    pub fn new_240hz() -> Self {
        Self::with_refresh_rate(VSYNC_HZ_240)
    }

    /// Creates a new [`RafScheduler`] with a custom refresh rate in Hz.
    pub fn with_refresh_rate(hz: f64) -> Self {
        let rate = if hz.is_nan() || hz <= 0.0 {
            VSYNC_HZ_240
        } else {
            hz
        };
        Self {
            next_id: 1,
            frame_interval_ms: 1000.0 / rate,
            frame_count: 0,
            last_vsync_ms: None,
            pending: Vec::new(),
            cancelled: BTreeSet::new(),
        }
    }

    /// Configured frame interval in milliseconds.
    #[inline]
    pub fn frame_interval_ms(&self) -> f64 { self.frame_interval_ms }
    /// Total number of VSync frames dispatched so far.
    #[inline]
    pub fn frame_count(&self) -> u64 { self.frame_count }
    /// Timestamp of the most recently dispatched VSync frame, if any.
    #[inline]
    pub fn last_vsync_ms(&self) -> Option<f64> { self.last_vsync_ms }

    /// Number of queued (non-cancelled) callbacks waiting for the next VSync.
    #[inline]
    pub fn pending_count(&self) -> usize {
        self.pending
            .iter()
            .filter(|e| !self.cancelled.contains(&e.id))
            .count()
    }

    /// Registers `callback` for the next animation frame and returns its [`RafId`].
    pub fn request_animation_frame<F>(&mut self, callback: F) -> RafId
    where
        F: FnOnce(f64, &mut RafScheduler) + 'static,
    {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.push(RafEntry {
            id,
            callback: Box::new(callback),
        });
        id
    }

    /// Cancels a pending animation frame callback (including a sibling callback
    /// already snapshotted in the current frame that has not yet executed).
    pub fn cancel_animation_frame(&mut self, id: RafId) -> bool {
        if let Some(pos) = self.pending.iter().position(|e| e.id == id) {
            self.pending.remove(pos);
            return true;
        }
        self.cancelled.insert(id)
    }

    /// Dispatches one VSync frame at `timestamp_ms`.
    ///
    /// Snapshots `self.pending` before invoking any callbacks so callbacks
    /// registered inside a `rAF` are guaranteed to run on the *next* frame.
    /// Returns the number of callbacks actually executed.
    pub fn step_vsync(&mut self, timestamp_ms: f64) -> usize {
        let snapshot = core::mem::take(&mut self.pending);
        self.frame_count += 1;
        self.last_vsync_ms = Some(timestamp_ms);

        let mut executed = 0usize;
        for entry in snapshot {
            if self.cancelled.remove(&entry.id) {
                continue;
            }
            (entry.callback)(timestamp_ms, self);
            executed += 1;
        }

        // Clear any cancellation IDs that did not match an in-flight callback.
        self.cancelled.clear();
        executed
    }

    /// Advances the VSync clock by one [`Self::frame_interval_ms`] step (starting at
    /// `0.0` on the first frame) and dispatches it.
    ///
    /// Returns `(timestamp_ms, executed_count)`.
    pub fn step_next_vsync(&mut self) -> (f64, usize) {
        let next_ts = match self.last_vsync_ms {
            None => 0.0,
            Some(prev) => prev + self.frame_interval_ms,
        };
        let executed = self.step_vsync(next_ts);
        (next_ts, executed)
    }
}

// ===========================================================================
// 5. W3C requestIdleCallback Scheduler
// ===========================================================================

/// Unique handle returned by [`IdleScheduler::request_idle_callback`].
pub type IdleId = u64;

/// Options passed to [`IdleScheduler::request_idle_callback`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IdleCallbackOptions {
    /// Optional timeout in milliseconds after which the callback must be
    /// force-fired even if no frame budget remains.
    pub timeout_ms: Option<f64>,
}

impl IdleCallbackOptions {
    /// No timeout; runs only when idle budget is available.
    #[inline]
    pub const fn none() -> Self { Self { timeout_ms: None } }
    /// Forces execution once `timeout_ms` elapses from registration.
    #[inline]
    pub const fn with_timeout(timeout_ms: f64) -> Self { Self { timeout_ms: Some(timeout_ms) } }
}

/// Deadline information passed to each idle callback (`IdleDeadline`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IdleDeadline {
    pub time_remaining_ms: f64,
    pub did_timeout: bool,
}

impl IdleDeadline {
    /// Remaining idle time in milliseconds in the current frame (`>= 0.0`).
    #[inline]
    pub fn time_remaining(&self) -> f64 { self.time_remaining_ms }
    /// `true` if the callback was force-fired because its `timeout_ms` expired.
    #[inline]
    pub fn did_timeout(&self) -> bool { self.did_timeout }
}

/// Callback executed during an idle period; receives `(IdleDeadline, &mut IdleScheduler)`
/// and returns the elapsed execution time in milliseconds so the scheduler can
/// deterministically deduct it from the remaining frame budget.
pub type IdleCallback = Box<dyn FnOnce(IdleDeadline, &mut IdleScheduler) -> f64>;

struct IdleEntry {
    id: IdleId,
    timeout_at_ms: Option<f64>,
    callback: IdleCallback,
}

/// Summary returned by [`IdleScheduler::run_idle_period`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IdleRunReport {
    /// Total callbacks executed during this idle period.
    pub executed: usize,
    /// Subset of executed callbacks that were force-fired due to `timeout_ms`.
    pub timed_out_executed: usize,
    /// Total simulated execution time consumed in milliseconds.
    pub elapsed_ms: f64,
    /// Remaining callbacks still queued for future idle periods.
    pub remaining_queued: usize,
}

/// W3C `requestIdleCallback` / `cancelIdleCallback` cooperative scheduler.
#[derive(Default)]
pub struct IdleScheduler {
    next_id: IdleId,
    queue: VecDeque<IdleEntry>,
    cancelled: BTreeSet<IdleId>,
}

impl IdleScheduler {
    /// Creates a new empty [`IdleScheduler`].
    pub fn new() -> Self {
        Self {
            next_id: 1,
            queue: VecDeque::new(),
            cancelled: BTreeSet::new(),
        }
    }

    /// Number of queued (non-cancelled) idle callbacks.
    #[inline]
    pub fn pending_count(&self) -> usize {
        self.queue
            .iter()
            .filter(|e| !self.cancelled.contains(&e.id))
            .count()
    }

    /// Registers an idle callback at `now_ms` with optional `timeout_ms`.
    pub fn request_idle_callback<F>(
        &mut self,
        now_ms: f64,
        options: IdleCallbackOptions,
        callback: F,
    ) -> IdleId
    where
        F: FnOnce(IdleDeadline, &mut IdleScheduler) -> f64 + 'static,
    {
        let id = self.next_id;
        self.next_id += 1;
        let timeout_at_ms = options.timeout_ms.map(|t| now_ms + t.max(0.0));
        self.queue.push_back(IdleEntry {
            id,
            timeout_at_ms,
            callback: Box::new(callback),
        });
        id
    }

    /// Cancels a queued idle callback.
    pub fn cancel_idle_callback(&mut self, id: IdleId) -> bool {
        if let Some(pos) = self.queue.iter().position(|e| e.id == id) {
            self.queue.remove(pos);
            return true;
        }
        self.cancelled.insert(id)
    }

    /// Runs an idle period starting at `now_ms` with `frame_budget_ms` available.
    ///
    /// - Snapshots currently queued callbacks so callbacks scheduled *inside* an
    ///   idle callback are deferred to the next idle period (per W3C spec).
    /// - Executes callbacks in FIFO order while `time_remaining_ms > 0.0`.
    /// - Force-fires any callback whose `timeout_ms` expired (`current_ms >= timeout_at_ms`)
    ///   with `did_timeout: true`, even when `frame_budget_ms == 0.0` or budget is exhausted.
    /// - Non-timed-out callbacks that could not run due to budget exhaustion remain
    ///   queued in FIFO order ahead of any newly scheduled callbacks.
    pub fn run_idle_period(&mut self, now_ms: f64, frame_budget_ms: f64) -> IdleRunReport {
        let budget = if frame_budget_ms.is_nan() || frame_budget_ms < 0.0 {
            0.0
        } else {
            frame_budget_ms
        };
        let deadline_ms = now_ms + budget;

        let snapshot = core::mem::take(&mut self.queue);
        let mut deferred = VecDeque::new();
        let mut elapsed_ms = 0.0;
        let mut executed = 0usize;
        let mut timed_out_executed = 0usize;

        for entry in snapshot {
            if self.cancelled.remove(&entry.id) {
                continue;
            }

            let current_ms = now_ms + elapsed_ms;
            let remaining = (deadline_ms - current_ms).max(0.0);
            let did_timeout = entry
                .timeout_at_ms
                .map_or(false, |timeout_at| current_ms >= timeout_at);

            if did_timeout || remaining > 0.0 {
                let deadline = IdleDeadline {
                    time_remaining_ms: remaining,
                    did_timeout,
                };
                let cost = (entry.callback)(deadline, self);
                if !cost.is_nan() && cost > 0.0 {
                    elapsed_ms += cost;
                }
                executed += 1;
                if did_timeout {
                    timed_out_executed += 1;
                }
            } else {
                deferred.push_back(entry);
            }
        }

        // Preserve FIFO order: unexecuted callbacks from this snapshot stay ahead
        // of callbacks newly registered during this idle period.
        let newly_scheduled = core::mem::take(&mut self.queue);
        deferred.extend(newly_scheduled);
        self.queue = deferred;
        self.cancelled.clear();

        IdleRunReport {
            executed,
            timed_out_executed,
            elapsed_ms,
            remaining_queued: self.queue.len(),
        }
    }
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    fn approx_eq_f32(a: f32, b: f32) -> bool {
        let d = a - b;
        (if d < 0.0 { -d } else { d }) < 1e-4
    }

    fn approx_eq_f64(a: f64, b: f64) -> bool {
        let d = a - b;
        (if d < 0.0 { -d } else { d }) < 1e-6
    }

    // -----------------------------------------------------------------------
    // 1. IntersectionObserver tests
    // -----------------------------------------------------------------------

    #[test]
    fn intersection_observer_root_margin_expansion_and_shrink() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);

        // Positive bottom margin (+50px) expands root to y in [0, 150].
        let mut expanded = IntersectionObserver::new(
            IntersectionObserverInit::new(viewport)
                .with_root_margin(RootMargin::new(0.0, 0.0, 50.0, 0.0)),
        );
        expanded.observe(1);

        let mut rects = BTreeMap::new();
        // Target sits below viewport [120..140], inside expanded margin [0..150].
        rects.insert(1, Rect::new(10.0, 120.0, 20.0, 20.0));

        assert_eq!(expanded.update(10.0, &rects), 1);
        let records = expanded.take_records();
        assert_eq!(records.len(), 1);
        assert!(records[0].is_intersecting);
        assert!(approx_eq_f32(records[0].intersection_ratio, 1.0));
        assert_eq!(records[0].root_bounds, Rect::new(0.0, 0.0, 100.0, 150.0));
        assert_eq!(records[0].intersection_rect, Rect::new(10.0, 120.0, 20.0, 20.0));

        // Negative uniform margin (-20px) shrinks root to [20..80, 20..80].
        let mut shrunk = IntersectionObserver::new(
            IntersectionObserverInit::new(viewport)
                .with_root_margin(RootMargin::uniform(-20.0)),
        );
        shrunk.observe(2);
        rects.insert(2, Rect::new(0.0, 0.0, 15.0, 15.0)); // inside viewport, outside shrunk root

        assert_eq!(shrunk.update(20.0, &rects), 1);
        let r2 = shrunk.take_records();
        assert!(!r2[0].is_intersecting);
        assert!(approx_eq_f32(r2[0].intersection_ratio, 0.0));
        assert_eq!(r2[0].root_bounds, Rect::new(20.0, 20.0, 60.0, 60.0));
    }

    #[test]
    fn intersection_observer_threshold_crossing_and_deduplication() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut observer = IntersectionObserver::new(
            IntersectionObserverInit::new(viewport)
                .with_thresholds(vec![1.0, 0.5, 0.0, 0.5]), // unsorted + duplicate
        );
        assert_eq!(observer.thresholds(), &[0.0, 0.5, 1.0]);
        observer.observe(42);

        let mut rects = BTreeMap::new();
        // Initial: 20% visible (10x20 of 10x100).
        rects.insert(42, Rect::new(0.0, 80.0, 10.0, 100.0));
        assert_eq!(observer.update(1.0, &rects), 1);
        let e0 = observer.take_records();
        assert!(e0[0].is_intersecting);
        assert!(approx_eq_f32(e0[0].intersection_ratio, 0.2));

        // Move to 40% visible: still in [0.0, 0.5) band -> MUST NOT fire!
        rects.insert(42, Rect::new(0.0, 60.0, 10.0, 100.0));
        assert_eq!(observer.update(2.0, &rects), 0);
        assert!(observer.take_records().is_empty());

        // Move to 50% visible: crosses 0.5 threshold -> fires!
        rects.insert(42, Rect::new(0.0, 50.0, 10.0, 100.0));
        assert_eq!(observer.update(3.0, &rects), 1);
        let e1 = observer.take_records();
        assert!(approx_eq_f32(e1[0].intersection_ratio, 0.5));

        // Move to 90% visible: still in [0.5, 1.0) band -> MUST NOT fire!
        rects.insert(42, Rect::new(0.0, 10.0, 10.0, 100.0));
        assert_eq!(observer.update(4.0, &rects), 0);

        // Move to 100% visible: crosses 1.0 threshold -> fires!
        rects.insert(42, Rect::new(0.0, 0.0, 10.0, 100.0));
        assert_eq!(observer.update(5.0, &rects), 1);
        let e2 = observer.take_records();
        assert!(approx_eq_f32(e2[0].intersection_ratio, 1.0));

        // Move completely offscreen: crosses out -> fires with is_intersecting = false.
        rects.insert(42, Rect::new(0.0, 200.0, 10.0, 100.0));
        assert_eq!(observer.update(6.0, &rects), 1);
        let e3 = observer.take_records();
        assert!(!e3[0].is_intersecting);
        assert!(approx_eq_f32(e3[0].intersection_ratio, 0.0));

        // Stay offscreen -> MUST NOT fire again!
        rects.insert(42, Rect::new(0.0, 300.0, 10.0, 100.0));
        assert_eq!(observer.update(7.0, &rects), 0);

        // Unobserve & disconnect.
        assert!(observer.unobserve(42));
        assert_eq!(observer.observed_count(), 0);
        observer.observe(99);
        observer.disconnect();
        assert_eq!(observer.observed_count(), 0);
    }

    #[test]
    fn intersection_observer_edge_touching_and_zero_area_target() {
        let viewport = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut observer = IntersectionObserver::new(IntersectionObserverInit::new(viewport));
        observer.observe(1);
        observer.observe(2);

        let mut rects = BTreeMap::new();
        // Target 1 touches right edge of viewport (x = 100..120): intersection has area 0,
        // but is_intersecting is true per W3C spec.
        rects.insert(1, Rect::new(100.0, 10.0, 20.0, 20.0));
        // Target 2 is a 0x0 sentinel inside viewport: intersection_ratio == 1.0.
        rects.insert(2, Rect::new(50.0, 50.0, 0.0, 0.0));

        assert_eq!(observer.update(10.0, &rects), 2);
        let records = observer.take_records();
        assert_eq!(records[0].target, 1);
        assert!(records[0].is_intersecting);
        assert!(approx_eq_f32(records[0].intersection_ratio, 0.0));
        assert_eq!(records[0].intersection_rect, Rect::new(100.0, 10.0, 0.0, 20.0));

        assert_eq!(records[1].target, 2);
        assert!(records[1].is_intersecting);
        assert!(approx_eq_f32(records[1].intersection_ratio, 1.0));
    }

    // -----------------------------------------------------------------------
    // 2. ResizeObserver tests
    // -----------------------------------------------------------------------

    #[test]
    fn resize_observer_box_sizes_and_dpr_scaling() {
        let mut observer = ResizeObserver::new();
        observer.observe(10, 1, ResizeObserverBoxOptions::ContentBox);
        observer.observe(11, 2, ResizeObserverBoxOptions::DevicePixelContentBox);

        let dpr = 1.5;
        let mut geom = BTreeMap::new();
        geom.insert(
            10,
            TargetBoxGeometry::from_boxes(
                ResizeObserverSize::new(120.0, 60.0),
                ResizeObserverSize::new(100.0, 40.0),
                dpr,
            ),
        );
        geom.insert(
            11,
            TargetBoxGeometry::from_boxes(
                ResizeObserverSize::new(220.0, 120.0),
                ResizeObserverSize::new(200.0, 100.0),
                dpr,
            ),
        );

        let mut delivered = Vec::new();
        let outcome = observer.deliver_loop(
            |id| geom.get(&id).copied(),
            |entries| delivered.extend_from_slice(entries),
        );
        assert_eq!(
            outcome,
            ResizeDeliveryOutcome::Completed {
                delivered_count: 2,
                iterations: 1,
            }
        );
        assert_eq!(delivered.len(), 2);
        assert_eq!(delivered[0].target, 10);
        assert_eq!(
            delivered[0].device_pixel_content_box_size,
            ResizeObserverSize::new(150.0, 60.0)
        );
        assert_eq!(delivered[1].target, 11);
        assert_eq!(
            delivered[1].device_pixel_content_box_size,
            ResizeObserverSize::new(300.0, 150.0)
        );

        // No change on second pass -> 0 deliveries.
        let outcome2 = observer.deliver_loop(|id| geom.get(&id).copied(), |_| {});
        assert_eq!(
            outcome2,
            ResizeDeliveryOutcome::Completed {
                delivered_count: 0,
                iterations: 0,
            }
        );
    }

    fn geom_1x(w: f32, h: f32) -> TargetBoxGeometry {
        let s = ResizeObserverSize::new(w, h);
        TargetBoxGeometry::from_boxes(s, s, 1.0)
    }

    #[test]
    fn resize_observer_depth_ordered_cascade_converges() {
        let mut observer = ResizeObserver::new();
        // Register in reverse depth order to verify sorting.
        observer.observe(3, 3, ResizeObserverBoxOptions::ContentBox);
        observer.observe(2, 2, ResizeObserverBoxOptions::ContentBox);
        observer.observe(1, 1, ResizeObserverBoxOptions::ContentBox);

        let geom = Rc::new(RefCell::new(BTreeMap::new()));
        {
            let mut g = geom.borrow_mut();
            g.insert(1, geom_1x(100.0, 100.0));
            g.insert(2, geom_1x(50.0, 50.0));
            g.insert(3, geom_1x(25.0, 25.0));
        }

        // Initial delivery establishes baseline for all three targets.
        let init_outcome = observer.deliver_loop(|id| geom.borrow().get(&id).copied(), |_| {});
        assert_eq!(init_outcome, ResizeDeliveryOutcome::Completed { delivered_count: 3, iterations: 1 });

        // Resize parent (depth 1): depth 1 callback resizes child (depth 2),
        // and depth 2 callback resizes grandchild (depth 3).
        geom.borrow_mut().insert(1, geom_1x(200.0, 100.0));

        let mut order = Vec::new();
        let geom_cb = Rc::clone(&geom);
        let outcome = observer.deliver_loop(
            |id| geom.borrow().get(&id).copied(),
            |entries| {
                for entry in entries {
                    order.push((entry.target, entry.depth));
                    if entry.target == 1 {
                        geom_cb.borrow_mut().insert(2, geom_1x(80.0, 50.0));
                    } else if entry.target == 2 {
                        geom_cb.borrow_mut().insert(3, geom_1x(40.0, 25.0));
                    }
                }
            },
        );

        assert_eq!(outcome, ResizeDeliveryOutcome::Completed { delivered_count: 3, iterations: 3 });
        assert_eq!(order, vec![(1, 1), (2, 2), (3, 3)]);
    }

    #[test]
    fn resize_observer_loop_limit_exceeded_on_ancestor_resize() {
        let mut observer = ResizeObserver::new();
        observer.observe(1, 1, ResizeObserverBoxOptions::ContentBox); // ancestor
        observer.observe(2, 3, ResizeObserverBoxOptions::ContentBox); // descendant

        let geom = Rc::new(RefCell::new(BTreeMap::new()));
        geom.borrow_mut().insert(1, geom_1x(100.0, 100.0));
        geom.borrow_mut().insert(2, geom_1x(50.0, 50.0));

        // Baseline pass.
        let _ = observer.deliver_loop(|id| geom.borrow().get(&id).copied(), |_| {});

        // Resize descendant (depth 3); its callback resizes ancestor (depth 1 <= last_depth 3)!
        geom.borrow_mut().insert(2, geom_1x(60.0, 50.0));

        let geom_cb = Rc::clone(&geom);
        let outcome = observer.deliver_loop(
            |id| geom.borrow().get(&id).copied(),
            |entries| {
                for entry in entries {
                    if entry.target == 2 {
                        // Mutate ancestor (depth 1) -> must trigger LoopLimitExceeded!
                        geom_cb.borrow_mut().insert(1, geom_1x(110.0, 100.0));
                    }
                }
            },
        );

        assert_eq!(
            outcome,
            ResizeDeliveryOutcome::LoopLimitExceeded(ResizeObserverLoopLimitExceeded {
                skipped_targets: vec![1],
                last_depth: 3,
                iterations: 1,
            })
        );
    }

    // -----------------------------------------------------------------------
    // 3. PerformanceTimeline & PerformanceObserver tests
    // -----------------------------------------------------------------------

    #[test]
    fn performance_timeline_mark_measure_and_missing_mark() {
        let mut tl = PerformanceTimeline::new();
        tl.mark("boot-start", 12.5);
        tl.mark("boot-end", 57.5);

        let m1 = tl
            .measure("boot-total", Some("boot-start"), Some("boot-end"), 60.0)
            .expect("measure between two marks");
        assert!(approx_eq_f64(m1.start_time_ms, 12.5));
        assert!(approx_eq_f64(m1.duration_ms, 45.0));

        // Measure from navigation start (None) to current time (None).
        let m2 = tl
            .measure("since-nav", None, None, 100.0)
            .expect("measure from nav start");
        assert!(approx_eq_f64(m2.start_time_ms, 0.0));
        assert!(approx_eq_f64(m2.duration_ms, 100.0));

        // Missing mark returns MarkNotFound.
        let err = tl.measure("bad", Some("does-not-exist"), None, 100.0);
        assert_eq!(
            err,
            Err(PerformanceError::MarkNotFound("does-not-exist".to_string()))
        );
    }

    #[test]
    fn performance_timeline_long_task_and_paint_metrics() {
        let mut tl = PerformanceTimeline::new();

        // <= 50ms is NOT a LongTask.
        assert!(tl.record_task("short", 10.0, 50.0, "main").is_none());
        // > 50ms IS a LongTask.
        let lt = tl
            .record_task("layout-thrash", 70.0, 63.2, "script")
            .expect("should record LongTask");
        assert_eq!(lt.entry_type, PerformanceEntryType::LongTask);
        assert!(approx_eq_f64(lt.duration_ms, 63.2));

        tl.record_paint(PaintKind::FirstPaint, 18.0);
        tl.record_paint(PaintKind::FirstContentfulPaint, 24.0);
        tl.record_paint(PaintKind::LargestContentfulPaint, 110.0);
        tl.record_navigation("https://sexos.local/", 0.0, 140.0, 80.0, 140.0);
        tl.record_resource("app.wasm", 5.0, 32.0, 65_536, "fetch");

        assert_eq!(tl.get_entries_by_type(PerformanceEntryType::LongTask).len(), 1);
        assert_eq!(tl.get_entries_by_type(PerformanceEntryType::Paint).len(), 3);
        assert_eq!(
            tl.get_entries_by_name("first-contentful-paint", Some(PerformanceEntryType::Paint))
                .len(),
            1
        );
        assert_eq!(tl.get_entries_by_type(PerformanceEntryType::Navigation).len(), 1);
        assert_eq!(tl.get_entries_by_type(PerformanceEntryType::Resource).len(), 1);
    }

    #[test]
    fn performance_observer_filtering_buffered_replay_and_ring_eviction() {
        // Ring buffer of capacity 3.
        let mut tl = PerformanceTimeline::with_capacity(3);
        tl.mark("m1", 1.0);
        tl.record_paint(PaintKind::FirstPaint, 2.0);
        tl.mark("m2", 3.0);
        // Pushing 4th evicts "m1".
        tl.record_task("heavy", 4.0, 80.0, "main");
        assert_eq!(tl.len(), 3);
        assert!(tl.get_entries_by_name("m1", None).is_empty());

        // Observer with buffered: true replays existing Paint & LongTask entries.
        let obs_buf = tl.observe(
            PerformanceObserverOptions::new(vec![
                PerformanceEntryType::Paint,
                PerformanceEntryType::LongTask,
            ])
            .with_buffered(true),
        );
        // Observer with buffered: false does NOT replay past entries.
        let obs_live = tl.observe(PerformanceObserverOptions::new(vec![
            PerformanceEntryType::LongTask,
        ]));

        let replayed = tl.take_records(obs_buf);
        assert_eq!(replayed.len(), 2);
        assert_eq!(replayed[0].entry_type, PerformanceEntryType::Paint);
        assert_eq!(replayed[1].entry_type, PerformanceEntryType::LongTask);
        assert!(tl.take_records(obs_live).is_empty());

        // New LongTask arrives -> both observers receive it; Mark is filtered out.
        tl.mark("m3", 10.0);
        tl.record_task("heavy-2", 12.0, 95.0, "wasm");
        assert_eq!(tl.take_records(obs_buf).len(), 1);
        let live_records = tl.take_records(obs_live);
        assert_eq!(live_records.len(), 1);
        assert_eq!(live_records[0].name, "heavy-2");

        assert!(tl.disconnect(obs_live));
        tl.record_task("heavy-3", 20.0, 60.0, "js");
        assert!(tl.take_records(obs_live).is_empty());
    }

    // -----------------------------------------------------------------------
    // 4. 240 Hz RafScheduler tests
    // -----------------------------------------------------------------------

    #[test]
    fn raf_scheduler_240hz_next_frame_deferral() {
        let mut raf = RafScheduler::new_240hz();
        assert!(approx_eq_f64(raf.frame_interval_ms(), 1000.0 / 240.0));

        let log = Rc::new(RefCell::new(Vec::new()));
        let log1 = Rc::clone(&log);

        // Callback 1 registers Callback 2 *inside* frame 1.
        raf.request_animation_frame(move |ts, sched| {
            log1.borrow_mut().push(("frame1", ts));
            let log2 = Rc::clone(&log1);
            sched.request_animation_frame(move |ts2, _sched2| {
                log2.borrow_mut().push(("frame2", ts2));
            });
        });

        let (t1, ran1) = raf.step_next_vsync();
        assert_eq!(ran1, 1);
        assert!(approx_eq_f64(t1, 0.0));
        // Callback 2 MUST NOT have fired in frame 1!
        assert_eq!(log.borrow().len(), 1);
        assert_eq!(log.borrow()[0].0, "frame1");
        assert_eq!(raf.pending_count(), 1);

        let (t2, ran2) = raf.step_next_vsync();
        assert_eq!(ran2, 1);
        assert!(approx_eq_f64(t2, FRAME_BUDGET_240HZ_MS));
        assert_eq!(log.borrow().len(), 2);
        assert_eq!(log.borrow()[1].0, "frame2");
        assert!(approx_eq_f64(log.borrow()[1].1, FRAME_BUDGET_240HZ_MS));
        assert_eq!(raf.frame_count(), 2);
    }

    #[test]
    fn raf_scheduler_cancel_before_and_during_frame() {
        let mut raf = RafScheduler::new_240hz();
        let ran = Rc::new(RefCell::new(Vec::new()));

        let ran_a = Rc::clone(&ran);
        let id_to_cancel_before = raf.request_animation_frame(move |_, _| {
            ran_a.borrow_mut().push("cancelled-before");
        });
        assert!(raf.cancel_animation_frame(id_to_cancel_before));

        // Callback B will cancel sibling Callback C during the same frame!
        let sibling_id = Rc::new(RefCell::new(0u64));
        let sibling_id_for_b = Rc::clone(&sibling_id);
        let ran_b = Rc::clone(&ran);
        raf.request_animation_frame(move |_, sched| {
            ran_b.borrow_mut().push("B");
            let cid = *sibling_id_for_b.borrow();
            sched.cancel_animation_frame(cid);
        });

        let ran_c = Rc::clone(&ran);
        let id_c = raf.request_animation_frame(move |_, _| {
            ran_c.borrow_mut().push("C");
        });
        *sibling_id.borrow_mut() = id_c;

        let executed = raf.step_vsync(16.0);
        assert_eq!(executed, 1);
        assert_eq!(*ran.borrow(), vec!["B"]);
    }

    // -----------------------------------------------------------------------
    // 5. IdleScheduler tests
    // -----------------------------------------------------------------------

    #[test]
    fn idle_scheduler_budget_exhaustion_defers_remaining() {
        let mut idle = IdleScheduler::new();
        let log = Rc::new(RefCell::new(Vec::new()));

        for idx in 1..=3 {
            let log_i = Rc::clone(&log);
            idle.request_idle_callback(0.0, IdleCallbackOptions::none(), move |deadline, _| {
                log_i.borrow_mut().push((idx, deadline));
                2.5 // each callback consumes 2.5 ms
            });
        }

        // 240 Hz frame budget (~4.1667 ms):
        // - CB 1 runs with ~4.1667 ms remaining -> consumes 2.5 ms (1.6667 ms left)
        // - CB 2 runs with ~1.6667 ms remaining -> consumes 2.5 ms (0.0 ms left)
        // - CB 3 deferred because remaining == 0.0 and no timeout.
        let r1 = idle.run_idle_period(0.0, FRAME_BUDGET_240HZ_MS);
        assert_eq!(r1.executed, 2);
        assert_eq!(r1.timed_out_executed, 0);
        assert_eq!(r1.remaining_queued, 1);
        assert!(approx_eq_f64(r1.elapsed_ms, 5.0));

        {
            let entries = log.borrow();
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].0, 1);
            assert!(!entries[0].1.did_timeout());
            assert!(approx_eq_f64(entries[0].1.time_remaining(), FRAME_BUDGET_240HZ_MS));
            assert_eq!(entries[1].0, 2);
            assert!(approx_eq_f64(
                entries[1].1.time_remaining(),
                FRAME_BUDGET_240HZ_MS - 2.5
            ));
        }

        // Next idle period runs CB 3.
        let r2 = idle.run_idle_period(FRAME_BUDGET_240HZ_MS, FRAME_BUDGET_240HZ_MS);
        assert_eq!(r2.executed, 1);
        assert_eq!(r2.remaining_queued, 0);
        assert_eq!(log.borrow().len(), 3);
        assert_eq!(log.borrow()[2].0, 3);
    }

    #[test]
    fn idle_scheduler_timeout_force_fires_with_zero_budget() {
        let mut idle = IdleScheduler::new();
        let fired = Rc::new(RefCell::new(Vec::new()));

        let f1 = Rc::clone(&fired);
        idle.request_idle_callback(10.0, IdleCallbackOptions::none(), move |d, _| {
            f1.borrow_mut().push(("no-timeout", d));
            1.0
        });

        let f2 = Rc::clone(&fired);
        idle.request_idle_callback(
            10.0,
            IdleCallbackOptions::with_timeout(50.0), // expires at t = 60.0
            move |d, _| {
                f2.borrow_mut().push(("timed-out", d));
                0.5
            },
        );

        // At t = 65.0 with 0.0 ms budget: "no-timeout" stays deferred,
        // "timed-out" MUST force-fire with did_timeout == true and time_remaining == 0.0.
        let report = idle.run_idle_period(65.0, 0.0);
        assert_eq!(report.executed, 1);
        assert_eq!(report.timed_out_executed, 1);
        assert_eq!(report.remaining_queued, 1);

        let entries = fired.borrow();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "timed-out");
        assert!(entries[0].1.did_timeout());
        assert!(approx_eq_f64(entries[0].1.time_remaining(), 0.0));
    }

    #[test]
    fn idle_scheduler_cancel_and_nested_deferral() {
        let mut idle = IdleScheduler::new();
        let order = Rc::new(RefCell::new(Vec::new()));

        let o_cancel = Rc::clone(&order);
        let cancel_id = idle.request_idle_callback(0.0, IdleCallbackOptions::none(), move |_, _| {
            o_cancel.borrow_mut().push("cancelled");
            0.5
        });
        assert!(idle.cancel_idle_callback(cancel_id));

        let o1 = Rc::clone(&order);
        idle.request_idle_callback(0.0, IdleCallbackOptions::none(), move |_, sched| {
            o1.borrow_mut().push("first");
            let o2 = Rc::clone(&o1);
            sched.request_idle_callback(1.0, IdleCallbackOptions::none(), move |_, _| {
                o2.borrow_mut().push("nested-next-period");
                0.5
            });
            0.5
        });

        // Even with huge budget, nested idle callback is deferred to the next idle period.
        let r1 = idle.run_idle_period(0.0, 20.0);
        assert_eq!(r1.executed, 1);
        assert_eq!(r1.remaining_queued, 1);
        assert_eq!(*order.borrow(), vec!["first"]);

        let r2 = idle.run_idle_period(20.0, 20.0);
        assert_eq!(r2.executed, 1);
        assert_eq!(r2.remaining_queued, 0);
        assert_eq!(*order.borrow(), vec!["first", "nested-next-period"]);
    }
}
