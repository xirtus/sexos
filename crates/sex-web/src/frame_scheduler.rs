// SPDX-License-Identifier: GPL-3.0-only
//! High-refresh (`60..=360 Hz`) browser frame scheduler (`#![no_std]` + `alloc`).
//!
//! Coordinates the per-frame browser pipeline in strict phase order:
//! `Input` -> `TimersAndMicrotasks` -> `AnimationFrames` (`rAF`) ->
//! `StyleLayoutPaint` -> `Idle` (`requestIdleCallback`).
//!
//! Features:
//! - Integer microsecond frame-budget allocation across `60..=360 Hz` displays
//!   (e.g. `16_666 us` at 60 Hz, `8_333 us` at 120 Hz, `4_166 us` at 240 Hz, `2_777 us` at 360 Hz).
//! - `requestAnimationFrame` callback coalescing by key, snapshot-at-frame-start
//!   semantics (callbacks queued during rAF run next frame), and cancellation.
//! - Cooperative `requestIdleCallback` dispatch with remaining-time [`IdleDeadline`]
//!   and optional timeout expiration.
//! - Input-priority preemption that yields idle/background work immediately when
//!   pointer, wheel, touch, or keyboard input arrives.
//! - Jank and dropped-frame telemetry ([`FrameTelemetry`], [`FrameReport`]).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Minimum supported display refresh rate (60 Hz).
pub const MIN_REFRESH_HZ: u16 = 60;

/// Maximum supported display refresh rate (360 Hz).
pub const MAX_REFRESH_HZ: u16 = 360;

/// Default Kaleidoscope target refresh rate (240 Hz).
pub const DEFAULT_REFRESH_HZ: u16 = 240;

/// Unique handle returned by [`FrameScheduler::request_animation_frame`].
pub type RafId = u64;

/// Unique handle returned by [`FrameScheduler::request_idle_callback`].
pub type IdleCallbackId = u64;

/// Pipeline phases executed within each vsync frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FramePhase {
    /// Highest-priority user input dispatch (pointer, wheel, touch, keyboard).
    Input,
    /// Pending timers (`setTimeout`/`setInterval`) and JS microtasks.
    TimersAndMicrotasks,
    /// Coalesced `requestAnimationFrame` callbacks.
    AnimationFrames,
    /// CSS style recalculation, layout, and paint/compositing.
    StyleLayoutPaint,
    /// Best-effort `requestIdleCallback` background work using remaining frame slack.
    Idle,
}

/// Percentage weights (summing to 100) used to partition a frame period across phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseBudgetWeights {
    pub input_pct: u8,
    pub timers_microtasks_pct: u8,
    pub raf_pct: u8,
    pub style_layout_paint_pct: u8,
    pub idle_reserve_pct: u8,
}

impl Default for PhaseBudgetWeights {
    fn default() -> Self {
        Self {
            input_pct: 15,
            timers_microtasks_pct: 15,
            raf_pct: 20,
            style_layout_paint_pct: 35,
            idle_reserve_pct: 15,
        }
    }
}

impl PhaseBudgetWeights {
    /// Computes per-phase microsecond budgets for `frame_period_us`.
    ///
    /// Any integer rounding remainder is assigned to `idle_reserve_us` so the
    /// sum of all phase budgets equals `frame_period_us` exactly.
    pub const fn allocate(&self, frame_period_us: u64) -> PhaseBudgets {
        let total_w = self.input_pct as u64
            + self.timers_microtasks_pct as u64
            + self.raf_pct as u64
            + self.style_layout_paint_pct as u64
            + self.idle_reserve_pct as u64;
        if total_w == 0 {
            return PhaseBudgets {
                frame_period_us,
                input_us: 0,
                timers_microtasks_us: 0,
                raf_us: 0,
                style_layout_paint_us: 0,
                idle_reserve_us: frame_period_us,
            };
        }
        let input_us = frame_period_us * self.input_pct as u64 / total_w;
        let timers_microtasks_us = frame_period_us * self.timers_microtasks_pct as u64 / total_w;
        let raf_us = frame_period_us * self.raf_pct as u64 / total_w;
        let style_layout_paint_us = frame_period_us * self.style_layout_paint_pct as u64 / total_w;
        let used = input_us + timers_microtasks_us + raf_us + style_layout_paint_us;
        let idle_reserve_us = frame_period_us.saturating_sub(used);
        PhaseBudgets {
            frame_period_us,
            input_us,
            timers_microtasks_us,
            raf_us,
            style_layout_paint_us,
            idle_reserve_us,
        }
    }
}

/// Allocated per-phase microsecond budgets for a single frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhaseBudgets {
    pub frame_period_us: u64,
    pub input_us: u64,
    pub timers_microtasks_us: u64,
    pub raf_us: u64,
    pub style_layout_paint_us: u64,
    pub idle_reserve_us: u64,
}

impl PhaseBudgets {
    /// Returns the soft target budget for `phase` in microseconds.
    #[inline]
    pub const fn for_phase(&self, phase: FramePhase) -> u64 {
        match phase {
            FramePhase::Input => self.input_us,
            FramePhase::TimersAndMicrotasks => self.timers_microtasks_us,
            FramePhase::AnimationFrames => self.raf_us,
            FramePhase::StyleLayoutPaint => self.style_layout_paint_us,
            FramePhase::Idle => self.idle_reserve_us,
        }
    }

    /// Returns the cumulative soft deadline offset from `frame_start_us` for `phase`.
    #[inline]
    pub const fn cumulative_offset_us(&self, phase: FramePhase) -> u64 {
        match phase {
            FramePhase::Input => self.input_us,
            FramePhase::TimersAndMicrotasks => self.input_us + self.timers_microtasks_us,
            FramePhase::AnimationFrames => self.input_us + self.timers_microtasks_us + self.raf_us,
            FramePhase::StyleLayoutPaint => {
                self.input_us + self.timers_microtasks_us + self.raf_us + self.style_layout_paint_us
            }
            FramePhase::Idle => self.frame_period_us,
        }
    }
}

/// Actual microseconds spent in each phase of a completed frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseTimings {
    pub input_us: u64,
    pub timers_microtasks_us: u64,
    pub raf_us: u64,
    pub style_layout_paint_us: u64,
    pub idle_us: u64,
}

impl PhaseTimings {
    /// Sum of recorded phase durations in microseconds.
    #[inline]
    pub const fn total_recorded_us(&self) -> u64 {
        self.input_us
            .saturating_add(self.timers_microtasks_us)
            .saturating_add(self.raf_us)
            .saturating_add(self.style_layout_paint_us)
            .saturating_add(self.idle_us)
    }
}

/// Category of user input event eligible for priority preemption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEventKind {
    PointerMove,
    PointerDown,
    PointerUp,
    Wheel,
    KeyDown,
    KeyUp,
    Touch,
}

/// Queued high-priority input event waiting to be dispatched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PendingInput {
    pub seq: u64,
    pub kind: InputEventKind,
    pub timestamp_us: u64,
}

/// Scheduled `requestAnimationFrame` callback descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RafCallback {
    pub id: RafId,
    /// Caller-defined callback identifier / payload tag.
    pub tag: u64,
    /// Optional coalescing key; duplicate registrations with the same key in
    /// the same frame coalesce into a single invocation.
    pub coalesce_key: Option<u64>,
    pub scheduled_at_us: u64,
}

/// Scheduled `requestIdleCallback` descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleCallback {
    pub id: IdleCallbackId,
    /// Caller-defined callback identifier / payload tag.
    pub tag: u64,
    pub scheduled_at_us: u64,
    /// Optional hard timeout timestamp (microseconds) after which the callback
    /// runs with `did_timeout = true` even when no idle slack remains.
    pub timeout_at_us: Option<u64>,
}

/// Remaining-time deadline handed to a `requestIdleCallback` task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdleDeadline {
    pub deadline_us: u64,
    pub did_timeout: bool,
    pub preempted: bool,
}

impl IdleDeadline {
    /// Microseconds remaining before the current frame deadline.
    ///
    /// Returns `0` immediately if preempted by high-priority input or once
    /// `now_us >= deadline_us`.
    #[inline]
    pub const fn time_remaining_us(&self, now_us: u64) -> u64 {
        if self.preempted {
            0
        } else {
            self.deadline_us.saturating_sub(now_us)
        }
    }

    /// Returns `true` when no idle time remains or input preemption occurred.
    #[inline]
    pub const fn is_exhausted(&self, now_us: u64) -> bool {
        self.time_remaining_us(now_us) == 0
    }
}

/// Result of running the `Idle` phase via [`FrameScheduler::run_idle_phase`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleDispatchOutcome {
    /// `(id, tag, did_timeout)` for each idle callback executed.
    pub executed: Vec<(IdleCallbackId, u64, bool)>,
    /// `true` if execution yielded early because user input arrived.
    pub preempted_by_input: bool,
    /// `true` if the frame deadline was reached with idle work still queued.
    pub deadline_exhausted: bool,
    /// Microseconds remaining in the frame after the idle phase finished.
    pub remaining_us: u64,
}

/// Per-frame execution summary returned by [`FrameScheduler::end_frame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameReport {
    pub frame_id: u64,
    pub refresh_hz: u16,
    pub frame_start_us: u64,
    pub frame_deadline_us: u64,
    pub budget_us: u64,
    pub elapsed_us: u64,
    pub janky: bool,
    pub dropped_frames: u64,
    pub phase_timings: PhaseTimings,
    pub preempted_by_input: bool,
    pub input_count: u32,
    pub raf_count: u32,
    pub idle_count: u32,
}

/// Cumulative frame-scheduler telemetry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameTelemetry {
    pub frames_started: u64,
    pub frames_completed: u64,
    pub frames_on_time: u64,
    pub janky_frames: u64,
    pub dropped_frames: u64,
    pub worst_frame_us: u64,
    pub total_frame_time_us: u64,
    pub raf_scheduled: u64,
    pub raf_coalesced: u64,
    pub raf_cancelled: u64,
    pub raf_executed: u64,
    pub idle_scheduled: u64,
    pub idle_executed: u64,
    pub idle_timed_out: u64,
    pub idle_cancelled: u64,
    pub input_events_processed: u64,
    pub input_preemptions: u64,
    pub max_input_latency_us: u64,
}

impl FrameTelemetry {
    /// Average completed frame duration in microseconds (`0` if no frames completed).
    #[inline]
    pub const fn avg_frame_us(&self) -> u64 {
        if self.frames_completed == 0 {
            0
        } else {
            self.total_frame_time_us / self.frames_completed
        }
    }

    /// Jank rate in per-mille (`0..=1000`, integer arithmetic).
    #[inline]
    pub const fn jank_rate_permille(&self) -> u32 {
        if self.frames_completed == 0 {
            0
        } else {
            ((self.janky_frames.saturating_mul(1_000)) / self.frames_completed) as u32
        }
    }
}

/// Computes the integer microsecond period for a refresh rate clamped to `60..=360 Hz`.
#[inline]
pub const fn frame_period_us_for_hz(refresh_hz: u16) -> u64 {
    let clamped = clamp_refresh_hz(refresh_hz);
    1_000_000 / clamped as u64
}

/// Clamps a refresh rate to [`MIN_REFRESH_HZ`]`..=`[`MAX_REFRESH_HZ`].
#[inline]
pub const fn clamp_refresh_hz(refresh_hz: u16) -> u16 {
    if refresh_hz < MIN_REFRESH_HZ {
        MIN_REFRESH_HZ
    } else if refresh_hz > MAX_REFRESH_HZ {
        MAX_REFRESH_HZ
    } else {
        refresh_hz
    }
}

#[derive(Clone, Copy, Debug)]
struct ActiveFrame {
    frame_id: u64,
    start_us: u64,
    deadline_us: u64,
    phase: FramePhase,
    timings: PhaseTimings,
    preempted_by_input: bool,
    input_count: u32,
    raf_count: u32,
    idle_count: u32,
}

/// High-refresh (`60..=360 Hz`) browser frame scheduler.
#[derive(Clone, Debug)]
pub struct FrameScheduler {
    refresh_hz: u16,
    weights: PhaseBudgetWeights,
    budgets: PhaseBudgets,
    next_frame_id: u64,
    next_raf_id: RafId,
    next_idle_id: IdleCallbackId,
    next_input_seq: u64,
    active_frame: Option<ActiveFrame>,
    pending_inputs: VecDeque<PendingInput>,
    pending_rafs: Vec<RafCallback>,
    pending_idles: VecDeque<IdleCallback>,
    telemetry: FrameTelemetry,
}

impl Default for FrameScheduler {
    fn default() -> Self {
        Self::new(DEFAULT_REFRESH_HZ)
    }
}

impl FrameScheduler {
    /// Creates a new scheduler targeting `refresh_hz` (clamped to `60..=360 Hz`).
    pub fn new(refresh_hz: u16) -> Self {
        Self::with_weights(refresh_hz, PhaseBudgetWeights::default())
    }

    /// Creates a new scheduler with custom [`PhaseBudgetWeights`].
    pub fn with_weights(refresh_hz: u16, weights: PhaseBudgetWeights) -> Self {
        let clamped = clamp_refresh_hz(refresh_hz);
        let period = frame_period_us_for_hz(clamped);
        let budgets = weights.allocate(period);
        Self {
            refresh_hz: clamped,
            weights,
            budgets,
            next_frame_id: 1,
            next_raf_id: 1,
            next_idle_id: 1,
            next_input_seq: 1,
            active_frame: None,
            pending_inputs: VecDeque::new(),
            pending_rafs: Vec::new(),
            pending_idles: VecDeque::new(),
            telemetry: FrameTelemetry::default(),
        }
    }

    /// Returns the active display refresh rate in Hz (`60..=360`).
    #[inline]
    pub const fn refresh_hz(&self) -> u16 {
        self.refresh_hz
    }

    /// Updates the display refresh rate (clamped to `60..=360 Hz`) and recomputes
    /// per-phase frame budgets. Returns the clamped refresh rate.
    pub fn set_refresh_hz(&mut self, refresh_hz: u16) -> u16 {
        let clamped = clamp_refresh_hz(refresh_hz);
        self.refresh_hz = clamped;
        let period = frame_period_us_for_hz(clamped);
        self.budgets = self.weights.allocate(period);
        clamped
    }

    /// Returns the nominal frame period in microseconds (`1_000_000 / refresh_hz`).
    #[inline]
    pub const fn frame_period_us(&self) -> u64 {
        self.budgets.frame_period_us
    }

    /// Returns the current per-phase budget allocation.
    #[inline]
    pub const fn phase_budgets(&self) -> PhaseBudgets {
        self.budgets
    }

    /// Returns the active pipeline phase, or `None` between frames.
    #[inline]
    pub fn current_phase(&self) -> Option<FramePhase> {
        self.active_frame.map(|f| f.phase)
    }

    /// Returns cumulative frame-scheduler telemetry.
    #[inline]
    pub const fn telemetry(&self) -> FrameTelemetry {
        self.telemetry
    }

    /// Returns the number of queued `requestAnimationFrame` callbacks.
    #[inline]
    pub fn pending_raf_count(&self) -> usize {
        self.pending_rafs.len()
    }

    /// Returns the number of queued `requestIdleCallback` tasks.
    #[inline]
    pub fn pending_idle_count(&self) -> usize {
        self.pending_idles.len()
    }

    /// Returns the number of queued high-priority input events.
    #[inline]
    pub fn pending_input_count(&self) -> usize {
        self.pending_inputs.len()
    }

    /// Returns `true` when high-priority user input is waiting and background or
    /// idle tasks must yield immediately.
    #[inline]
    pub fn should_yield_for_input(&self) -> bool {
        !self.pending_inputs.is_empty()
    }

    /// Enqueues a high-priority user input event.
    ///
    /// If the scheduler is currently executing the [`FramePhase::Idle`] phase,
    /// the active frame is immediately flagged as preempted by input.
    pub fn enqueue_input(&mut self, kind: InputEventKind, timestamp_us: u64) -> u64 {
        let seq = self.next_input_seq;
        self.next_input_seq = self.next_input_seq.wrapping_add(1);
        self.pending_inputs.push_back(PendingInput {
            seq,
            kind,
            timestamp_us,
        });
        if let Some(frame) = &mut self.active_frame {
            if frame.phase == FramePhase::Idle && !frame.preempted_by_input {
                frame.preempted_by_input = true;
                self.telemetry.input_preemptions += 1;
            }
        }
        seq
    }

    /// Schedules a `requestAnimationFrame` callback without coalescing.
    pub fn request_animation_frame(&mut self, tag: u64, now_us: u64) -> RafId {
        let id = self.next_raf_id;
        self.next_raf_id = self.next_raf_id.wrapping_add(1);
        self.pending_rafs.push(RafCallback {
            id,
            tag,
            coalesce_key: None,
            scheduled_at_us: now_us,
        });
        self.telemetry.raf_scheduled += 1;
        id
    }

    /// Schedules a `requestAnimationFrame` callback with a `coalesce_key`.
    ///
    /// If another pending rAF callback already carries the same `coalesce_key`,
    /// its `tag` and `scheduled_at_us` are updated in place and the existing
    /// [`RafId`] is returned so only one invocation occurs for that key.
    pub fn request_animation_frame_coalesced(
        &mut self,
        tag: u64,
        coalesce_key: u64,
        now_us: u64,
    ) -> RafId {
        if let Some(existing) = self
            .pending_rafs
            .iter_mut()
            .find(|cb| cb.coalesce_key == Some(coalesce_key))
        {
            existing.tag = tag;
            existing.scheduled_at_us = now_us;
            self.telemetry.raf_coalesced += 1;
            return existing.id;
        }
        let id = self.next_raf_id;
        self.next_raf_id = self.next_raf_id.wrapping_add(1);
        self.pending_rafs.push(RafCallback {
            id,
            tag,
            coalesce_key: Some(coalesce_key),
            scheduled_at_us: now_us,
        });
        self.telemetry.raf_scheduled += 1;
        id
    }

    /// Cancels a pending `requestAnimationFrame` callback by [`RafId`].
    pub fn cancel_animation_frame(&mut self, id: RafId) -> bool {
        if let Some(pos) = self.pending_rafs.iter().position(|cb| cb.id == id) {
            self.pending_rafs.remove(pos);
            self.telemetry.raf_cancelled += 1;
            true
        } else {
            false
        }
    }

    /// Schedules a `requestIdleCallback` task with an optional `timeout_ms`.
    pub fn request_idle_callback(
        &mut self,
        tag: u64,
        timeout_ms: Option<u64>,
        now_us: u64,
    ) -> IdleCallbackId {
        let id = self.next_idle_id;
        self.next_idle_id = self.next_idle_id.wrapping_add(1);
        let timeout_at_us = timeout_ms.map(|ms| now_us.saturating_add(ms.saturating_mul(1_000)));
        self.pending_idles.push_back(IdleCallback {
            id,
            tag,
            scheduled_at_us: now_us,
            timeout_at_us,
        });
        self.telemetry.idle_scheduled += 1;
        id
    }

    /// Cancels a pending `requestIdleCallback` task by [`IdleCallbackId`].
    pub fn cancel_idle_callback(&mut self, id: IdleCallbackId) -> bool {
        if let Some(pos) = self.pending_idles.iter().position(|cb| cb.id == id) {
            self.pending_idles.remove(pos);
            self.telemetry.idle_cancelled += 1;
            true
        } else {
            false
        }
    }

    /// Begins a new vsync frame at `now_us`, entering [`FramePhase::Input`].
    ///
    /// Returns the monotonic `frame_id`.
    pub fn begin_frame(&mut self, now_us: u64) -> u64 {
        let frame_id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        self.active_frame = Some(ActiveFrame {
            frame_id,
            start_us: now_us,
            deadline_us: now_us.saturating_add(self.budgets.frame_period_us),
            phase: FramePhase::Input,
            timings: PhaseTimings::default(),
            preempted_by_input: false,
            input_count: 0,
            raf_count: 0,
            idle_count: 0,
        });
        self.telemetry.frames_started += 1;
        frame_id
    }

    /// Returns the soft deadline timestamp (microseconds) for `phase` in the
    /// active frame, or `None` if no frame is active.
    pub fn phase_deadline_us(&self, phase: FramePhase) -> Option<u64> {
        let frame = self.active_frame?;
        Some(
            frame
                .start_us
                .saturating_add(self.budgets.cumulative_offset_us(phase))
                .min(frame.deadline_us),
        )
    }

    /// Returns the hard deadline timestamp (microseconds) of the active frame.
    pub fn frame_deadline_us(&self) -> Option<u64> {
        self.active_frame.map(|f| f.deadline_us)
    }

    /// Returns remaining microseconds before the active frame's hard deadline.
    pub fn remaining_frame_us(&self, now_us: u64) -> u64 {
        match self.active_frame {
            Some(frame) => frame.deadline_us.saturating_sub(now_us),
            None => 0,
        }
    }

    /// Phase 1: Drains all pending high-priority input events, updates input
    /// latency telemetry, and advances to [`FramePhase::TimersAndMicrotasks`].
    pub fn run_input_phase(&mut self, now_us: u64, duration_us: u64) -> Vec<PendingInput> {
        let mut drained = Vec::with_capacity(self.pending_inputs.len());
        while let Some(ev) = self.pending_inputs.pop_front() {
            let latency = now_us.saturating_sub(ev.timestamp_us);
            if latency > self.telemetry.max_input_latency_us {
                self.telemetry.max_input_latency_us = latency;
            }
            self.telemetry.input_events_processed += 1;
            drained.push(ev);
        }
        if let Some(frame) = &mut self.active_frame {
            frame.timings.input_us = frame.timings.input_us.saturating_add(duration_us);
            frame.input_count = frame.input_count.saturating_add(drained.len() as u32);
            frame.phase = FramePhase::TimersAndMicrotasks;
        }
        drained
    }

    /// Phase 2: Records timer/microtask execution duration and advances to
    /// [`FramePhase::AnimationFrames`].
    pub fn record_timers_and_microtasks(&mut self, duration_us: u64) {
        if let Some(frame) = &mut self.active_frame {
            frame.timings.timers_microtasks_us = frame
                .timings
                .timers_microtasks_us
                .saturating_add(duration_us);
            frame.phase = FramePhase::AnimationFrames;
        }
    }

    /// Phase 3 (manual step): Snapshots and drains the current frame's pending
    /// `requestAnimationFrame` queue so callbacks registered during execution
    /// are deferred to the next frame.
    pub fn take_animation_frames(&mut self) -> Vec<RafCallback> {
        core::mem::take(&mut self.pending_rafs)
    }

    /// Phase 3 (manual step): Records executed rAF count and duration, advancing
    /// to [`FramePhase::StyleLayoutPaint`].
    pub fn finish_animation_frames(&mut self, executed_count: u32, duration_us: u64) {
        self.telemetry.raf_executed += executed_count as u64;
        if let Some(frame) = &mut self.active_frame {
            frame.timings.raf_us = frame.timings.raf_us.saturating_add(duration_us);
            frame.raf_count = frame.raf_count.saturating_add(executed_count);
            frame.phase = FramePhase::StyleLayoutPaint;
        }
    }

    /// Phase 3 (convenience): Snapshots pending `rAF` callbacks, invokes `execute`
    /// for each (returning microseconds spent), and advances to [`FramePhase::StyleLayoutPaint`].
    pub fn run_animation_frames(
        &mut self,
        mut execute: impl FnMut(&RafCallback) -> u64,
    ) -> Vec<RafId> {
        let batch = self.take_animation_frames();
        let mut ran = Vec::with_capacity(batch.len());
        let mut total_us = 0u64;
        for cb in &batch {
            total_us = total_us.saturating_add(execute(cb));
            ran.push(cb.id);
        }
        self.finish_animation_frames(ran.len() as u32, total_us);
        ran
    }

    /// Phase 4: Records Style/Layout/Paint duration and advances to [`FramePhase::Idle`].
    pub fn record_style_layout_paint(&mut self, duration_us: u64) {
        if let Some(frame) = &mut self.active_frame {
            frame.timings.style_layout_paint_us = frame
                .timings
                .style_layout_paint_us
                .saturating_add(duration_us);
            frame.phase = FramePhase::Idle;
        }
    }

    /// Phase 5 (manual step): Pops the next eligible `requestIdleCallback` task
    /// along with its [`IdleDeadline`].
    ///
    /// - Immediately returns `None` if high-priority input is pending (input preemption).
    /// - When `now_us < frame_deadline_us`, pops the front idle task with
    ///   `did_timeout = false`.
    /// - When `now_us >= frame_deadline_us`, only pops a task whose `timeout_at_us`
    ///   has expired (`timeout_at_us <= Some(now_us)`), with `did_timeout = true`
    ///   and `time_remaining_us == 0`.
    pub fn next_idle_callback(&mut self, now_us: u64) -> Option<(IdleCallback, IdleDeadline)> {
        let frame = self.active_frame.as_mut()?;
        if !self.pending_inputs.is_empty() {
            if !frame.preempted_by_input {
                frame.preempted_by_input = true;
                self.telemetry.input_preemptions += 1;
            }
            return None;
        }

        if now_us < frame.deadline_us {
            let cb = self.pending_idles.pop_front()?;
            let deadline = IdleDeadline {
                deadline_us: frame.deadline_us,
                did_timeout: false,
                preempted: false,
            };
            return Some((cb, deadline));
        }

        // Frame deadline reached: only run callbacks whose explicit timeout expired.
        let timed_out_pos = self
            .pending_idles
            .iter()
            .position(|cb| cb.timeout_at_us.is_some_and(|t| t <= now_us))?;
        let cb = self.pending_idles.remove(timed_out_pos)?;
        let deadline = IdleDeadline {
            deadline_us: now_us,
            did_timeout: true,
            preempted: false,
        };
        Some((cb, deadline))
    }

    /// Phase 5 (manual step): Records completion of an idle callback.
    pub fn record_idle_callback_done(&mut self, duration_us: u64, did_timeout: bool) {
        self.telemetry.idle_executed += 1;
        if did_timeout {
            self.telemetry.idle_timed_out += 1;
        }
        if let Some(frame) = &mut self.active_frame {
            frame.timings.idle_us = frame.timings.idle_us.saturating_add(duration_us);
            frame.idle_count = frame.idle_count.saturating_add(1);
        }
    }

    /// Phase 5 (convenience): Runs queued idle callbacks starting at `start_us`
    /// until the frame deadline is exhausted, user input preempts, or the idle
    /// queue empties.
    pub fn run_idle_phase(
        &mut self,
        start_us: u64,
        mut execute: impl FnMut(&IdleCallback, IdleDeadline) -> u64,
    ) -> IdleDispatchOutcome {
        let mut now_us = start_us;
        let mut executed = Vec::new();
        while let Some((cb, deadline)) = self.next_idle_callback(now_us) {
            let spent = execute(&cb, deadline);
            now_us = now_us.saturating_add(spent);
            self.record_idle_callback_done(spent, deadline.did_timeout);
            executed.push((cb.id, cb.tag, deadline.did_timeout));
        }

        let preempted_by_input = self
            .active_frame
            .is_some_and(|f| f.preempted_by_input)
            || self.should_yield_for_input();
        let remaining_us = self.remaining_frame_us(now_us);
        let deadline_exhausted =
            !preempted_by_input && !self.pending_idles.is_empty() && remaining_us == 0;

        IdleDispatchOutcome {
            executed,
            preempted_by_input,
            deadline_exhausted,
            remaining_us,
        }
    }

    /// Completes the active frame at `now_us`, updating jank and dropped-frame
    /// telemetry and returning a [`FrameReport`].
    pub fn end_frame(&mut self, now_us: u64) -> Option<FrameReport> {
        let frame = self.active_frame.take()?;
        let elapsed_us = now_us.saturating_sub(frame.start_us);
        let budget_us = self.budgets.frame_period_us;
        let janky = elapsed_us > budget_us;
        let dropped_frames = if janky && budget_us > 0 {
            (elapsed_us - 1) / budget_us
        } else {
            0
        };

        self.telemetry.frames_completed += 1;
        self.telemetry.total_frame_time_us = self
            .telemetry
            .total_frame_time_us
            .saturating_add(elapsed_us);
        if elapsed_us > self.telemetry.worst_frame_us {
            self.telemetry.worst_frame_us = elapsed_us;
        }
        if janky {
            self.telemetry.janky_frames += 1;
            self.telemetry.dropped_frames = self
                .telemetry
                .dropped_frames
                .saturating_add(dropped_frames);
        } else {
            self.telemetry.frames_on_time += 1;
        }

        Some(FrameReport {
            frame_id: frame.frame_id,
            refresh_hz: self.refresh_hz,
            frame_start_us: frame.start_us,
            frame_deadline_us: frame.deadline_us,
            budget_us,
            elapsed_us,
            janky,
            dropped_frames,
            phase_timings: frame.timings,
            preempted_by_input: frame.preempted_by_input,
            input_count: frame.input_count,
            raf_count: frame.raf_count,
            idle_count: frame.idle_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_rate_clamping_and_120_240_hz_budgets() {
        let s_low = FrameScheduler::new(30);
        assert_eq!(s_low.refresh_hz(), 60);
        assert_eq!(s_low.frame_period_us(), 16_666);

        let s_high = FrameScheduler::new(1000);
        assert_eq!(s_high.refresh_hz(), 360);
        assert_eq!(s_high.frame_period_us(), 2_777);

        let mut s = FrameScheduler::new(120);
        assert_eq!(s.refresh_hz(), 120);
        assert_eq!(s.frame_period_us(), 8_333);
        let b120 = s.phase_budgets();
        assert_eq!(
            b120.input_us
                + b120.timers_microtasks_us
                + b120.raf_us
                + b120.style_layout_paint_us
                + b120.idle_reserve_us,
            8_333
        );
        assert!(b120.style_layout_paint_us > b120.raf_us);

        assert_eq!(s.set_refresh_hz(240), 240);
        assert_eq!(s.frame_period_us(), 4_166);
        let b240 = s.phase_budgets();
        assert_eq!(
            b240.input_us
                + b240.timers_microtasks_us
                + b240.raf_us
                + b240.style_layout_paint_us
                + b240.idle_reserve_us,
            4_166
        );
        assert_eq!(b240.cumulative_offset_us(FramePhase::Idle), 4_166);
    }

    #[test]
    fn raf_coalescing_cancellation_and_next_frame_deferral() {
        let mut sched = FrameScheduler::new(240);

        let id_a = sched.request_animation_frame_coalesced(100, 7, 10);
        let id_a_dup = sched.request_animation_frame_coalesced(200, 7, 20);
        assert_eq!(id_a, id_a_dup);
        let id_b = sched.request_animation_frame(300, 25);
        let id_c = sched.request_animation_frame(400, 30);
        assert!(sched.cancel_animation_frame(id_b));
        assert!(!sched.cancel_animation_frame(id_b));
        assert_eq!(sched.pending_raf_count(), 2);

        sched.begin_frame(1_000);
        sched.run_input_phase(1_000, 50);
        sched.record_timers_and_microtasks(100);

        // Snapshot semantics: callbacks registered while running rAF defer to next frame.
        let batch = sched.take_animation_frames();
        assert_eq!(batch.len(), 2);
        assert_eq!(batch[0].id, id_a);
        assert_eq!(batch[0].tag, 200); // Updated by coalesced registration
        assert_eq!(batch[1].id, id_c);
        assert_eq!(batch[1].tag, 400);

        let deferred_id = sched.request_animation_frame(500, 1_200);
        assert_eq!(sched.pending_raf_count(), 1);
        sched.finish_animation_frames(batch.len() as u32, 350);
        sched.record_style_layout_paint(800);
        let report = sched.end_frame(2_300).unwrap();
        assert!(!report.janky);
        assert_eq!(report.raf_count, 2);

        // Next frame runs the deferred callback.
        sched.begin_frame(5_166);
        sched.run_input_phase(5_166, 0);
        sched.record_timers_and_microtasks(0);
        let ran = sched.run_animation_frames(|cb| {
            assert_eq!(cb.id, deferred_id);
            assert_eq!(cb.tag, 500);
            120
        });
        assert_eq!(ran, alloc::vec![deferred_id]);
        let t = sched.telemetry();
        assert_eq!(t.raf_coalesced, 1);
        assert_eq!(t.raf_cancelled, 1);
        assert_eq!(t.raf_executed, 3);
    }

    #[test]
    fn idle_deadline_exhaustion_and_timeout_execution() {
        let mut sched = FrameScheduler::new(240); // 4_166 us frame budget
        let i1 = sched.request_idle_callback(10, None, 0);
        let i2 = sched.request_idle_callback(20, None, 0);
        let i3 = sched.request_idle_callback(30, Some(5), 0); // 5 ms = 5_000 us timeout

        sched.begin_frame(1_000); // deadline = 5_166 us
        sched.run_input_phase(1_000, 100);
        sched.record_timers_and_microtasks(200);
        sched.run_animation_frames(|_| 0);
        sched.record_style_layout_paint(3_400);
        assert_eq!(sched.current_phase(), Some(FramePhase::Idle));

        // Enter idle at 4_700 us -> 466 us remaining before 5_166 us deadline.
        let outcome = sched.run_idle_phase(4_700, |cb, deadline| {
            if cb.id == i1 {
                assert!(!deadline.did_timeout);
                assert_eq!(deadline.time_remaining_us(4_700), 466);
                500 // Consumes remaining slack -> now_us = 5_200 >= 5_166
            } else {
                // i2 has no timeout so it must be skipped; i3 timed out at 5_000 <= 5_200.
                assert_eq!(cb.id, i3);
                assert!(deadline.did_timeout);
                assert_eq!(deadline.time_remaining_us(5_200), 0);
                50
            }
        });

        assert!(!outcome.preempted_by_input);
        assert!(outcome.deadline_exhausted);
        assert_eq!(outcome.remaining_us, 0);
        assert_eq!(outcome.executed, alloc::vec![(i1, 10, false), (i3, 30, true)]);
        // i2 remains queued for a future frame.
        assert_eq!(sched.pending_idle_count(), 1);
        assert!(sched.cancel_idle_callback(i2));
        assert_eq!(sched.telemetry().idle_timed_out, 1);
    }

    #[test]
    fn input_priority_preempts_idle_work_immediately() {
        let mut sched = FrameScheduler::new(240);
        let i1 = sched.request_idle_callback(1, None, 0);
        let i2 = sched.request_idle_callback(2, None, 0);

        sched.begin_frame(10_000); // deadline = 14_166
        sched.run_input_phase(10_000, 50);
        sched.record_timers_and_microtasks(100);
        sched.run_animation_frames(|_| 0);
        sched.record_style_layout_paint(500);

        // Run first idle task manually, then pointer input arrives mid-idle.
        let (cb1, dl1) = sched.next_idle_callback(10_650).expect("first idle task");
        assert_eq!(cb1.id, i1);
        assert!(dl1.time_remaining_us(10_650) > 3_000);
        sched.record_idle_callback_done(200, false);

        // Pointer input arrives at 10_850 us -> immediately preempts remaining idle work.
        sched.enqueue_input(InputEventKind::PointerDown, 10_850);
        assert!(sched.should_yield_for_input());
        assert!(sched.next_idle_callback(10_850).is_none());
        assert_eq!(sched.pending_idle_count(), 1); // i2 deferred

        let report = sched.end_frame(10_900).unwrap();
        assert!(report.preempted_by_input);
        assert!(!report.janky);
        assert_eq!(report.idle_count, 1);
        assert_eq!(sched.telemetry().input_preemptions, 1);

        // Next frame drains the input event first with measured latency.
        sched.begin_frame(14_166);
        let inputs = sched.run_input_phase(14_166, 80);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].kind, InputEventKind::PointerDown);
        assert!(!sched.should_yield_for_input());
        assert_eq!(sched.telemetry().input_events_processed, 1);
        assert_eq!(sched.telemetry().max_input_latency_us, 14_166 - 10_850);
        let _ = i2;
    }

    #[test]
    fn jank_and_dropped_frame_telemetry_at_240_hz() {
        let mut sched = FrameScheduler::new(240); // budget = 4_166 us

        // Frame 1: on-time (3_000 us)
        sched.begin_frame(0);
        sched.run_input_phase(0, 100);
        sched.record_timers_and_microtasks(200);
        sched.run_animation_frames(|_| 0);
        sched.record_style_layout_paint(2_700);
        let r1 = sched.end_frame(3_000).unwrap();
        assert!(!r1.janky);
        assert_eq!(r1.dropped_frames, 0);

        // Frame 2: janky (10_000 us -> 2 dropped 240 Hz frames: (10000 - 1) / 4166 = 2)
        sched.begin_frame(4_166);
        sched.run_input_phase(4_166, 100);
        sched.record_timers_and_microtasks(500);
        sched.run_animation_frames(|_| 0);
        sched.record_style_layout_paint(9_400);
        let r2 = sched.end_frame(14_166).unwrap();
        assert!(r2.janky);
        assert_eq!(r2.dropped_frames, 2);

        let t = sched.telemetry();
        assert_eq!(t.frames_completed, 2);
        assert_eq!(t.frames_on_time, 1);
        assert_eq!(t.janky_frames, 1);
        assert_eq!(t.dropped_frames, 2);
        assert_eq!(t.worst_frame_us, 10_000);
        assert_eq!(t.avg_frame_us(), 6_500);
        assert_eq!(t.jank_rate_permille(), 500);
    }
}
