// SPDX-License-Identifier: GPL-3.0-only
//! W3C Web Audio `AudioWorklet`, `AudioParam` automation, lock-free SPSC `MessagePort`,
//! and Hann-windowed Radix-2 FFT `AnalyserNode` for `#![no_std]` zero-alloc 128-sample
//! [`RenderQuantum`] rendering.

use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::f32::consts::PI;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::quantum_graph::{RenderQuantum, RENDER_QUANTUM_FRAMES};

// ---------------------------------------------------------------------------
// Lock-Free Fixed-Capacity SPSC Queue & Bidirectional MessagePort
// ---------------------------------------------------------------------------

/// Default capacity (number of messages) for each direction of [`MessagePort`].
/// Must be a power of two.
pub const DEFAULT_PORT_CAPACITY: usize = 64;

/// Lock-free, fixed-capacity, single-producer single-consumer (SPSC) ring buffer.
///
/// Zero heap allocations. `CAP` must be a non-zero power of two.
///
/// The queue itself is not `Sync`: [`push`](Self::push) and [`pop`](Self::pop)
/// take `&mut self`. To use it from two threads, [`split`](Self::split) it into
/// one [`Producer`] and one [`Consumer`]; each endpoint is `Send` but neither is
/// `Clone` or `Sync`, so only one thread can push and only one can pop.
pub struct SpscQueue<T, const CAP: usize = DEFAULT_PORT_CAPACITY> {
    head: AtomicUsize,
    tail: AtomicUsize,
    buf: UnsafeCell<[MaybeUninit<T>; CAP]>,
}

// SAFETY: Moving the whole queue to another thread moves the `T`s it holds.
// There is deliberately no `Sync` impl: shared access goes through `split`.
unsafe impl<T: Send, const CAP: usize> Send for SpscQueue<T, CAP> {}

impl<T, const CAP: usize> Default for SpscQueue<T, CAP> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const CAP: usize> SpscQueue<T, CAP> {
    /// Creates an empty SPSC queue.
    ///
    /// # Panics
    /// Panics if `CAP == 0` or `CAP` is not a power of two.
    pub fn new() -> Self {
        assert!(CAP > 0 && CAP.is_power_of_two(), "SpscQueue CAP must be a power of two");
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            // SAFETY: An array of `MaybeUninit<T>` requires no initialization.
            buf: UnsafeCell::new(unsafe { MaybeUninit::<[MaybeUninit<T>; CAP]>::uninit().assume_init() }),
        }
    }

    /// Maximum number of elements this queue can hold.
    #[inline]
    pub const fn capacity(&self) -> usize {
        CAP
    }

    /// Approximate number of queued elements.
    #[inline]
    pub fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        tail.wrapping_sub(head)
    }

    /// Returns `true` if no elements are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Pushes `item` into the queue without blocking or allocating.
    /// Returns `Err(item)` if the queue is full.
    #[inline]
    pub fn push(&mut self, item: T) -> Result<(), T> {
        // SAFETY: `&mut self` means no other producer or consumer exists.
        unsafe { self.push_shared(item) }
    }

    /// Pops the oldest element from the queue without blocking or allocating.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        // SAFETY: `&mut self` means no other producer or consumer exists.
        unsafe { self.pop_shared() }
    }

    /// Splits the queue into its producer and consumer endpoints. The queue stays
    /// borrowed while they live, so there is exactly one of each.
    pub fn split(&mut self) -> (Producer<'_, T, CAP>, Consumer<'_, T, CAP>) {
        let q: &Self = self;
        (Producer { queue: q }, Consumer { queue: q })
    }

    /// # Safety
    /// The caller must be the only party that pushes for as long as this runs.
    #[inline]
    unsafe fn push_shared(&self, item: T) -> Result<(), T> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= CAP {
            return Err(item);
        }
        let slot = tail & (CAP - 1);
        // SAFETY: The single producer owns `slot` while `tail - head < CAP`.
        unsafe {
            (*self.buf.get())[slot].write(item);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// # Safety
    /// The caller must be the only party that pops for as long as this runs.
    #[inline]
    unsafe fn pop_shared(&self) -> Option<T> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let slot = head & (CAP - 1);
        // SAFETY: The single consumer owns `slot` while `head != tail`.
        let item = unsafe { (*self.buf.get())[slot].assume_init_read() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(item)
    }
}

/// The pushing end of a split [`SpscQueue`]. Not `Clone`, not `Sync`.
pub struct Producer<'a, T, const CAP: usize = DEFAULT_PORT_CAPACITY> {
    queue: &'a SpscQueue<T, CAP>,
}

/// The popping end of a split [`SpscQueue`]. Not `Clone`, not `Sync`.
pub struct Consumer<'a, T, const CAP: usize = DEFAULT_PORT_CAPACITY> {
    queue: &'a SpscQueue<T, CAP>,
}

// SAFETY: `split` hands out exactly one producer and one consumer, and their
// methods take `&mut self`, so at most one thread pushes and one pops. Head and
// tail use Acquire/Release so each slot is touched by one side at a time.
unsafe impl<T: Send, const CAP: usize> Send for Producer<'_, T, CAP> {}
unsafe impl<T: Send, const CAP: usize> Send for Consumer<'_, T, CAP> {}

impl<T, const CAP: usize> Producer<'_, T, CAP> {
    /// Pushes `item`; returns `Err(item)` if the queue is full.
    #[inline]
    pub fn push(&mut self, item: T) -> Result<(), T> {
        // SAFETY: This is the only producer (see `split`).
        unsafe { self.queue.push_shared(item) }
    }

    /// Approximate number of queued elements.
    #[inline]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Returns `true` if no elements are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl<T, const CAP: usize> Consumer<'_, T, CAP> {
    /// Pops the oldest element, if any.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        // SAFETY: This is the only consumer (see `split`).
        unsafe { self.queue.pop_shared() }
    }

    /// Approximate number of queued elements.
    #[inline]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Returns `true` if no elements are currently queued.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl<T, const CAP: usize> Drop for SpscQueue<T, CAP> {
    fn drop(&mut self) {
        while self.pop().is_some() {}
    }
}

/// Zero-allocation message payload passed across an [`AudioWorkletNode`] [`MessagePort`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkletMessage {
    /// Immediate parameter update.
    SetParam { id: u16, value: f32 },
    /// Schedule a `setValueAtTime` event on parameter `id`.
    SetValueAtTime { id: u16, value: f32, start_time: f64 },
    /// Schedule a `linearRampToValueAtTime` event on parameter `id`.
    LinearRampToValueAtTime { id: u16, value: f32, end_time: f64 },
    /// Schedule an `exponentialRampToValueAtTime` event on parameter `id`.
    ExponentialRampToValueAtTime { id: u16, value: f32, end_time: f64 },
    /// Discrete event or trigger with up to 4 float arguments (e.g., MIDI note, gate).
    Event { code: u32, args: [f32; 4] },
    /// Audio-thread telemetry or meter report sent back to the main thread.
    Telemetry { code: u32, values: [f32; 4] },
    /// Fixed-size inline byte message (`len <= 32`).
    Bytes { data: [u8; 32], len: u8 },
}

impl WorkletMessage {
    /// Constructs an inline byte message, truncating to 32 bytes if longer.
    pub fn from_bytes(src: &[u8]) -> Self {
        let mut data = [0u8; 32];
        let len = src.len().min(32);
        data[..len].copy_from_slice(&src[..len]);
        Self::Bytes {
            data,
            len: len as u8,
        }
    }
}

/// Bidirectional SPSC `MessagePort` between the main thread and the audio worklet,
/// with zero heap allocations. Its methods take `&mut self`; for a queue shared
/// across two threads use [`SpscQueue::split`].
pub struct MessagePort<T = WorkletMessage, const CAP: usize = DEFAULT_PORT_CAPACITY> {
    to_audio: SpscQueue<T, CAP>,
    to_main: SpscQueue<T, CAP>,
}

impl<T, const CAP: usize> Default for MessagePort<T, CAP> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const CAP: usize> MessagePort<T, CAP> {
    /// Creates a new empty bidirectional `MessagePort`.
    pub fn new() -> Self {
        Self {
            to_audio: SpscQueue::new(),
            to_main: SpscQueue::new(),
        }
    }

    /// Capacity per direction.
    #[inline]
    pub const fn capacity(&self) -> usize {
        CAP
    }

    /// Main thread -> audio thread: enqueue a message without blocking.
    #[inline]
    pub fn post_to_audio(&mut self, msg: T) -> Result<(), T> {
        self.to_audio.push(msg)
    }

    /// Audio thread: receive the next message posted by the main thread.
    #[inline]
    pub fn recv_from_main(&mut self) -> Option<T> {
        self.to_audio.pop()
    }

    /// Audio thread -> main thread: enqueue a message without blocking.
    #[inline]
    pub fn post_to_main(&mut self, msg: T) -> Result<(), T> {
        self.to_main.push(msg)
    }

    /// Main thread: receive the next message posted by the audio thread.
    #[inline]
    pub fn recv_from_audio(&mut self) -> Option<T> {
        self.to_main.pop()
    }

    /// Number of messages waiting for the audio thread.
    #[inline]
    pub fn pending_to_audio(&self) -> usize {
        self.to_audio.len()
    }

    /// Number of messages waiting for the main thread.
    #[inline]
    pub fn pending_to_main(&self) -> usize {
        self.to_main.len()
    }
}

// ---------------------------------------------------------------------------
// W3C AudioParam (a-rate / k-rate automation curves, zero-alloc)
// ---------------------------------------------------------------------------

/// Default maximum scheduled automation events stored inline in an [`AudioParam`].
pub const MAX_PARAM_EVENTS: usize = 32;

/// W3C `AutomationRate` determining whether an [`AudioParam`] is evaluated per
/// sample (`ARate`) or once per 128-frame render quantum (`KRate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationRate {
    /// Audio-rate: evaluated at every sample frame in the 128-frame quantum.
    ARate,
    /// Control-rate: evaluated once at the start of the 128-frame quantum.
    KRate,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ParamEventKind {
    SetValue,
    LinearRamp,
    ExponentialRamp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ParamEvent {
    kind: ParamEventKind,
    time: f64,
    value: f32,
}

/// W3C `AudioParam` with fixed-capacity inline automation timeline (zero heap
/// allocations during scheduling and rendering).
#[derive(Clone, Copy, Debug)]
pub struct AudioParam<const MAX_EVENTS: usize = MAX_PARAM_EVENTS> {
    default_value: f32,
    value: f32,
    min_value: f32,
    max_value: f32,
    automation_rate: AutomationRate,
    events: [ParamEvent; MAX_EVENTS],
    event_count: usize,
}

impl<const MAX_EVENTS: usize> AudioParam<MAX_EVENTS> {
    /// Creates a new `AudioParam` with the given default, bounds, and automation rate.
    pub const fn new(
        default_value: f32,
        min_value: f32,
        max_value: f32,
        automation_rate: AutomationRate,
    ) -> Self {
        let placeholder = ParamEvent {
            kind: ParamEventKind::SetValue,
            time: 0.0,
            value: 0.0,
        };
        Self {
            default_value,
            value: default_value,
            min_value,
            max_value,
            automation_rate,
            events: [placeholder; MAX_EVENTS],
            event_count: 0,
        }
    }

    /// Default value configured at construction.
    #[inline]
    pub const fn default_value(&self) -> f32 {
        self.default_value
    }

    /// Current intrinsic value (before scheduled automation events).
    #[inline]
    pub const fn value(&self) -> f32 {
        self.value
    }

    /// Sets the intrinsic value, clamped to `[min_value, max_value]`.
    #[inline]
    pub fn set_value(&mut self, value: f32) {
        if value.is_finite() {
            self.value = value.clamp(self.min_value, self.max_value);
        }
    }

    /// Minimum nominal value.
    #[inline]
    pub const fn min_value(&self) -> f32 {
        self.min_value
    }

    /// Maximum nominal value.
    #[inline]
    pub const fn max_value(&self) -> f32 {
        self.max_value
    }

    /// Current automation rate (`ARate` or `KRate`).
    #[inline]
    pub const fn automation_rate(&self) -> AutomationRate {
        self.automation_rate
    }

    /// Changes the automation rate (`ARate` or `KRate`).
    #[inline]
    pub fn set_automation_rate(&mut self, rate: AutomationRate) {
        self.automation_rate = rate;
    }

    /// Number of currently scheduled automation events.
    #[inline]
    pub const fn scheduled_event_count(&self) -> usize {
        self.event_count
    }

    fn insert_event(&mut self, event: ParamEvent) -> bool {
        if !event.time.is_finite() || !event.value.is_finite() || event.time < 0.0 {
            return false;
        }
        // Replace an existing event at the exact same time and kind.
        for i in 0..self.event_count {
            if self.events[i].time == event.time && self.events[i].kind == event.kind {
                self.events[i] = event;
                return true;
            }
        }
        if self.event_count >= MAX_EVENTS {
            return false;
        }
        // Maintain chronological ordering.
        let mut pos = self.event_count;
        for i in 0..self.event_count {
            if self.events[i].time > event.time {
                pos = i;
                break;
            }
        }
        for i in (pos..self.event_count).rev() {
            self.events[i + 1] = self.events[i];
        }
        self.events[pos] = event;
        self.event_count += 1;
        true
    }

    /// W3C `AudioParam.setValueAtTime(value, startTime)`.
    pub fn set_value_at_time(&mut self, value: f32, start_time: f64) -> bool {
        self.insert_event(ParamEvent {
            kind: ParamEventKind::SetValue,
            time: start_time,
            value,
        })
    }

    /// W3C `AudioParam.linearRampToValueAtTime(value, endTime)`.
    pub fn linear_ramp_to_value_at_time(&mut self, value: f32, end_time: f64) -> bool {
        self.insert_event(ParamEvent {
            kind: ParamEventKind::LinearRamp,
            time: end_time,
            value,
        })
    }

    /// W3C `AudioParam.exponentialRampToValueAtTime(value, endTime)`.
    ///
    /// Per W3C Web Audio spec, `value` must be non-zero (returns `false` if `value == 0.0`).
    pub fn exponential_ramp_to_value_at_time(&mut self, value: f32, end_time: f64) -> bool {
        if value == 0.0 || !value.is_finite() {
            return false;
        }
        self.insert_event(ParamEvent {
            kind: ParamEventKind::ExponentialRamp,
            time: end_time,
            value,
        })
    }

    /// W3C `AudioParam.cancelScheduledValues(cancelTime)`.
    /// Removes all scheduled events with `time >= cancel_time`.
    pub fn cancel_scheduled_values(&mut self, cancel_time: f64) {
        let mut write = 0usize;
        for read in 0..self.event_count {
            if self.events[read].time < cancel_time {
                self.events[write] = self.events[read];
                write += 1;
            }
        }
        self.event_count = write;
    }

    /// Evaluates the automated parameter value at `time` (seconds), clamped to
    /// `[min_value, max_value]`.
    pub fn value_at_time(&self, time: f64) -> f32 {
        let mut prev_val = self.value;
        let mut prev_time = 0.0f64;

        for i in 0..self.event_count {
            let ev = self.events[i];
            match ev.kind {
                ParamEventKind::SetValue => {
                    if time < ev.time {
                        return prev_val.clamp(self.min_value, self.max_value);
                    }
                    prev_val = ev.value;
                    prev_time = ev.time;
                }
                ParamEventKind::LinearRamp => {
                    if time < ev.time {
                        if time <= prev_time {
                            return prev_val.clamp(self.min_value, self.max_value);
                        }
                        let dur = (ev.time - prev_time).max(1e-12);
                        let frac = ((time - prev_time) / dur) as f32;
                        let v = prev_val + (ev.value - prev_val) * frac;
                        return v.clamp(self.min_value, self.max_value);
                    }
                    prev_val = ev.value;
                    prev_time = ev.time;
                }
                ParamEventKind::ExponentialRamp => {
                    if time < ev.time {
                        if time <= prev_time {
                            return prev_val.clamp(self.min_value, self.max_value);
                        }
                        let dur = (ev.time - prev_time).max(1e-12);
                        let frac = (time - prev_time) / dur;
                        // Per W3C spec: if prev_val == 0 or signs differ, hold prev_val until endTime.
                        let v = if prev_val == 0.0 || (prev_val < 0.0) != (ev.value < 0.0) {
                            prev_val
                        } else {
                            let ratio = (ev.value as f64) / (prev_val as f64);
                            (prev_val as f64 * libm::pow(ratio, frac)) as f32
                        };
                        return v.clamp(self.min_value, self.max_value);
                    }
                    prev_val = ev.value;
                    prev_time = ev.time;
                }
            }
        }

        prev_val.clamp(self.min_value, self.max_value)
    }

    /// Renders one 128-sample quantum of parameter values into `out` with zero allocations.
    ///
    /// - `AutomationRate::KRate`: evaluates once at `start_frame / sample_rate` and
    ///   broadcasts across all 128 frames.
    /// - `AutomationRate::ARate`: evaluates at each sample frame `(start_frame + i) / sample_rate`
    ///   (with a constant-fill fast path when no events fall at or after the quantum start).
    pub fn render_quantum(
        &self,
        start_frame: u64,
        sample_rate: f64,
        out: &mut [f32; RENDER_QUANTUM_FRAMES],
    ) {
        let sr = if sample_rate > 0.0 && sample_rate.is_finite() {
            sample_rate
        } else {
            crate::RATE as f64
        };
        let t0 = start_frame as f64 / sr;

        // K-rate or no future events => constant across the entire quantum.
        let has_active_events = self.event_count > 0 && self.events[self.event_count - 1].time > t0;
        if self.automation_rate == AutomationRate::KRate || !has_active_events {
            let v = self.value_at_time(t0);
            *out = [v; RENDER_QUANTUM_FRAMES];
            return;
        }

        let inv_sr = 1.0 / sr;
        for (i, sample) in out.iter_mut().enumerate() {
            let t = (start_frame + i as u64) as f64 * inv_sr;
            *sample = self.value_at_time(t);
        }
    }
}

// ---------------------------------------------------------------------------
// W3C AudioWorkletProcessor & AudioWorkletNode
// ---------------------------------------------------------------------------

/// Timing metadata provided to [`AudioWorkletProcessor::process`] on every quantum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorkletContext {
    pub current_frame: u64,
    pub current_time: f64,
    pub sample_rate: f64,
}

/// W3C `AudioWorkletProcessor` trait for custom real-time DSP running on 128-sample
/// [`RenderQuantum`] buffers with zero heap allocations.
pub trait AudioWorkletProcessor {
    /// Processes a single 128-sample render quantum.
    ///
    /// - `input`: stereo input quantum.
    /// - `output`: stereo output quantum to write into.
    /// - `params`: slice of evaluated 128-sample parameter buffers registered on the node.
    /// - `port`: lock-free SPSC [`MessagePort`] for main-thread <-> audio-thread messages.
    /// - `context`: current frame, time (seconds), and sample rate.
    ///
    /// Return `true` to keep the processor active, or `false` to signal completion.
    fn process(
        &mut self,
        input: &RenderQuantum,
        output: &mut RenderQuantum,
        params: &[[f32; RENDER_QUANTUM_FRAMES]],
        port: &mut MessagePort<WorkletMessage>,
        context: &WorkletContext,
    ) -> bool;
}

/// Maximum number of inline [`AudioParam`] slots on an [`AudioWorkletNode`].
pub const MAX_WORKLET_PARAMS: usize = 8;

/// W3C `AudioWorkletNode` hosting an [`AudioWorkletProcessor`], inline [`AudioParam`]
/// automation lanes, and a lock-free SPSC [`MessagePort`].
///
/// Rendering via [`AudioWorkletNode::process_quantum`] performs **zero heap allocations**.
pub struct AudioWorkletNode<
    P: AudioWorkletProcessor,
    const MAX_PARAMS: usize = MAX_WORKLET_PARAMS,
> {
    processor: P,
    port: MessagePort<WorkletMessage>,
    params: [AudioParam; MAX_PARAMS],
    param_count: usize,
    sample_rate: f64,
    current_frame: u64,
    active: bool,
}

impl<P: AudioWorkletProcessor, const MAX_PARAMS: usize> AudioWorkletNode<P, MAX_PARAMS> {
    /// Creates a new `AudioWorkletNode` at `sample_rate` Hz.
    pub fn new(processor: P, sample_rate: f64) -> Self {
        let sr = if sample_rate > 0.0 && sample_rate.is_finite() {
            sample_rate
        } else {
            crate::RATE as f64
        };
        Self {
            processor,
            port: MessagePort::new(),
            params: [AudioParam::new(0.0, f32::NEG_INFINITY, f32::INFINITY, AutomationRate::ARate);
                MAX_PARAMS],
            param_count: 0,
            sample_rate: sr,
            current_frame: 0,
            active: true,
        }
    }

    /// Registers an [`AudioParam`] on this node and returns its index, or `None` if full.
    pub fn add_param(&mut self, param: AudioParam) -> Option<usize> {
        if self.param_count >= MAX_PARAMS {
            return None;
        }
        let idx = self.param_count;
        self.params[idx] = param;
        self.param_count += 1;
        Some(idx)
    }

    /// Immutable reference to parameter `index`.
    #[inline]
    pub fn param(&self, index: usize) -> Option<&AudioParam> {
        if index < self.param_count {
            Some(&self.params[index])
        } else {
            None
        }
    }

    /// Mutable reference to parameter `index` (e.g., for scheduling automation curves).
    #[inline]
    pub fn param_mut(&mut self, index: usize) -> Option<&mut AudioParam> {
        if index < self.param_count {
            Some(&mut self.params[index])
        } else {
            None
        }
    }

    /// Number of registered parameters.
    #[inline]
    pub const fn param_count(&self) -> usize {
        self.param_count
    }

    /// Reference to the node's lock-free bidirectional [`MessagePort`].
    #[inline]
    pub fn port(&self) -> &MessagePort<WorkletMessage> {
        &self.port
    }

    /// Mutable reference to the node's [`MessagePort`], for posting and receiving.
    #[inline]
    pub fn port_mut(&mut self) -> &mut MessagePort<WorkletMessage> {
        &mut self.port
    }

    /// Reference to the underlying processor.
    #[inline]
    pub fn processor(&self) -> &P {
        &self.processor
    }

    /// Mutable reference to the underlying processor.
    #[inline]
    pub fn processor_mut(&mut self) -> &mut P {
        &mut self.processor
    }

    /// Current audio frame counter.
    #[inline]
    pub const fn current_frame(&self) -> u64 {
        self.current_frame
    }

    /// Current audio context time in seconds.
    #[inline]
    pub fn current_time(&self) -> f64 {
        self.current_frame as f64 / self.sample_rate
    }

    /// Whether the processor is still active.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Evaluates all registered `AudioParam`s on the stack and invokes
    /// [`AudioWorkletProcessor::process`] on one 128-sample [`RenderQuantum`].
    ///
    /// Performs **zero heap allocations**.
    pub fn process_quantum(&mut self, input: &RenderQuantum, output: &mut RenderQuantum) -> bool {
        if !self.active {
            output.clear();
            return false;
        }

        let mut param_bufs = [[0.0f32; RENDER_QUANTUM_FRAMES]; MAX_PARAMS];
        for (i, buf) in param_bufs.iter_mut().enumerate().take(self.param_count) {
            self.params[i].render_quantum(self.current_frame, self.sample_rate, buf);
        }

        let ctx = WorkletContext {
            current_frame: self.current_frame,
            current_time: self.current_frame as f64 / self.sample_rate,
            sample_rate: self.sample_rate,
        };

        self.active = self.processor.process(
            input,
            output,
            &param_bufs[..self.param_count],
            &mut self.port,
            &ctx,
        );
        self.current_frame += RENDER_QUANTUM_FRAMES as u64;
        self.active
    }
}

// ---------------------------------------------------------------------------
// W3C AnalyserNode (Hann-windowed Radix-2 FFT with temporal smoothing)
// ---------------------------------------------------------------------------

/// Minimum permitted W3C `AnalyserNode.fftSize`.
pub const MIN_FFT_SIZE: usize = 32;
/// Maximum permitted W3C `AnalyserNode.fftSize`.
pub const MAX_FFT_SIZE: usize = 32_768;
/// Default W3C `AnalyserNode.fftSize`.
pub const DEFAULT_FFT_SIZE: usize = 2048;

/// W3C `AnalyserNode` computing Hann-windowed Radix-2 FFT frequency spectra and
/// time-domain waveforms directly from [`RenderQuantum`] buffers.
///
/// All internal buffers (ring history, Hann window, FFT twiddles, complex scratch,
/// and smoothed magnitudes) are allocated once in [`AnalyserNode::new`] or
/// [`AnalyserNode::set_fft_size`]. Feeding audio quanta and reading frequency/time
/// data perform **zero heap allocations**.
pub struct AnalyserNode {
    fft_size: usize,
    smoothing_time_constant: f32,
    min_decibels: f32,
    max_decibels: f32,
    history: Vec<f32>,
    write_pos: usize,
    hann_window: Vec<f32>,
    twiddle_cos: Vec<f32>,
    twiddle_sin: Vec<f32>,
    fft_re: Vec<f32>,
    fft_im: Vec<f32>,
    smoothed_mag: Vec<f32>,
    dirty: bool,
}

impl Default for AnalyserNode {
    fn default() -> Self {
        Self::new(DEFAULT_FFT_SIZE)
    }
}

impl AnalyserNode {
    /// Creates an `AnalyserNode` with the requested `fft_size` (must be a power of
    /// two in `32..=32768`; falls back to `DEFAULT_FFT_SIZE` if invalid).
    pub fn new(fft_size: usize) -> Self {
        let size = if (MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&fft_size) && fft_size.is_power_of_two()
        {
            fft_size
        } else {
            DEFAULT_FFT_SIZE
        };
        let mut node = Self {
            fft_size: 0,
            smoothing_time_constant: 0.8,
            min_decibels: -100.0,
            max_decibels: -30.0,
            history: Vec::new(),
            write_pos: 0,
            hann_window: Vec::new(),
            twiddle_cos: Vec::new(),
            twiddle_sin: Vec::new(),
            fft_re: Vec::new(),
            fft_im: Vec::new(),
            smoothed_mag: Vec::new(),
            dirty: true,
        };
        node.set_fft_size(size);
        node
    }

    /// Current FFT window size (`32..=32768`, power of two).
    #[inline]
    pub const fn fft_size(&self) -> usize {
        self.fft_size
    }

    /// Number of frequency bins (`fft_size / 2`).
    #[inline]
    pub const fn frequency_bin_count(&self) -> usize {
        self.fft_size / 2
    }

    /// Updates `fftSize` if `n` is a power of two in `32..=32768`. Returns `false` otherwise.
    pub fn set_fft_size(&mut self, n: usize) -> bool {
        if !(MIN_FFT_SIZE..=MAX_FFT_SIZE).contains(&n) || !n.is_power_of_two() {
            return false;
        }
        if n == self.fft_size {
            return true;
        }

        // Preserve the most recent samples when resizing.
        let mut new_hist = vec![0.0f32; n];
        if self.fft_size > 0 {
            let keep = n.min(self.fft_size);
            for i in 0..keep {
                let src = (self.write_pos + self.fft_size - 1 - i) % self.fft_size;
                new_hist[n - 1 - i] = self.history[src];
            }
        }
        self.history = new_hist;
        self.write_pos = 0;
        self.fft_size = n;

        // Precompute periodic Hann window: w[i] = 0.5 * (1 - cos(2*pi*i / N)).
        let tau = 2.0 * PI / (n as f32);
        self.hann_window = (0..n)
            .map(|i| 0.5 * (1.0 - libm::cosf(tau * (i as f32))))
            .collect();

        // Precompute radix-2 twiddle factors for e^{-j * 2*pi*k / N}.
        self.twiddle_cos = (0..n / 2).map(|k| libm::cosf(tau * (k as f32))).collect();
        self.twiddle_sin = (0..n / 2).map(|k| libm::sinf(tau * (k as f32))).collect();

        self.fft_re = vec![0.0f32; n];
        self.fft_im = vec![0.0f32; n];
        self.smoothed_mag = vec![0.0f32; n / 2];
        self.dirty = true;
        true
    }

    /// Temporal smoothing factor in `[0.0, 1.0]` (default `0.8`).
    #[inline]
    pub const fn smoothing_time_constant(&self) -> f32 {
        self.smoothing_time_constant
    }

    /// Sets temporal smoothing factor, clamped to `[0.0, 1.0]`.
    #[inline]
    pub fn set_smoothing_time_constant(&mut self, value: f32) {
        if value.is_finite() {
            self.smoothing_time_constant = value.clamp(0.0, 1.0);
        }
    }

    /// Minimum decibel value for byte frequency mapping (default `-100.0`).
    #[inline]
    pub const fn min_decibels(&self) -> f32 {
        self.min_decibels
    }

    /// Maximum decibel value for byte frequency mapping (default `-30.0`).
    #[inline]
    pub const fn max_decibels(&self) -> f32 {
        self.max_decibels
    }

    /// Sets `[min_decibels, max_decibels]` if `min < max` and both are finite.
    #[inline]
    pub fn set_decibel_range(&mut self, min_db: f32, max_db: f32) -> bool {
        if min_db.is_finite() && max_db.is_finite() && min_db < max_db {
            self.min_decibels = min_db;
            self.max_decibels = max_db;
            true
        } else {
            false
        }
    }

    /// Pushes one 128-sample [`RenderQuantum`] (stereo downmixed to mono) into the
    /// analyser ring buffer with zero heap allocations.
    pub fn push_quantum(&mut self, quantum: &RenderQuantum) {
        let n = self.fft_size;
        if quantum.silent {
            for _ in 0..RENDER_QUANTUM_FRAMES {
                self.history[self.write_pos] = 0.0;
                self.write_pos = (self.write_pos + 1) & (n - 1);
            }
        } else {
            for i in 0..RENDER_QUANTUM_FRAMES {
                let mono = 0.5 * (quantum.left[i] + quantum.right[i]);
                self.history[self.write_pos] = mono;
                self.write_pos = (self.write_pos + 1) & (n - 1);
            }
        }
        self.dirty = true;
    }

    /// Pushes arbitrary mono `f32` samples into the analyser ring buffer with zero allocations.
    pub fn push_mono(&mut self, samples: &[f32]) {
        let n = self.fft_size;
        for &s in samples {
            self.history[self.write_pos] = s;
            self.write_pos = (self.write_pos + 1) & (n - 1);
        }
        self.dirty = true;
    }

    #[inline]
    fn sample_at(&self, index: usize) -> f32 {
        self.history[(self.write_pos + index) & (self.fft_size - 1)]
    }

    /// Runs the Hann-windowed iterative Cooley-Tukey Radix-2 FFT and updates
    /// temporally smoothed linear magnitudes (`1/N` normalized) in-place.
    fn compute_fft_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;

        let n = self.fft_size;
        let bits = n.trailing_zeros();

        // Bit-reversed copy with Hann window applied.
        for i in 0..n {
            let x = self.sample_at(i) * self.hann_window[i];
            let j = i.reverse_bits() >> (usize::BITS - bits);
            self.fft_re[j] = x;
            self.fft_im[j] = 0.0;
        }

        // Iterative Radix-2 DIT butterfly stages.
        let mut half = 1usize;
        while half < n {
            let step = n / (half * 2);
            let mut start = 0usize;
            while start < n {
                for k in 0..half {
                    let tw_idx = k * step;
                    let c = self.twiddle_cos[tw_idx];
                    let s = self.twiddle_sin[tw_idx];
                    let a = start + k;
                    let b = a + half;

                    let br = self.fft_re[b];
                    let bi = self.fft_im[b];
                    // Multiply by e^{-j*theta} = c - j*s
                    let tr = br * c + bi * s;
                    let ti = bi * c - br * s;

                    let ar = self.fft_re[a];
                    let ai = self.fft_im[a];
                    self.fft_re[a] = ar + tr;
                    self.fft_im[a] = ai + ti;
                    self.fft_re[b] = ar - tr;
                    self.fft_im[b] = ai - ti;
                }
                start += half * 2;
            }
            half *= 2;
        }

        // Normalize by 1/N and apply exponential temporal smoothing.
        let inv_n = 1.0 / (n as f32);
        let alpha = self.smoothing_time_constant;
        let one_minus_alpha = 1.0 - alpha;
        let bins = n / 2;
        for k in 0..bins {
            let re = self.fft_re[k] * inv_n;
            let im = self.fft_im[k] * inv_n;
            let mag = libm::sqrtf(re * re + im * im);
            self.smoothed_mag[k] = alpha * self.smoothed_mag[k] + one_minus_alpha * mag;
        }
    }

    /// W3C `AnalyserNode.getFloatFrequencyData(array)`: writes decibel magnitudes
    /// (`20 * log10(mag)`, or `-inf` for zero) into `out`. Zero allocations.
    pub fn get_float_frequency_data(&mut self, out: &mut [f32]) {
        self.compute_fft_if_dirty();
        let count = out.len().min(self.frequency_bin_count());
        for (k, dst) in out[..count].iter_mut().enumerate() {
            let mag = self.smoothed_mag[k];
            *dst = if mag > 0.0 {
                20.0 * libm::log10f(mag)
            } else {
                f32::NEG_INFINITY
            };
        }
    }

    /// W3C `AnalyserNode.getByteFrequencyData(array)`: maps decibel magnitudes from
    /// `[min_decibels, max_decibels]` onto `[0, 255]`. Zero allocations.
    pub fn get_byte_frequency_data(&mut self, out: &mut [u8]) {
        self.compute_fft_if_dirty();
        let count = out.len().min(self.frequency_bin_count());
        let min_db = self.min_decibels;
        let inv_span = 255.0 / (self.max_decibels - min_db).max(1e-6);
        for (k, dst) in out[..count].iter_mut().enumerate() {
            let mag = self.smoothed_mag[k];
            if mag <= 0.0 {
                *dst = 0;
            } else {
                let db = 20.0 * libm::log10f(mag);
                let scaled = (db - min_db) * inv_span;
                *dst = scaled.clamp(0.0, 255.0) as u8;
            }
        }
    }

    /// W3C `AnalyserNode.getFloatTimeDomainData(array)`: copies the most recent
    /// `fft_size` mono samples into `out`. Zero allocations.
    pub fn get_float_time_domain_data(&self, out: &mut [f32]) {
        let count = out.len().min(self.fft_size);
        for (i, dst) in out[..count].iter_mut().enumerate() {
            *dst = self.sample_at(i);
        }
    }

    /// W3C `AnalyserNode.getByteTimeDomainData(array)`: maps the most recent
    /// `fft_size` mono samples from `[-1.0, 1.0]` onto `[0, 255]` (`0.0 -> 128`).
    pub fn get_byte_time_domain_data(&self, out: &mut [u8]) {
        let count = out.len().min(self.fft_size);
        for (i, dst) in out[..count].iter_mut().enumerate() {
            let scaled = libm::floorf(128.0 * (1.0 + self.sample_at(i)));
            *dst = scaled.clamp(0.0, 255.0) as u8;
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct GainPortProcessor {
        extra_gain: f32,
        quanta_seen: u32,
    }

    impl AudioWorkletProcessor for GainPortProcessor {
        fn process(
            &mut self,
            input: &RenderQuantum,
            output: &mut RenderQuantum,
            params: &[[f32; RENDER_QUANTUM_FRAMES]],
            port: &mut MessagePort<WorkletMessage>,
            context: &WorkletContext,
        ) -> bool {
            while let Some(msg) = port.recv_from_main() {
                if let WorkletMessage::SetParam { id: 0, value } = msg {
                    self.extra_gain = value;
                    let _ = port.post_to_main(WorkletMessage::Telemetry {
                        code: 1,
                        values: [value, context.current_frame as f32, 0.0, 0.0],
                    });
                }
            }
            if input.silent {
                output.clear();
                self.quanta_seen += 1;
                return true;
            }
            let gain_param = params.first();
            output.silent = false;
            for i in 0..RENDER_QUANTUM_FRAMES {
                let p = gain_param.map_or(1.0, |buf| buf[i]);
                let g = p * self.extra_gain;
                output.left[i] = input.left[i] * g;
                output.right[i] = input.right[i] * g;
            }
            self.quanta_seen += 1;
            true
        }
    }

    #[test]
    fn audio_worklet_128_sample_processing_and_spsc_message_port() {
        const FS: f64 = 48_000.0;
        let proc = GainPortProcessor {
            extra_gain: 1.0,
            quanta_seen: 0,
        };
        let mut node = AudioWorkletNode::<_, 4>::new(proc, FS);
        let gain_idx = node
            .add_param(AudioParam::new(0.5, 0.0, 2.0, AutomationRate::ARate))
            .expect("param slot available");
        assert_eq!(gain_idx, 0);

        // Post a message from main thread -> audio thread.
        assert_eq!(
            node.port_mut().post_to_audio(WorkletMessage::SetParam {
                id: 0,
                value: 0.5,
            }),
            Ok(())
        );
        assert_eq!(node.port().pending_to_audio(), 1);

        let input = RenderQuantum::from_mono([0.8; RENDER_QUANTUM_FRAMES]);
        let mut output = RenderQuantum::silence();
        assert!(node.process_quantum(&input, &mut output));

        assert_eq!(node.current_frame(), 128);
        assert_eq!(node.processor().quanta_seen, 1);
        assert_eq!(node.port().pending_to_audio(), 0);

        // Expected output: 0.8 * 0.5 (AudioParam) * 0.5 (MessagePort extra_gain) = 0.2
        for i in 0..RENDER_QUANTUM_FRAMES {
            assert!(
                libm::fabsf(output.left[i] - 0.2) < 1e-6,
                "sample {i}: expected 0.2, got {}",
                output.left[i]
            );
            assert!(libm::fabsf(output.right[i] - 0.2) < 1e-6);
        }

        // Verify telemetry reply arrived on main thread via SPSC queue.
        assert_eq!(node.port().pending_to_main(), 1);
        assert_eq!(
            node.port_mut().recv_from_audio(),
            Some(WorkletMessage::Telemetry {
                code: 1,
                values: [0.5, 0.0, 0.0, 0.0],
            })
        );
        assert_eq!(node.port_mut().recv_from_audio(), None);
    }

    #[test]
    fn spsc_queue_capacity_wraparound_and_full_rejection() {
        let mut q: SpscQueue<u32, 4> = SpscQueue::new();
        assert!(q.is_empty());
        for i in 0..4 {
            assert_eq!(q.push(i), Ok(()));
        }
        assert_eq!(q.len(), 4);
        assert_eq!(q.push(99), Err(99));

        // Drain 2, push 2 more to exercise wraparound.
        assert_eq!(q.pop(), Some(0));
        assert_eq!(q.pop(), Some(1));
        assert_eq!(q.push(4), Ok(()));
        assert_eq!(q.push(5), Ok(()));
        assert_eq!(q.push(6), Err(6));

        assert_eq!(q.pop(), Some(2));
        assert_eq!(q.pop(), Some(3));
        assert_eq!(q.pop(), Some(4));
        assert_eq!(q.pop(), Some(5));
        assert_eq!(q.pop(), None);
        assert!(q.is_empty());
    }

    #[test]
    fn spsc_split_endpoints_move_items_between_threads() {
        extern crate std;
        use alloc::boxed::Box;
        let mut q: SpscQueue<Box<u32>, 8> = SpscQueue::new();
        let (mut tx, mut rx) = q.split();
        std::thread::scope(|s| {
            s.spawn(move || {
                for i in 0..1000u32 {
                    let mut item = Box::new(i);
                    loop {
                        match tx.push(item) {
                            Ok(()) => break,
                            Err(back) => {
                                item = back;
                                std::thread::yield_now();
                            }
                        }
                    }
                }
            });
            let mut next = 0u32;
            while next < 1000 {
                match rx.pop() {
                    Some(v) => {
                        assert_eq!(*v, next);
                        next += 1;
                    }
                    None => std::thread::yield_now(),
                }
            }
        });
        assert!(q.is_empty());
        assert_eq!(q.pop(), None);
    }

    #[test]
    fn audio_param_a_rate_and_k_rate_linear_and_exponential_ramps() {
        const FS: f64 = 1280.0; // 128 frames = 0.1s exactly

        // Linear ramp: 0.0 at t=0.0 -> 1.0 at t=0.1
        let mut lin = AudioParam::<16>::new(0.0, 0.0, 2.0, AutomationRate::ARate);
        assert!(lin.set_value_at_time(0.0, 0.0));
        assert!(lin.linear_ramp_to_value_at_time(1.0, 0.1));

        let mut buf = [0.0f32; RENDER_QUANTUM_FRAMES];
        lin.render_quantum(0, FS, &mut buf);
        assert!(libm::fabsf(buf[0] - 0.0) < 1e-6);
        assert!(libm::fabsf(buf[64] - 0.5) < 1e-5, "midpoint got {}", buf[64]);
        assert!(
            libm::fabsf(buf[127] - (127.0 / 128.0)) < 1e-5,
            "end got {}",
            buf[127]
        );

        // K-rate holds start-of-quantum value for all 128 frames.
        lin.set_automation_rate(AutomationRate::KRate);
        let mut kbuf = [0.0f32; RENDER_QUANTUM_FRAMES];
        lin.render_quantum(64, FS, &mut kbuf);
        for &v in &kbuf {
            assert!(libm::fabsf(v - 0.5) < 1e-5, "k-rate expected 0.5, got {v}");
        }

        // Exponential ramp: 1.0 at t=0.0 -> 4.0 at t=0.1 => midpoint at t=0.05 is 2.0.
        let mut exp = AudioParam::<16>::new(1.0, 0.01, 10.0, AutomationRate::ARate);
        assert!(!exp.exponential_ramp_to_value_at_time(0.0, 0.1)); // 0.0 rejected per spec
        assert!(exp.set_value_at_time(1.0, 0.0));
        assert!(exp.exponential_ramp_to_value_at_time(4.0, 0.1));

        let mut ebuf = [0.0f32; RENDER_QUANTUM_FRAMES];
        exp.render_quantum(0, FS, &mut ebuf);
        assert!(libm::fabsf(ebuf[0] - 1.0) < 1e-5);
        assert!(
            libm::fabsf(ebuf[64] - 2.0) < 1e-4,
            "exp midpoint expected 2.0, got {}",
            ebuf[64]
        );
        // After t=0.1, holds 4.0.
        assert!(libm::fabsf(exp.value_at_time(0.2) - 4.0) < 1e-5);
    }

    #[test]
    fn analyser_node_detects_sine_peak_bin_and_temporal_smoothing() {
        const FS: f32 = 48_000.0;
        const FFT_SIZE: usize = 1024;
        // Exact bin k = 16 => f = 16 * 48000 / 1024 = 750 Hz.
        const TARGET_BIN: usize = 16;
        const FREQ: f32 = (TARGET_BIN as f32) * FS / (FFT_SIZE as f32);

        let mut analyser = AnalyserNode::new(FFT_SIZE);
        analyser.set_smoothing_time_constant(0.0); // disable smoothing first for crisp peak check
        assert_eq!(analyser.frequency_bin_count(), FFT_SIZE / 2);

        // Feed 8 quanta (1024 frames) of pure sine wave.
        for block in 0..(FFT_SIZE / RENDER_QUANTUM_FRAMES) {
            let mut samples = [0.0f32; RENDER_QUANTUM_FRAMES];
            let base = block * RENDER_QUANTUM_FRAMES;
            for (i, s) in samples.iter_mut().enumerate() {
                let phase = 2.0 * PI * FREQ * ((base + i) as f32) / FS;
                *s = libm::sinf(phase);
            }
            let q = RenderQuantum::from_mono(samples);
            analyser.push_quantum(&q);
        }

        let mut freq_db = [0.0f32; FFT_SIZE / 2];
        analyser.get_float_frequency_data(&mut freq_db);

        let mut peak_bin = 0usize;
        let mut peak_db = f32::NEG_INFINITY;
        for (k, &db) in freq_db.iter().enumerate() {
            if db > peak_db {
                peak_db = db;
                peak_bin = k;
            }
        }
        assert_eq!(
            peak_bin, TARGET_BIN,
            "expected sine peak at bin {TARGET_BIN} ({FREQ} Hz), got bin {peak_bin} ({peak_db} dB)"
        );
        // Peak should stand well above distant noise floor bins.
        assert!(
            peak_db > -20.0 && freq_db[100] < -60.0,
            "expected strong SNR: peak={peak_db} dB, bin100={} dB",
            freq_db[100]
        );

        // Byte frequency & time domain outputs.
        let mut freq_bytes = [0u8; FFT_SIZE / 2];
        analyser.get_byte_frequency_data(&mut freq_bytes);
        assert!(
            freq_bytes[TARGET_BIN] > 200,
            "expected high byte magnitude at peak bin, got {}",
            freq_bytes[TARGET_BIN]
        );

        let mut time_f = [0.0f32; FFT_SIZE];
        let mut time_b = [0u8; FFT_SIZE];
        analyser.get_float_time_domain_data(&mut time_f);
        analyser.get_byte_time_domain_data(&mut time_b);
        let max_t = time_f.iter().copied().fold(0.0f32, |a, b| a.max(libm::fabsf(b)));
        assert!(max_t > 0.99, "expected full-scale sine in time domain, got {max_t}");
        assert!(time_b.iter().any(|&b| b > 240) && time_b.iter().any(|&b| b < 15));

        // Verify temporal smoothing retains energy after feeding silence.
        analyser.set_smoothing_time_constant(0.8);
        for _ in 0..(FFT_SIZE / RENDER_QUANTUM_FRAMES) {
            analyser.push_quantum(&RenderQuantum::silence());
        }
        let mut after_silence_db = [0.0f32; FFT_SIZE / 2];
        analyser.get_float_frequency_data(&mut after_silence_db);
        assert!(
            after_silence_db[TARGET_BIN].is_finite()
                && after_silence_db[TARGET_BIN] < peak_db
                && after_silence_db[TARGET_BIN] > peak_db - 4.0,
            "expected ~-1.94 dB decay with smoothing=0.8: before={peak_db}, after={}",
            after_silence_db[TARGET_BIN]
        );
    }
}
