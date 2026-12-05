// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` WHATWG HTML Event Loop, Spec-Compliant Timers,
//! `AbortController`/`AbortSignal`, and Unhandled Promise Rejection Tracker.
//!
//! Implements:
//! - **Priority Task Queues** ([`TaskSource`]: `UserInteraction`, `DomManipulation`,
//!   `Networking`, `Timer`, `Idle`) with a deterministic fair scheduler and
//!   bounded-wait starvation prevention.
//! - **Microtask Checkpoint Draining** ([`EventLoop::queue_microtask`],
//!   [`EventLoop::perform_microtask_checkpoint`]) with FIFO re-entrant draining
//!   after every macrotask turn and a runaway guard ([`MAX_MICROTASKS_PER_CHECKPOINT`]).
//! - **WHATWG HTML Living Standard Timers** ([`EventLoop::set_timeout`],
//!   [`EventLoop::set_interval`], [`EventLoop::clear_timeout`],
//!   [`EventLoop::clear_interval`]) with exact nested-timer clamping
//!   (`nesting_level > 5` -> minimum delay `>= 4 ms`), monotonic virtual clock
//!   ([`EventLoop::advance_time_ms`]), deterministic `(fire_at_ms, timer_id)` ordering,
//!   and drift-free interval rescheduling.
//! - **`AbortController` / `AbortSignal`** ([`AbortController`], [`AbortSignal`],
//!   [`AbortSignal::timeout`], [`AbortSignal::any`]) with instant propagation,
//!   reason preservation, and timer-backed automatic timeout aborts.
//! - **Unhandled Promise Rejection Tracker** ([`RejectionTracker`]) implementing
//!   the `unhandledrejection` -> `rejectionhandled` lifecycle across microtask checkpoints.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

// ---------------------------------------------------------------------------
// Constants (WHATWG HTML Living Standard)
// ---------------------------------------------------------------------------

/// Default maximum microtasks drained in a single microtask checkpoint before
/// yielding to prevent infinite `Promise.resolve().then(loop)` browser lockups.
pub const MAX_MICROTASKS_PER_CHECKPOINT: usize = 10_000;

/// HTML Living Standard §8.6 nesting level threshold above which timer delays
/// are clamped to [`HTML_TIMER_MIN_NESTED_DELAY_MS`].
pub const HTML_TIMER_NESTING_THRESHOLD: u32 = 5;

/// HTML Living Standard §8.6 minimum delay in milliseconds when timer nesting
/// level exceeds [`HTML_TIMER_NESTING_THRESHOLD`].
pub const HTML_TIMER_MIN_NESTED_DELAY_MS: u64 = 4;

/// Default maximum number of turns a non-empty task queue may wait while other
/// queues are dispatched before starvation prevention promotes it.
pub const DEFAULT_STARVATION_LIMIT: u32 = 4;

/// Default safety cap on timer firings within a single `advance_time_ms` call.
pub const DEFAULT_MAX_TIMER_FIRINGS_PER_ADVANCE: usize = 10_000;

// ---------------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------------

/// Unique identifier for a scheduled macrotask.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(pub u64);

/// Unique identifier for a timer created by `set_timeout` or `set_interval`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimerId(pub u64);

/// Unique identifier for an [`AbortController`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AbortControllerId(pub u64);

/// Unique identifier for an [`AbortSignal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AbortSignalId(pub u64);

/// Lightweight Promise identifier for [`RejectionTracker`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PromiseId(pub u64);

// ---------------------------------------------------------------------------
// Task Sources & Fair Priority Scheduler
// ---------------------------------------------------------------------------

/// WHATWG HTML task source categories ordered from highest to lowest base priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(usize)]
pub enum TaskSource {
    /// Pointer, keyboard, and direct user input events.
    UserInteraction = 0,
    /// DOM mutation, layout, and rendering lifecycle tasks.
    DomManipulation = 1,
    /// Fetch, XHR, WebSocket, and network completion tasks.
    Networking = 2,
    /// `setTimeout` / `setInterval` timer callbacks.
    Timer = 3,
    /// Low-priority background / `requestIdleCallback` work.
    Idle = 4,
}

impl TaskSource {
    /// All task sources in descending base priority order.
    pub const ALL: [TaskSource; 5] = [
        TaskSource::UserInteraction,
        TaskSource::DomManipulation,
        TaskSource::Networking,
        TaskSource::Timer,
        TaskSource::Idle,
    ];

    /// Total number of task source queues.
    pub const COUNT: usize = 5;

    #[inline]
    const fn index(self) -> usize {
        self as usize
    }

    /// Consecutive dispatch burst quantum before yielding to other ready queues.
    #[inline]
    const fn burst_quantum(self) -> u32 {
        match self {
            TaskSource::UserInteraction => 3,
            TaskSource::DomManipulation => 2,
            TaskSource::Networking => 2,
            TaskSource::Timer => 2,
            TaskSource::Idle => 1,
        }
    }
}

/// Callback signature for macrotasks and microtasks.
pub type LoopCallback = Box<dyn FnOnce(&mut EventLoop)>;

/// Callback signature for repeating `setInterval` timers.
pub type IntervalCallback = Box<dyn FnMut(&mut EventLoop)>;

struct Macrotask {
    id: TaskId,
    source: TaskSource,
    nesting_level: u32,
    callback: LoopCallback,
}

/// Summary of a single microtask checkpoint execution.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MicrotaskCheckpointReport {
    /// Number of microtasks executed during this checkpoint.
    pub drained: usize,
    /// `true` if draining stopped early because `max_microtasks_per_checkpoint` was reached.
    pub hit_limit: bool,
    /// Number of microtasks still queued after the checkpoint ended.
    pub remaining: usize,
    /// Number of newly reported `UnhandledRejection` events flushed at checkpoint end.
    pub unhandled_rejections_reported: usize,
}

/// Summary of a single macrotask turn (one macrotask + its trailing microtask checkpoint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnSummary {
    /// ID of the executed macrotask.
    pub task_id: TaskId,
    /// Source queue from which the macrotask was selected.
    pub source: TaskSource,
    /// Report from the mandatory post-macrotask microtask checkpoint.
    pub microtasks: MicrotaskCheckpointReport,
}

/// Summary of an [`EventLoop::advance_time_ms`] virtual clock step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdvanceReport {
    /// Number of timer firings executed during the advance.
    pub timers_fired: usize,
    /// Total microtasks drained across all checkpoints during the advance.
    pub microtasks_drained: usize,
    /// `true` if any microtask checkpoint hit its safety cap.
    pub hit_microtask_limit: bool,
    /// `true` if timer firings hit the per-advance safety cap.
    pub hit_timer_firing_limit: bool,
    /// Virtual clock timestamp in milliseconds after the advance completed.
    pub now_ms: u64,
}

/// Cumulative runtime telemetry for [`EventLoop`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventLoopStats {
    pub macrotasks_executed: u64,
    pub microtasks_executed: u64,
    pub microtask_checkpoints: u64,
    pub microtask_limit_hits: u64,
    pub timers_fired: u64,
    pub starvation_promotions: u64,
}

// ---------------------------------------------------------------------------
// Timers
// ---------------------------------------------------------------------------

enum TimerAction {
    Once(LoopCallback),
    Repeat(IntervalCallback),
    AbortTimeout(AbortSignalId),
}

struct TimerEntry {
    fire_at_ms: u64,
    interval_ms: Option<u64>,
    nesting_level: u32,
    action: TimerAction,
}

// ---------------------------------------------------------------------------
// AbortController & AbortSignal (WHATWG DOM §3.1)
// ---------------------------------------------------------------------------

/// Reason attached to an aborted [`AbortSignal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbortReason {
    /// Default DOMException `"AbortError"` when aborted without an explicit reason.
    AbortError(String),
    /// DOMException `"TimeoutError"` produced by `AbortSignal.timeout(ms)`.
    TimeoutError(String),
    /// User-supplied custom abort reason.
    Custom(String),
}

impl AbortReason {
    /// Default `"AbortError"` reason.
    pub fn default_abort() -> Self {
        Self::AbortError("The operation was aborted.".to_string())
    }

    /// Default `"TimeoutError"` reason for `AbortSignal.timeout(ms)`.
    pub fn timeout(delay_ms: u64) -> Self {
        let mut msg = String::from("signal timed out after ");
        push_u64_decimal(&mut msg, delay_ms);
        msg.push_str(" ms");
        Self::TimeoutError(msg)
    }

    /// Custom string reason.
    pub fn custom(reason: impl Into<String>) -> Self {
        Self::Custom(reason.into())
    }

    /// Human-readable message for this abort reason.
    pub fn message(&self) -> &str {
        match self {
            Self::AbortError(m) | Self::TimeoutError(m) | Self::Custom(m) => m.as_str(),
        }
    }
}

impl fmt::Display for AbortReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AbortError(m) => write!(f, "AbortError: {}", m),
            Self::TimeoutError(m) => write!(f, "TimeoutError: {}", m),
            Self::Custom(m) => write!(f, "{}", m),
        }
    }
}

/// Callback invoked synchronously when an [`AbortSignal`] transitions to aborted.
pub type AbortListener = Box<dyn FnOnce(&AbortReason)>;

struct AbortSignalState {
    aborted: bool,
    reason: Option<AbortReason>,
    listeners: Vec<AbortListener>,
    /// Composite signals created via `AbortSignal::any` that depend on this signal.
    dependents: Vec<AbortSignalId>,
    /// Optional backing timer for `AbortSignal::timeout`.
    timeout_timer: Option<TimerId>,
}

impl AbortSignalState {
    fn new() -> Self {
        Self {
            aborted: false,
            reason: None,
            listeners: Vec::new(),
            dependents: Vec::new(),
            timeout_timer: None,
        }
    }

    fn new_aborted(reason: AbortReason) -> Self {
        Self {
            aborted: true,
            reason: Some(reason),
            listeners: Vec::new(),
            dependents: Vec::new(),
            timeout_timer: None,
        }
    }
}

/// Ergonomic handle to an `AbortController` managed by an [`EventLoop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AbortController {
    controller_id: AbortControllerId,
    signal_id: AbortSignalId,
}

impl AbortController {
    /// Creates a new `AbortController` and its paired [`AbortSignal`] on `el`.
    pub fn new(el: &mut EventLoop) -> Self {
        let (controller_id, signal_id) = el.create_abort_controller();
        Self {
            controller_id,
            signal_id,
        }
    }

    /// Returns the controller's unique ID.
    #[inline]
    pub fn id(self) -> AbortControllerId {
        self.controller_id
    }

    /// Returns the paired [`AbortSignal`] handle.
    #[inline]
    pub fn signal(self) -> AbortSignal {
        AbortSignal { id: self.signal_id }
    }

    /// Aborts the controller's signal with an optional `reason`, propagating
    /// synchronously to all listeners and dependent composite signals.
    /// Returns `true` if this call triggered the abort, or `false` if already aborted.
    pub fn abort(self, el: &mut EventLoop, reason: Option<AbortReason>) -> bool {
        el.abort_controller(self.controller_id, reason)
    }
}

/// Ergonomic handle to an `AbortSignal` managed by an [`EventLoop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AbortSignal {
    id: AbortSignalId,
}

impl AbortSignal {
    /// Wraps an existing [`AbortSignalId`].
    #[inline]
    pub const fn from_id(id: AbortSignalId) -> Self {
        Self { id }
    }

    /// Returns the underlying [`AbortSignalId`].
    #[inline]
    pub const fn id(self) -> AbortSignalId {
        self.id
    }

    /// `AbortSignal.abort(reason)`: returns a signal that is already aborted.
    pub fn abort(el: &mut EventLoop, reason: Option<AbortReason>) -> Self {
        Self {
            id: el.abort_signal_abort(reason),
        }
    }

    /// `AbortSignal.timeout(ms)`: returns a signal that automatically aborts
    /// with [`AbortReason::TimeoutError`] after `delay_ms` milliseconds.
    pub fn timeout(el: &mut EventLoop, delay_ms: u64) -> Self {
        Self {
            id: el.abort_signal_timeout(delay_ms),
        }
    }

    /// `AbortSignal.any(signals)`: returns a composite signal that aborts as soon
    /// as any of the input `signals` aborts, preserving the first aborting signal's reason.
    pub fn any(el: &mut EventLoop, signals: &[AbortSignal]) -> Self {
        let ids: Vec<AbortSignalId> = signals.iter().map(|s| s.id).collect();
        Self {
            id: el.abort_signal_any(&ids),
        }
    }

    /// Returns `true` if this signal has been aborted.
    #[inline]
    pub fn aborted(self, el: &EventLoop) -> bool {
        el.signal_aborted(self.id)
    }

    /// Returns the abort reason if this signal has been aborted.
    #[inline]
    pub fn reason(self, el: &EventLoop) -> Option<&AbortReason> {
        el.signal_reason(self.id)
    }

    /// Returns `Err(reason)` if aborted, or `Ok(())` if still active.
    #[inline]
    pub fn throw_if_aborted(self, el: &EventLoop) -> Result<(), AbortReason> {
        el.signal_throw_if_aborted(self.id)
    }

    /// Registers a one-shot listener invoked synchronously when this signal aborts.
    pub fn on_abort<F>(self, el: &mut EventLoop, listener: F)
    where
        F: FnOnce(&AbortReason) + 'static,
    {
        el.on_abort(self.id, listener);
    }
}

// ---------------------------------------------------------------------------
// Unhandled Promise Rejection Tracker (WHATWG HTML §8.1.7.3.1)
// ---------------------------------------------------------------------------

/// Lifecycle event emitted by [`RejectionTracker`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RejectionEvent {
    /// Emitted at microtask checkpoint when a rejected promise has no rejection handler.
    UnhandledRejection {
        promise_id: PromiseId,
        reason: String,
    },
    /// Emitted when a rejection handler attaches to a previously reported unhandled rejection.
    RejectionHandled {
        promise_id: PromiseId,
    },
}

/// Tracks rejected promises across microtask checkpoints per WHATWG HTML §8.1.7.3.1.
#[derive(Default)]
pub struct RejectionTracker {
    /// Rejections created during the current turn that haven't hit a checkpoint yet.
    pending_unhandled: BTreeMap<PromiseId, String>,
    /// Insertion order for deterministic `UnhandledRejection` emission.
    pending_order: VecDeque<PromiseId>,
    /// Promises that already emitted `UnhandledRejection` and remain unhandled.
    reported_unhandled: BTreeSet<PromiseId>,
    /// Emitted events log.
    events: Vec<RejectionEvent>,
}

impl RejectionTracker {
    /// Creates an empty [`RejectionTracker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// HostPromiseRejectionTracker(`promise`, `"reject"`):
    /// records a rejected promise that currently has no rejection handler.
    pub fn on_reject(&mut self, promise_id: PromiseId, reason: impl Into<String>) {
        if self.reported_unhandled.contains(&promise_id) {
            return;
        }
        if !self.pending_unhandled.contains_key(&promise_id) {
            self.pending_order.push_back(promise_id);
        }
        self.pending_unhandled.insert(promise_id, reason.into());
    }

    /// HostPromiseRejectionTracker(`promise`, `"handle"`):
    /// records that a rejection handler was attached to `promise_id`.
    ///
    /// - If caught *before* the microtask checkpoint, cancels the pending report
    ///   without emitting any event.
    /// - If caught *after* `UnhandledRejection` was already emitted, emits
    ///   [`RejectionEvent::RejectionHandled`].
    pub fn on_handle(&mut self, promise_id: PromiseId) {
        if self.pending_unhandled.remove(&promise_id).is_some() {
            // Handled before checkpoint — suppress UnhandledRejection completely.
            return;
        }
        if self.reported_unhandled.remove(&promise_id) {
            self.events
                .push(RejectionEvent::RejectionHandled { promise_id });
        }
    }

    /// Flushes all still-unhandled rejections into [`RejectionEvent::UnhandledRejection`]
    /// events. Called automatically at the end of every microtask checkpoint.
    /// Returns the number of newly emitted `UnhandledRejection` events.
    pub fn notify_about_rejected_promises(&mut self) -> usize {
        let mut emitted = 0usize;
        while let Some(promise_id) = self.pending_order.pop_front() {
            if let Some(reason) = self.pending_unhandled.remove(&promise_id) {
                self.reported_unhandled.insert(promise_id);
                self.events
                    .push(RejectionEvent::UnhandledRejection { promise_id, reason });
                emitted += 1;
            }
        }
        emitted
    }

    /// Returns a slice of all emitted rejection events so far.
    #[inline]
    pub fn events(&self) -> &[RejectionEvent] {
        &self.events
    }

    /// Drains and returns all emitted rejection events.
    pub fn drain_events(&mut self) -> Vec<RejectionEvent> {
        core::mem::take(&mut self.events)
    }

    /// Returns `true` if `promise_id` has been reported as unhandled and is still unhandled.
    #[inline]
    pub fn is_reported_unhandled(&self, promise_id: PromiseId) -> bool {
        self.reported_unhandled.contains(&promise_id)
    }

    /// Returns `true` if `promise_id` is pending notification at the next microtask checkpoint.
    #[inline]
    pub fn is_pending_unhandled(&self, promise_id: PromiseId) -> bool {
        self.pending_unhandled.contains_key(&promise_id)
    }

    /// Number of currently reported unhandled rejections that have not yet been handled.
    #[inline]
    pub fn reported_unhandled_count(&self) -> usize {
        self.reported_unhandled.len()
    }
}

// ---------------------------------------------------------------------------
// EventLoop
// ---------------------------------------------------------------------------

/// WHATWG HTML Event Loop with fair priority task queues, bounded microtask
/// checkpoints, spec-compliant nested-clamped timers, `AbortController`/`AbortSignal`,
/// and unhandled promise rejection tracking.
pub struct EventLoop {
    // Priority task queues indexed by TaskSource::index()
    task_queues: [VecDeque<Macrotask>; TaskSource::COUNT],
    // Consecutive turns each queue has waited while ready
    turns_waiting: [u32; TaskSource::COUNT],
    // Burst tracking for fair priority scheduling
    last_dispatched_source: Option<TaskSource>,
    consecutive_from_source: u32,
    starvation_limit: u32,

    // Microtask queue & checkpoint state
    microtask_queue: VecDeque<LoopCallback>,
    performing_microtask_checkpoint: bool,
    max_microtasks_per_checkpoint: usize,

    // Virtual monotonic clock & timers
    now_ms: u64,
    timer_nesting_level: u32,
    timers: BTreeMap<TimerId, TimerEntry>,
    /// Deterministic firing schedule keyed by `(fire_at_ms, timer_id)`.
    timer_schedule: BTreeSet<(u64, TimerId)>,
    running_timer_id: Option<TimerId>,
    running_timer_cancelled: bool,
    max_timer_firings_per_advance: usize,

    // AbortController / AbortSignal registry
    controllers: BTreeMap<AbortControllerId, AbortSignalId>,
    signals: BTreeMap<AbortSignalId, AbortSignalState>,

    // Unhandled promise rejection tracker
    rejection_tracker: RejectionTracker,

    // Monotonic ID generators
    next_task_id: u64,
    next_timer_id: u64,
    next_controller_id: u64,
    next_signal_id: u64,

    // Telemetry
    stats: EventLoopStats,
}

impl Default for EventLoop {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLoop {
    /// Creates a new [`EventLoop`] with WHATWG HTML defaults.
    pub fn new() -> Self {
        Self {
            task_queues: [
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
                VecDeque::new(),
            ],
            turns_waiting: [0; TaskSource::COUNT],
            last_dispatched_source: None,
            consecutive_from_source: 0,
            starvation_limit: DEFAULT_STARVATION_LIMIT,
            microtask_queue: VecDeque::new(),
            performing_microtask_checkpoint: false,
            max_microtasks_per_checkpoint: MAX_MICROTASKS_PER_CHECKPOINT,
            now_ms: 0,
            timer_nesting_level: 0,
            timers: BTreeMap::new(),
            timer_schedule: BTreeSet::new(),
            running_timer_id: None,
            running_timer_cancelled: false,
            max_timer_firings_per_advance: DEFAULT_MAX_TIMER_FIRINGS_PER_ADVANCE,
            controllers: BTreeMap::new(),
            signals: BTreeMap::new(),
            rejection_tracker: RejectionTracker::new(),
            next_task_id: 1,
            next_timer_id: 1,
            next_controller_id: 1,
            next_signal_id: 1,
            stats: EventLoopStats::default(),
        }
    }

    /// Overrides the maximum microtasks drained per checkpoint (clamped to `>= 1`).
    pub fn with_max_microtasks_per_checkpoint(mut self, limit: usize) -> Self {
        self.max_microtasks_per_checkpoint = limit.max(1);
        self
    }

    /// Overrides the starvation prevention threshold (clamped to `>= 1`).
    pub fn with_starvation_limit(mut self, limit: u32) -> Self {
        self.starvation_limit = limit.max(1);
        self
    }

    /// Overrides the safety cap on timer firings per `advance_time_ms` call (clamped to `>= 1`).
    pub fn with_max_timer_firings_per_advance(mut self, limit: usize) -> Self {
        self.max_timer_firings_per_advance = limit.max(1);
        self
    }

    // -----------------------------------------------------------------------
    // Inspection
    // -----------------------------------------------------------------------

    /// Current monotonic virtual clock time in milliseconds.
    #[inline]
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    /// Current HTML timer nesting depth (0 outside timer callbacks).
    #[inline]
    pub fn timer_nesting_level(&self) -> u32 {
        self.timer_nesting_level
    }

    /// Total queued macrotasks across all [`TaskSource`] queues.
    pub fn pending_task_count(&self) -> usize {
        self.task_queues.iter().map(VecDeque::len).sum()
    }

    /// Queued macrotasks in a specific [`TaskSource`] queue.
    #[inline]
    pub fn pending_task_count_for(&self, source: TaskSource) -> usize {
        self.task_queues[source.index()].len()
    }

    /// Number of queued microtasks awaiting the next checkpoint.
    #[inline]
    pub fn pending_microtask_count(&self) -> usize {
        self.microtask_queue.len()
    }

    /// Number of currently active (scheduled, uncancelled) timers.
    #[inline]
    pub fn active_timer_count(&self) -> usize {
        self.timers.len()
    }

    /// Cumulative event loop telemetry.
    #[inline]
    pub fn stats(&self) -> EventLoopStats {
        self.stats
    }

    /// Read-only access to the [`RejectionTracker`].
    #[inline]
    pub fn rejection_tracker(&self) -> &RejectionTracker {
        &self.rejection_tracker
    }

    /// Mutable access to the [`RejectionTracker`].
    #[inline]
    pub fn rejection_tracker_mut(&mut self) -> &mut RejectionTracker {
        &mut self.rejection_tracker
    }

    // -----------------------------------------------------------------------
    // Macrotask Queues & Fair Priority Scheduling
    // -----------------------------------------------------------------------

    /// Enqueues a macrotask into the specified [`TaskSource`] FIFO queue.
    pub fn queue_task<F>(&mut self, source: TaskSource, callback: F) -> TaskId
    where
        F: FnOnce(&mut EventLoop) + 'static,
    {
        let id = TaskId(self.next_task_id);
        self.next_task_id += 1;
        self.task_queues[source.index()].push_back(Macrotask {
            id,
            source,
            nesting_level: 0,
            callback: Box::new(callback),
        });
        id
    }

    /// Selects the next non-empty [`TaskSource`] using deterministic fair priority
    /// scheduling with starvation prevention.
    fn select_next_source(&mut self) -> Option<TaskSource> {
        // 1. Starvation prevention: if any non-empty queue has waited >= starvation_limit
        //    turns, promote the most-starved queue (breaking ties by base priority).
        let mut starved_pick: Option<(TaskSource, u32)> = None;
        for source in TaskSource::ALL {
            let idx = source.index();
            if !self.task_queues[idx].is_empty() && self.turns_waiting[idx] >= self.starvation_limit
            {
                let age = self.turns_waiting[idx];
                match starved_pick {
                    None => starved_pick = Some((source, age)),
                    Some((_, best_age)) if age > best_age => starved_pick = Some((source, age)),
                    _ => {}
                }
            }
        }
        if let Some((source, _)) = starved_pick {
            self.stats.starvation_promotions += 1;
            return Some(source);
        }

        // 2. Priority order with burst quantum: pick highest-priority ready queue,
        //    unless it has already exhausted its consecutive burst quantum and another
        //    lower-priority queue is ready.
        let mut ready = [false; TaskSource::COUNT];
        let mut ready_count = 0usize;
        for source in TaskSource::ALL {
            if !self.task_queues[source.index()].is_empty() {
                ready[source.index()] = true;
                ready_count += 1;
            }
        }
        if ready_count == 0 {
            return None;
        }

        for source in TaskSource::ALL {
            if !ready[source.index()] {
                continue;
            }
            let exhausted = self.last_dispatched_source == Some(source)
                && self.consecutive_from_source >= source.burst_quantum();
            if exhausted && ready_count > 1 {
                continue;
            }
            return Some(source);
        }

        // Fallback: pick first ready source.
        TaskSource::ALL.into_iter().find(|s| ready[s.index()])
    }

    /// Pops the next macrotask according to fair priority scheduling and updates
    /// wait/burst counters.
    fn pop_next_task(&mut self) -> Option<Macrotask> {
        let chosen = self.select_next_source()?;
        let task = self.task_queues[chosen.index()].pop_front()?;

        // Update burst tracking
        if self.last_dispatched_source == Some(chosen) {
            self.consecutive_from_source += 1;
        } else {
            self.last_dispatched_source = Some(chosen);
            self.consecutive_from_source = 1;
        }

        // Update starvation ages: reset chosen, age all other non-empty queues
        for source in TaskSource::ALL {
            let idx = source.index();
            if source == chosen {
                self.turns_waiting[idx] = 0;
            } else if !self.task_queues[idx].is_empty() {
                self.turns_waiting[idx] = self.turns_waiting[idx].saturating_add(1);
            } else {
                self.turns_waiting[idx] = 0;
            }
        }

        Some(task)
    }

    /// Executes a single macrotask turn followed immediately by a full microtask
    /// checkpoint. Returns `None` if all macrotask queues are empty.
    pub fn run_next_task(&mut self) -> Option<TurnSummary> {
        let task = self.pop_next_task()?;
        let prev_nesting = self.timer_nesting_level;
        self.timer_nesting_level = task.nesting_level;
        (task.callback)(self);
        self.timer_nesting_level = prev_nesting;
        self.stats.macrotasks_executed += 1;

        let microtasks = self.perform_microtask_checkpoint();
        Some(TurnSummary {
            task_id: task.id,
            source: task.source,
            microtasks,
        })
    }

    /// Drains all currently queued microtasks (if any) and then runs macrotasks
    /// (each followed by its microtask checkpoint) until all queues are empty or
    /// `max_turns` macrotasks have executed.
    pub fn run_until_idle(&mut self, max_turns: usize) -> usize {
        if !self.microtask_queue.is_empty() {
            let _ = self.perform_microtask_checkpoint();
        }
        let mut executed = 0usize;
        while executed < max_turns {
            if self.run_next_task().is_none() {
                break;
            }
            executed += 1;
        }
        executed
    }

    // -----------------------------------------------------------------------
    // Microtask Queue & Checkpoint Draining
    // -----------------------------------------------------------------------

    /// Enqueues a microtask onto the FIFO microtask queue.
    pub fn queue_microtask<F>(&mut self, callback: F)
    where
        F: FnOnce(&mut EventLoop) + 'static,
    {
        self.microtask_queue.push_back(Box::new(callback));
    }

    /// Performs a WHATWG HTML §8.1.7.3 microtask checkpoint:
    /// - Re-entrancy guarded (nested calls return immediately).
    /// - Drains all microtasks in FIFO order, including microtasks queued while
    ///   draining, up to `max_microtasks_per_checkpoint`.
    /// - Flushes pending unhandled promise rejections at the end of the checkpoint.
    pub fn perform_microtask_checkpoint(&mut self) -> MicrotaskCheckpointReport {
        if self.performing_microtask_checkpoint {
            return MicrotaskCheckpointReport {
                drained: 0,
                hit_limit: false,
                remaining: self.microtask_queue.len(),
                unhandled_rejections_reported: 0,
            };
        }

        self.performing_microtask_checkpoint = true;
        self.stats.microtask_checkpoints += 1;

        let mut drained = 0usize;
        let mut hit_limit = false;

        while let Some(cb) = self.microtask_queue.pop_front() {
            if drained >= self.max_microtasks_per_checkpoint {
                // Put it back at the front so no microtask is silently lost.
                self.microtask_queue.push_front(cb);
                hit_limit = true;
                self.stats.microtask_limit_hits += 1;
                break;
            }
            cb(self);
            drained += 1;
            self.stats.microtasks_executed += 1;
        }

        let unhandled_rejections_reported =
            self.rejection_tracker.notify_about_rejected_promises();

        self.performing_microtask_checkpoint = false;

        MicrotaskCheckpointReport {
            drained,
            hit_limit,
            remaining: self.microtask_queue.len(),
            unhandled_rejections_reported,
        }
    }

    // -----------------------------------------------------------------------
    // HTML Spec Timers (setTimeout / setInterval / clearTimeout / clearInterval)
    // -----------------------------------------------------------------------

    /// Computes the effective HTML delay and child nesting level per HTML §8.6:
    /// nesting level > 5 forces delay >= 4 ms.
    #[inline]
    fn compute_timer_schedule(&self, requested_delay_ms: u64) -> (u32, u64) {
        let child_nesting = self.timer_nesting_level.saturating_add(1);
        let effective_delay = if child_nesting > HTML_TIMER_NESTING_THRESHOLD
            && requested_delay_ms < HTML_TIMER_MIN_NESTED_DELAY_MS
        {
            HTML_TIMER_MIN_NESTED_DELAY_MS
        } else {
            requested_delay_ms
        };
        (child_nesting, effective_delay)
    }

    /// Schedules a one-shot timer (`setTimeout`).
    ///
    /// Applies HTML Living Standard nested-timer clamping: if the resulting
    /// nesting level exceeds 5, delays under `4 ms` are clamped to `4 ms`.
    pub fn set_timeout<F>(&mut self, delay_ms: u64, callback: F) -> TimerId
    where
        F: FnOnce(&mut EventLoop) + 'static,
    {
        let (nesting_level, effective_delay) = self.compute_timer_schedule(delay_ms);
        let id = TimerId(self.next_timer_id);
        self.next_timer_id += 1;
        let fire_at_ms = self.now_ms.saturating_add(effective_delay);

        self.timer_schedule.insert((fire_at_ms, id));
        self.timers.insert(
            id,
            TimerEntry {
                fire_at_ms,
                interval_ms: None,
                nesting_level,
                action: TimerAction::Once(Box::new(callback)),
            },
        );
        id
    }

    /// Schedules a repeating timer (`setInterval`).
    ///
    /// Applies HTML Living Standard nested-timer clamping (`nesting_level > 5` -> `>= 4 ms`)
    /// on both initial scheduling and subsequent interval reschedules.
    pub fn set_interval<F>(&mut self, interval_ms: u64, callback: F) -> TimerId
    where
        F: FnMut(&mut EventLoop) + 'static,
    {
        let (nesting_level, effective_delay) = self.compute_timer_schedule(interval_ms);
        let id = TimerId(self.next_timer_id);
        self.next_timer_id += 1;
        let fire_at_ms = self.now_ms.saturating_add(effective_delay);

        self.timer_schedule.insert((fire_at_ms, id));
        self.timers.insert(
            id,
            TimerEntry {
                fire_at_ms,
                interval_ms: Some(interval_ms),
                nesting_level,
                action: TimerAction::Repeat(Box::new(callback)),
            },
        );
        id
    }

    /// Cancels a timer scheduled by `set_timeout` or `set_interval`.
    /// Returns `true` if the timer existed and was cancelled.
    pub fn clear_timeout(&mut self, id: TimerId) -> bool {
        if self.running_timer_id == Some(id) {
            if !self.running_timer_cancelled {
                self.running_timer_cancelled = true;
                return true;
            }
            return false;
        }
        if let Some(entry) = self.timers.remove(&id) {
            self.timer_schedule.remove(&(entry.fire_at_ms, id));
            true
        } else {
            false
        }
    }

    /// Cancels a repeating timer (shares the same ID space as [`Self::clear_timeout`]).
    #[inline]
    pub fn clear_interval(&mut self, id: TimerId) -> bool {
        self.clear_timeout(id)
    }

    /// Advances the monotonic virtual clock by `delta_ms`, firing all due timers
    /// in deterministic `(fire_at_ms, timer_id)` order.
    ///
    /// - Each due timer advances `now_ms` to its scheduled `fire_at_ms` before executing
    ///   so any child timers scheduled inside its callback are anchored accurately.
    /// - A full microtask checkpoint runs after every timer callback.
    /// - Repeating `setInterval` timers reschedule at `fire_at_ms + effective_interval`
    ///   (without cumulative drift) unless cancelled inside their own callback.
    pub fn advance_time_ms(&mut self, delta_ms: u64) -> AdvanceReport {
        let target_ms = self.now_ms.saturating_add(delta_ms);
        let mut report = AdvanceReport::default();

        loop {
            let next_due = match self.timer_schedule.iter().next().copied() {
                Some((fire_at, id)) if fire_at <= target_ms => (fire_at, id),
                _ => break,
            };

            if report.timers_fired >= self.max_timer_firings_per_advance {
                report.hit_timer_firing_limit = true;
                break;
            }

            let (fire_at, id) = next_due;
            self.timer_schedule.remove(&(fire_at, id));
            let Some(entry) = self.timers.remove(&id) else {
                continue;
            };

            // Advance monotonic clock to the exact scheduled firing timestamp.
            if fire_at > self.now_ms {
                self.now_ms = fire_at;
            }

            let prev_nesting = self.timer_nesting_level;
            let prev_running_id = self.running_timer_id;
            let prev_running_cancelled = self.running_timer_cancelled;

            self.timer_nesting_level = entry.nesting_level;
            self.running_timer_id = Some(id);
            self.running_timer_cancelled = false;

            match entry.action {
                TimerAction::Once(cb) => {
                    cb(self);
                }
                TimerAction::Repeat(mut cb) => {
                    cb(self);
                    if !self.running_timer_cancelled {
                        let next_nesting = entry.nesting_level.saturating_add(1);
                        let base_interval = entry.interval_ms.unwrap_or(0);
                        let effective_interval = if next_nesting > HTML_TIMER_NESTING_THRESHOLD
                            && base_interval < HTML_TIMER_MIN_NESTED_DELAY_MS
                        {
                            HTML_TIMER_MIN_NESTED_DELAY_MS
                        } else {
                            base_interval
                        };
                        // Anchor to `fire_at` to prevent drift accumulation across steps.
                        let next_fire_at = fire_at.saturating_add(effective_interval).max(self.now_ms);
                        self.timer_schedule.insert((next_fire_at, id));
                        self.timers.insert(
                            id,
                            TimerEntry {
                                fire_at_ms: next_fire_at,
                                interval_ms: Some(base_interval),
                                nesting_level: next_nesting,
                                action: TimerAction::Repeat(cb),
                            },
                        );
                    }
                }
                TimerAction::AbortTimeout(signal_id) => {
                    let delay = entry.interval_ms.unwrap_or(0);
                    self.abort_signal_internal(signal_id, AbortReason::timeout(delay));
                }
            }

            self.timer_nesting_level = prev_nesting;
            self.running_timer_id = prev_running_id;
            self.running_timer_cancelled = prev_running_cancelled;

            report.timers_fired += 1;
            self.stats.timers_fired += 1;

            let cp = self.perform_microtask_checkpoint();
            report.microtasks_drained += cp.drained;
            if cp.hit_limit {
                report.hit_microtask_limit = true;
            }
        }

        if target_ms > self.now_ms {
            self.now_ms = target_ms;
        }
        report.now_ms = self.now_ms;
        report
    }

    // -----------------------------------------------------------------------
    // AbortController & AbortSignal Registry
    // -----------------------------------------------------------------------

    /// Creates a new `AbortController` and its paired `AbortSignal`.
    pub fn create_abort_controller(&mut self) -> (AbortControllerId, AbortSignalId) {
        let controller_id = AbortControllerId(self.next_controller_id);
        self.next_controller_id += 1;
        let signal_id = self.alloc_signal(AbortSignalState::new());
        self.controllers.insert(controller_id, signal_id);
        (controller_id, signal_id)
    }

    fn alloc_signal(&mut self, state: AbortSignalState) -> AbortSignalId {
        let id = AbortSignalId(self.next_signal_id);
        self.next_signal_id += 1;
        self.signals.insert(id, state);
        id
    }

    /// Aborts the signal controlled by `controller_id` with an optional `reason`.
    /// Returns `true` if this call caused the abort transition.
    pub fn abort_controller(
        &mut self,
        controller_id: AbortControllerId,
        reason: Option<AbortReason>,
    ) -> bool {
        let Some(&signal_id) = self.controllers.get(&controller_id) else {
            return false;
        };
        self.abort_signal_internal(signal_id, reason.unwrap_or_else(AbortReason::default_abort))
    }

    /// `AbortSignal.abort(reason)`: creates an already-aborted signal.
    pub fn abort_signal_abort(&mut self, reason: Option<AbortReason>) -> AbortSignalId {
        let r = reason.unwrap_or_else(AbortReason::default_abort);
        self.alloc_signal(AbortSignalState::new_aborted(r))
    }

    /// `AbortSignal.timeout(ms)`: creates a signal that automatically aborts with
    /// [`AbortReason::TimeoutError`] after `delay_ms` milliseconds on the virtual clock.
    pub fn abort_signal_timeout(&mut self, delay_ms: u64) -> AbortSignalId {
        let signal_id = self.alloc_signal(AbortSignalState::new());
        let timer_id = TimerId(self.next_timer_id);
        self.next_timer_id += 1;
        let fire_at_ms = self.now_ms.saturating_add(delay_ms);

        self.timer_schedule.insert((fire_at_ms, timer_id));
        self.timers.insert(
            timer_id,
            TimerEntry {
                fire_at_ms,
                // Store requested delay for informative TimeoutError message.
                interval_ms: Some(delay_ms),
                nesting_level: 1,
                action: TimerAction::AbortTimeout(signal_id),
            },
        );
        if let Some(state) = self.signals.get_mut(&signal_id) {
            state.timeout_timer = Some(timer_id);
        }
        signal_id
    }

    /// `AbortSignal.any(signals)`: creates a composite signal that aborts as soon
    /// as any input signal aborts. If an input signal is already aborted, the returned
    /// signal is immediately aborted with the first already-aborted input's reason.
    pub fn abort_signal_any(&mut self, signals: &[AbortSignalId]) -> AbortSignalId {
        for &sid in signals {
            if let Some(state) = self.signals.get(&sid) {
                if state.aborted {
                    let reason = state
                        .reason
                        .clone()
                        .unwrap_or_else(AbortReason::default_abort);
                    return self.alloc_signal(AbortSignalState::new_aborted(reason));
                }
            }
        }

        let composite_id = self.alloc_signal(AbortSignalState::new());
        for &sid in signals {
            if let Some(state) = self.signals.get_mut(&sid) {
                if !state.dependents.contains(&composite_id) {
                    state.dependents.push(composite_id);
                }
            }
        }
        composite_id
    }

    /// Returns `true` if `signal_id` is aborted.
    pub fn signal_aborted(&self, signal_id: AbortSignalId) -> bool {
        self.signals.get(&signal_id).is_some_and(|s| s.aborted)
    }

    /// Returns the abort reason for `signal_id`, if aborted.
    pub fn signal_reason(&self, signal_id: AbortSignalId) -> Option<&AbortReason> {
        self.signals.get(&signal_id).and_then(|s| s.reason.as_ref())
    }

    /// Returns `Err(reason)` if `signal_id` is aborted, or `Ok(())` otherwise.
    pub fn signal_throw_if_aborted(&self, signal_id: AbortSignalId) -> Result<(), AbortReason> {
        if let Some(state) = self.signals.get(&signal_id) {
            if state.aborted {
                return Err(state
                    .reason
                    .clone()
                    .unwrap_or_else(AbortReason::default_abort));
            }
        }
        Ok(())
    }

    /// Registers a listener invoked synchronously if/when `signal_id` transitions to aborted.
    pub fn on_abort<F>(&mut self, signal_id: AbortSignalId, listener: F)
    where
        F: FnOnce(&AbortReason) + 'static,
    {
        if let Some(state) = self.signals.get_mut(&signal_id) {
            if !state.aborted {
                state.listeners.push(Box::new(listener));
            }
        }
    }

    /// Synchronously transitions `signal_id` to aborted, fires its listeners in
    /// registration order, and propagates the abort to all dependent composite signals.
    fn abort_signal_internal(&mut self, signal_id: AbortSignalId, reason: AbortReason) -> bool {
        let (listeners, dependents, timeout_timer) = {
            let Some(state) = self.signals.get_mut(&signal_id) else {
                return false;
            };
            if state.aborted {
                return false;
            }
            state.aborted = true;
            state.reason = Some(reason.clone());
            let listeners = core::mem::take(&mut state.listeners);
            let dependents = core::mem::take(&mut state.dependents);
            let timeout_timer = state.timeout_timer.take();
            (listeners, dependents, timeout_timer)
        };

        if let Some(tid) = timeout_timer {
            let _ = self.clear_timeout(tid);
        }

        for listener in listeners {
            listener(&reason);
        }

        // Propagate synchronously (breadth-first / registration order) to dependent `any` signals.
        for dep_id in dependents {
            self.abort_signal_internal(dep_id, reason.clone());
        }

        true
    }

    // -----------------------------------------------------------------------
    // Unhandled Promise Rejection Convenience Methods
    // -----------------------------------------------------------------------

    /// Records a rejected promise with no current handler.
    #[inline]
    pub fn track_promise_rejection(&mut self, promise_id: PromiseId, reason: impl Into<String>) {
        self.rejection_tracker.on_reject(promise_id, reason);
    }

    /// Records that a rejection handler was attached to `promise_id`.
    #[inline]
    pub fn mark_promise_rejection_handled(&mut self, promise_id: PromiseId) {
        self.rejection_tracker.on_handle(promise_id);
    }
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn push_u64_decimal(out: &mut String, mut value: u64) {
    if value == 0 {
        out.push('0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut len = 0usize;
    while value > 0 {
        buf[len] = b'0' + (value % 10) as u8;
        value /= 10;
        len += 1;
    }
    while len > 0 {
        len -= 1;
        out.push(buf[len] as char);
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Rc;
    use alloc::vec;
    use core::cell::RefCell;

    #[test]
    fn test_macrotask_to_microtask_checkpoint_ordering() {
        let mut el = EventLoop::new();
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

        let l1 = Rc::clone(&log);
        el.queue_task(TaskSource::DomManipulation, move |el| {
            l1.borrow_mut().push("macro1");
            let l1a = Rc::clone(&l1);
            el.queue_microtask(move |_| l1a.borrow_mut().push("micro1a"));
            let l1b = Rc::clone(&l1);
            el.queue_microtask(move |_| l1b.borrow_mut().push("micro1b"));
        });

        let l2 = Rc::clone(&log);
        el.queue_task(TaskSource::DomManipulation, move |el| {
            l2.borrow_mut().push("macro2");
            let l2a = Rc::clone(&l2);
            el.queue_microtask(move |_| l2a.borrow_mut().push("micro2a"));
        });

        let executed = el.run_until_idle(10);
        assert_eq!(executed, 2);
        assert_eq!(
            *log.borrow(),
            vec!["macro1", "micro1a", "micro1b", "macro2", "micro2a"]
        );
        assert_eq!(el.stats().macrotasks_executed, 2);
        assert_eq!(el.stats().microtasks_executed, 3);
    }

    #[test]
    fn test_reentrant_microtasks_drained_in_same_checkpoint() {
        let mut el = EventLoop::new();
        let log: Rc<RefCell<Vec<u32>>> = Rc::new(RefCell::new(Vec::new()));

        let l1 = Rc::clone(&log);
        el.queue_task(TaskSource::Networking, move |el| {
            l1.borrow_mut().push(1);
            let l2 = Rc::clone(&l1);
            el.queue_microtask(move |el| {
                l2.borrow_mut().push(2);
                let l3 = Rc::clone(&l2);
                el.queue_microtask(move |el| {
                    l3.borrow_mut().push(3);
                    let l4 = Rc::clone(&l3);
                    el.queue_microtask(move |_| {
                        l4.borrow_mut().push(4);
                    });
                });
            });
        });

        let l_next = Rc::clone(&log);
        el.queue_task(TaskSource::Networking, move |_| {
            l_next.borrow_mut().push(99);
        });

        let turn1 = el.run_next_task().expect("first turn");
        assert_eq!(turn1.microtasks.drained, 3);
        assert!(!turn1.microtasks.hit_limit);
        assert_eq!(*log.borrow(), vec![1, 2, 3, 4]);

        let turn2 = el.run_next_task().expect("second turn");
        assert_eq!(turn2.microtasks.drained, 0);
        assert_eq!(*log.borrow(), vec![1, 2, 3, 4, 99]);
    }

    #[test]
    fn test_runaway_microtask_cap_prevents_lockup() {
        fn enqueue_forever(el: &mut EventLoop, counter: Rc<RefCell<usize>>) {
            el.queue_microtask(move |el| {
                *counter.borrow_mut() += 1;
                enqueue_forever(el, counter);
            });
        }

        let mut el = EventLoop::new().with_max_microtasks_per_checkpoint(64);
        let counter = Rc::new(RefCell::new(0usize));
        enqueue_forever(&mut el, Rc::clone(&counter));

        let report = el.perform_microtask_checkpoint();
        assert_eq!(report.drained, 64);
        assert!(report.hit_limit);
        assert_eq!(report.remaining, 1);
        assert_eq!(*counter.borrow(), 64);
        assert_eq!(el.stats().microtask_limit_hits, 1);

        // Default constant is also verified to be > 0 and enforced.
        assert_eq!(MAX_MICROTASKS_PER_CHECKPOINT, 10_000);
    }

    #[test]
    fn test_priority_task_queues_and_starvation_prevention() {
        let mut el = EventLoop::new().with_starvation_limit(4);
        let order: Rc<RefCell<Vec<TaskSource>>> = Rc::new(RefCell::new(Vec::new()));

        // Flood UserInteraction with 10 tasks while Networking, Timer, and Idle wait.
        for _ in 0..10 {
            let o = Rc::clone(&order);
            el.queue_task(TaskSource::UserInteraction, move |_| {
                o.borrow_mut().push(TaskSource::UserInteraction);
            });
        }
        for src in [
            TaskSource::Idle,
            TaskSource::Timer,
            TaskSource::Networking,
            TaskSource::DomManipulation,
        ] {
            let o = Rc::clone(&order);
            el.queue_task(src, move |_| {
                o.borrow_mut().push(src);
            });
        }

        let ran = el.run_until_idle(32);
        assert_eq!(ran, 14);

        let seq = order.borrow();
        // UserInteraction runs first (highest base priority)
        assert_eq!(seq[0], TaskSource::UserInteraction);
        // None of DomManipulation, Networking, Timer, or Idle are starved until the end
        let dom_pos = seq.iter().position(|&s| s == TaskSource::DomManipulation).unwrap();
        let net_pos = seq.iter().position(|&s| s == TaskSource::Networking).unwrap();
        let timer_pos = seq.iter().position(|&s| s == TaskSource::Timer).unwrap();
        let idle_pos = seq.iter().position(|&s| s == TaskSource::Idle).unwrap();

        assert!(dom_pos < 10, "DomManipulation was starved: pos={}", dom_pos);
        assert!(net_pos < 10, "Networking was starved: pos={}", net_pos);
        assert!(timer_pos < 10, "Timer was starved: pos={}", timer_pos);
        assert!(idle_pos < 12, "Idle was starved: pos={}", idle_pos);
        assert!(el.stats().starvation_promotions > 0);
    }

    #[test]
    fn test_html_nested_timer_clamping_at_depth_gt_5() {
        fn schedule_chain(
            el: &mut EventLoop,
            remaining: u32,
            records: Rc<RefCell<Vec<(u32, u64)>>>,
        ) {
            if remaining == 0 {
                return;
            }
            el.set_timeout(0, move |el| {
                records.borrow_mut().push((el.timer_nesting_level(), el.now_ms()));
                schedule_chain(el, remaining - 1, records);
            });
        }

        let mut el = EventLoop::new();
        let records: Rc<RefCell<Vec<(u32, u64)>>> = Rc::new(RefCell::new(Vec::new()));
        schedule_chain(&mut el, 8, Rc::clone(&records));

        // Advance 20ms: depths 1..=5 fire at t=0ms; depth 6 clamps to +4ms (t=4),
        // depth 7 to +4ms (t=8), depth 8 to +4ms (t=12).
        let report = el.advance_time_ms(20);
        assert_eq!(report.timers_fired, 8);
        assert_eq!(
            *records.borrow(),
            vec![
                (1, 0),
                (2, 0),
                (3, 0),
                (4, 0),
                (5, 0),
                (6, 4),
                (7, 8),
                (8, 12),
            ]
        );
        assert_eq!(el.timer_nesting_level(), 0);
    }

    #[test]
    fn test_timer_deterministic_fire_order_and_clear_timeout() {
        let mut el = EventLoop::new();
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

        let l1 = Rc::clone(&log);
        el.set_timeout(10, move |_| l1.borrow_mut().push("t10_first"));
        let l2 = Rc::clone(&log);
        let cancelled = el.set_timeout(10, move |_| l2.borrow_mut().push("t10_cancelled"));
        let l3 = Rc::clone(&log);
        el.set_timeout(10, move |_| l3.borrow_mut().push("t10_third"));
        let l4 = Rc::clone(&log);
        el.set_timeout(5, move |_| l4.borrow_mut().push("t5_earliest"));

        assert!(el.clear_timeout(cancelled));
        assert!(!el.clear_timeout(cancelled)); // idempotent

        let report = el.advance_time_ms(10);
        assert_eq!(report.timers_fired, 3);
        assert_eq!(*log.borrow(), vec!["t5_earliest", "t10_first", "t10_third"]);
    }

    #[test]
    fn test_set_interval_repeat_no_drift_and_clear_interval() {
        let mut el = EventLoop::new();
        let timestamps: Rc<RefCell<Vec<u64>>> = Rc::new(RefCell::new(Vec::new()));
        let interval_id_slot: Rc<RefCell<Option<TimerId>>> = Rc::new(RefCell::new(None));

        let ts = Rc::clone(&timestamps);
        let id_slot = Rc::clone(&interval_id_slot);
        let id = el.set_interval(10, move |el| {
            let mut list = ts.borrow_mut();
            list.push(el.now_ms());
            if list.len() == 3 {
                if let Some(tid) = *id_slot.borrow() {
                    assert!(el.clear_interval(tid));
                }
            }
        });
        *interval_id_slot.borrow_mut() = Some(id);

        // Advance in uneven chunks to verify zero drift: 12 + 13 + 25 = 50ms.
        let r1 = el.advance_time_ms(12);
        assert_eq!(r1.timers_fired, 1);
        let r2 = el.advance_time_ms(13);
        assert_eq!(r2.timers_fired, 1);
        let r3 = el.advance_time_ms(25);
        assert_eq!(r3.timers_fired, 1); // fires at 30ms and self-clears

        assert_eq!(*timestamps.borrow(), vec![10, 20, 30]);
        assert_eq!(el.active_timer_count(), 0);

        // Further time advance fires nothing.
        let r4 = el.advance_time_ms(100);
        assert_eq!(r4.timers_fired, 0);
    }

    #[test]
    fn test_zero_ms_set_interval_clamps_after_nesting_5() {
        let mut el = EventLoop::new();
        let times: Rc<RefCell<Vec<u64>>> = Rc::new(RefCell::new(Vec::new()));

        let t = Rc::clone(&times);
        let id = el.set_interval(0, move |el| {
            t.borrow_mut().push(el.now_ms());
        });

        let report = el.advance_time_ms(10);
        assert!(!report.hit_timer_firing_limit);
        // Nesting 1..=5 fire at 0ms; nesting 6 clamps to 4ms, nesting 7 clamps to 8ms.
        assert_eq!(*times.borrow(), vec![0, 0, 0, 0, 0, 4, 8]);
        assert!(el.clear_interval(id));
    }

    #[test]
    fn test_abort_controller_signal_propagation_and_idempotence() {
        let mut el = EventLoop::new();
        let controller = AbortController::new(&mut el);
        let signal = controller.signal();

        assert!(!signal.aborted(&el));
        assert!(signal.throw_if_aborted(&el).is_ok());

        let observed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let o1 = Rc::clone(&observed);
        signal.on_abort(&mut el, move |reason| {
            o1.borrow_mut().push(alloc::format!("L1:{}", reason.message()));
        });
        let o2 = Rc::clone(&observed);
        signal.on_abort(&mut el, move |reason| {
            o2.borrow_mut().push(alloc::format!("L2:{}", reason.message()));
        });

        assert!(controller.abort(&mut el, Some(AbortReason::custom("user cancelled"))));
        // Second abort is a no-op and preserves the original reason.
        assert!(!controller.abort(&mut el, Some(AbortReason::custom("ignored"))));

        assert!(signal.aborted(&el));
        assert_eq!(
            signal.reason(&el),
            Some(&AbortReason::Custom("user cancelled".to_string()))
        );
        assert_eq!(
            signal.throw_if_aborted(&el),
            Err(AbortReason::Custom("user cancelled".to_string()))
        );
        assert_eq!(
            *observed.borrow(),
            vec!["L1:user cancelled", "L2:user cancelled"]
        );
    }

    #[test]
    fn test_abort_signal_timeout_fires_on_clock_advance() {
        let mut el = EventLoop::new();
        let timeout_sig = AbortSignal::timeout(&mut el, 50);

        let fired: Rc<RefCell<Option<AbortReason>>> = Rc::new(RefCell::new(None));
        let f = Rc::clone(&fired);
        timeout_sig.on_abort(&mut el, move |reason| {
            *f.borrow_mut() = Some(reason.clone());
        });

        el.advance_time_ms(49);
        assert!(!timeout_sig.aborted(&el));
        assert!(fired.borrow().is_none());

        el.advance_time_ms(1);
        assert!(timeout_sig.aborted(&el));
        assert_eq!(
            timeout_sig.reason(&el),
            Some(&AbortReason::TimeoutError(
                "signal timed out after 50 ms".to_string()
            ))
        );
        assert_eq!(
            *fired.borrow(),
            Some(AbortReason::TimeoutError(
                "signal timed out after 50 ms".to_string()
            ))
        );
    }

    #[test]
    fn test_abort_signal_any_composes_live_and_preaborted_signals() {
        let mut el = EventLoop::new();
        let c1 = AbortController::new(&mut el);
        let c2 = AbortController::new(&mut el);
        let timeout_sig = AbortSignal::timeout(&mut el, 100);

        let combined = AbortSignal::any(&mut el, &[c1.signal(), c2.signal(), timeout_sig]);
        assert!(!combined.aborted(&el));

        let listener_hits = Rc::new(RefCell::new(0u32));
        let hits = Rc::clone(&listener_hits);
        combined.on_abort(&mut el, move |_| {
            *hits.borrow_mut() += 1;
        });

        // Aborting c2 immediately propagates to combined.
        assert!(c2.abort(&mut el, Some(AbortReason::custom("c2 failed"))));
        assert!(combined.aborted(&el));
        assert_eq!(
            combined.reason(&el),
            Some(&AbortReason::Custom("c2 failed".to_string()))
        );
        assert_eq!(*listener_hits.borrow(), 1);

        // Subsequent abort of c1 or timeout does NOT re-fire or overwrite reason.
        assert!(c1.abort(&mut el, Some(AbortReason::custom("c1 later"))));
        el.advance_time_ms(200);
        assert_eq!(
            combined.reason(&el),
            Some(&AbortReason::Custom("c2 failed".to_string()))
        );
        assert_eq!(*listener_hits.borrow(), 1);

        // Pre-aborted input signal: AbortSignal::any returns immediately aborted
        // with the first already-aborted signal's reason.
        let pre1 = AbortSignal::abort(&mut el, Some(AbortReason::custom("first pre")));
        let pre2 = AbortSignal::abort(&mut el, Some(AbortReason::custom("second pre")));
        let immediate = AbortSignal::any(&mut el, &[pre1, pre2]);
        assert!(immediate.aborted(&el));
        assert_eq!(
            immediate.reason(&el),
            Some(&AbortReason::Custom("first pre".to_string()))
        );
    }

    #[test]
    fn test_rejection_tracker_unhandled_then_late_handled_lifecycle() {
        let mut el = EventLoop::new();
        let p_unhandled = PromiseId(1);
        let p_caught_early = PromiseId(2);

        el.queue_task(TaskSource::Networking, move |el| {
            // p_unhandled is rejected and NOT caught before the checkpoint.
            el.track_promise_rejection(p_unhandled, "NetworkError: 503");

            // p_caught_early is rejected, then caught in a microtask before checkpoint ends.
            el.track_promise_rejection(p_caught_early, "TransientError");
            el.queue_microtask(move |el| {
                el.mark_promise_rejection_handled(p_caught_early);
            });
        });

        let turn = el.run_next_task().expect("task ran");
        assert_eq!(turn.microtasks.unhandled_rejections_reported, 1);
        assert!(el.rejection_tracker().is_reported_unhandled(p_unhandled));
        assert!(!el.rejection_tracker().is_reported_unhandled(p_caught_early));
        assert_eq!(
            el.rejection_tracker().events(),
            &[RejectionEvent::UnhandledRejection {
                promise_id: p_unhandled,
                reason: "NetworkError: 503".to_string(),
            }]
        );

        // Later turn attaches a .catch() handler -> emits RejectionHandled.
        el.mark_promise_rejection_handled(p_unhandled);
        assert!(!el.rejection_tracker().is_reported_unhandled(p_unhandled));
        assert_eq!(el.rejection_tracker().reported_unhandled_count(), 0);
        assert_eq!(
            el.rejection_tracker_mut().drain_events(),
            vec![
                RejectionEvent::UnhandledRejection {
                    promise_id: p_unhandled,
                    reason: "NetworkError: 503".to_string(),
                },
                RejectionEvent::RejectionHandled {
                    promise_id: p_unhandled,
                },
            ]
        );
    }

    #[test]
    fn test_rejection_tracker_multiple_promises_fifo_order() {
        let mut el = EventLoop::new();
        el.track_promise_rejection(PromiseId(10), "err-10");
        el.track_promise_rejection(PromiseId(20), "err-20");
        el.track_promise_rejection(PromiseId(30), "err-30");

        let report = el.perform_microtask_checkpoint();
        assert_eq!(report.unhandled_rejections_reported, 3);
        assert_eq!(
            el.rejection_tracker_mut().drain_events(),
            vec![
                RejectionEvent::UnhandledRejection {
                    promise_id: PromiseId(10),
                    reason: "err-10".to_string(),
                },
                RejectionEvent::UnhandledRejection {
                    promise_id: PromiseId(20),
                    reason: "err-20".to_string(),
                },
                RejectionEvent::UnhandledRejection {
                    promise_id: PromiseId(30),
                    reason: "err-30".to_string(),
                },
            ]
        );
        assert!(el.rejection_tracker().events().is_empty());
    }
}
