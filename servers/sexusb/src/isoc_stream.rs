// SPDX-License-Identifier: GPL-3.0-only
//! USB UAC2/UVC isochronous microframe ring scheduler (`#![no_std]`, zero-heap).
//!
//! Provides deterministic 125 µs microframe SOF pacing, USB 2.0 High-Speed (80%)
//! and USB 3.x SuperSpeed (90%) periodic bandwidth reservation checks, UAC2
//! asynchronous adaptive feedback clock adjustment (Q16.16 fixed-point),
//! late/missed-frame underrun recovery, and jitter/drop telemetry.
//!
//! Pure, dependency-free `#![no_std]` logic so host tests run directly via
//! `rustc --edition=2021 --test servers/sexusb/src/isoc_stream.rs`.

#![cfg_attr(not(test), allow(dead_code))]

/// Duration of one USB 2.0/3.x microframe in microseconds (8000 microframes/sec).
pub const MICROFRAME_US: u32 = 125;

/// Microframes per second.
pub const MICROFRAMES_PER_SEC: u32 = 8_000;

/// xHCI MFINDEX is a 14-bit counter (11-bit frame + 3-bit microframe).
pub const MFINDEX_MOD: u16 = 16_384;

/// Bitmask for 14-bit MFINDEX values.
pub const MFINDEX_MASK: u16 = MFINDEX_MOD - 1;

/// Maximum number of concurrent isochronous streams tracked by the scheduler.
pub const MAX_ISOC_STREAMS: usize = 8;

/// Fixed ring depth (slots per stream).
pub const RING_SLOTS: usize = 32;

/// Default minimum scheduling lead ahead of current SOF in microframes (1 ms).
pub const DEFAULT_LEAD_UFRAMES: u16 = 8;

/// Compute signed modular difference `a - b` in the 14-bit MFINDEX space (`[-8192, 8191]`).
/// Positive means `a` is ahead of `b`; negative means `a` is behind `b`.
#[inline]
pub const fn mfindex_diff(a: u16, b: u16) -> i32 {
    let raw = ((a & MFINDEX_MASK) as i32) - ((b & MFINDEX_MASK) as i32);
    if raw > 8_191 {
        raw - (MFINDEX_MOD as i32)
    } else if raw < -8_192 {
        raw + (MFINDEX_MOD as i32)
    } else {
        raw
    }
}

/// Add a microframe delta to a 14-bit MFINDEX with wraparound.
#[inline]
pub const fn mfindex_add(base: u16, delta: u16) -> u16 {
    base.wrapping_add(delta) & MFINDEX_MASK
}

/// Extract the 11-bit USB frame ID from a 14-bit MFINDEX.
#[inline]
pub const fn mfindex_to_frame_id(mfindex: u16) -> u16 {
    (mfindex & MFINDEX_MASK) >> 3
}

/// USB link speed classes with their periodic bandwidth limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbSpeed {
    /// USB 1.1 Full Speed (12 Mbps, 90% periodic budget).
    FullSpeed,
    /// USB 2.0 High Speed (480 Mbps, 80% periodic budget).
    HighSpeed,
    /// USB 3.0 / 3.1 Gen 1 SuperSpeed (5 Gbps raw / 500 MB/s 8b10b, 90% periodic budget).
    SuperSpeed,
    /// USB 3.1 Gen 2 SuperSpeedPlus (10 Gbps raw / ~1212 MB/s 128b132b, 90% periodic budget).
    SuperSpeedPlus,
}

impl UsbSpeed {
    /// Raw link payload capacity per 125 µs microframe in bytes.
    pub const fn raw_bytes_per_uframe(self) -> u32 {
        match self {
            Self::FullSpeed => 187,          // 12 Mbps / 8 / 8000 = 187.5 B/uframe
            Self::HighSpeed => 7_500,        // 480 Mbps / 8 / 8000 = 7500 B/uframe
            Self::SuperSpeed => 62_500,      // 500 MB/s / 8000 = 62500 B/uframe
            Self::SuperSpeedPlus => 151_515, // ~1212.12 MB/s / 8000 = 151515 B/uframe
        }
    }

    /// Periodic (isochronous + interrupt) budget percentage per USB 2.0 / 3.x specifications.
    pub const fn periodic_budget_pct(self) -> u32 {
        match self {
            Self::FullSpeed => 90,
            Self::HighSpeed => 80,
            Self::SuperSpeed | Self::SuperSpeedPlus => 90,
        }
    }

    /// Maximum reservable periodic payload bytes per 125 µs microframe.
    pub const fn periodic_budget_bytes_per_uframe(self) -> u32 {
        (self.raw_bytes_per_uframe() * self.periodic_budget_pct()) / 100
    }
}

/// High-level class of an isochronous stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamClass {
    Uac2AudioOut,
    Uac2AudioIn,
    UvcVideoIn,
    Generic,
}

/// Configuration for a single isochronous endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsocEndpointConfig {
    /// USB endpoint address (including direction bit 7).
    pub endpoint_addr: u8,
    /// Logical stream class.
    pub class: StreamClass,
    /// Maximum bytes per packet (`wMaxPacketSize & 0x7FF`).
    pub max_packet_size: u16,
    /// Packets per burst (`1..=16`).
    pub burst_size: u8,
    /// Bursts per service interval (`1..=3`).
    pub mult: u8,
    /// Service interval in 125 µs microframes (must be a non-zero power of two).
    pub interval_uframes: u16,
    /// Nominal transfer payload bytes per service interval.
    pub nominal_bytes_per_interval: u32,
    /// Sample-frame alignment in bytes (e.g., 4 for 16-bit stereo PCM, 1 for UVC).
    pub frame_bytes: u16,
    /// Target number of in-flight ring slots to keep queued ahead of SOF (`1..=RING_SLOTS`).
    pub ring_depth: u8,
}

impl IsocEndpointConfig {
    /// Max ESIT (Endpoint Service Interval Time) payload in bytes.
    pub const fn max_esit_payload(&self) -> u32 {
        (self.max_packet_size as u32)
            .saturating_mul(self.burst_size as u32)
            .saturating_mul(self.mult as u32)
    }

    /// Reserved periodic bandwidth amortized per 125 µs microframe (ceiling division).
    pub const fn reserved_bytes_per_uframe(&self) -> u32 {
        if self.interval_uframes == 0 {
            return u32::MAX;
        }
        let esit = self.max_esit_payload();
        esit.div_ceil(self.interval_uframes as u32)
    }

    /// Validate endpoint configuration invariants.
    pub const fn is_valid(&self) -> bool {
        self.max_packet_size > 0
            && self.burst_size >= 1
            && self.burst_size <= 16
            && self.mult >= 1
            && self.mult <= 3
            && self.interval_uframes > 0
            && self.interval_uframes.is_power_of_two()
            && self.interval_uframes <= 1024
            && self.frame_bytes >= 1
            && self.ring_depth >= 1
            && (self.ring_depth as usize) <= RING_SLOTS
            && self.nominal_bytes_per_interval <= self.max_esit_payload()
    }
}

/// UAC2 asynchronous adaptive clock feedback controller in Q16.16 fixed-point.
///
/// Tracks samples per service interval in Q16.16 format (USB Audio 2.0 §10.14.4.2
/// style) with a bounded deviation clamp and fractional accumulator so integer
/// per-interval sample counts average to the exact feedback rate over time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdaptiveFeedback {
    /// Nominal samples per service interval in Q16.16.
    pub nominal_q16_16: u32,
    /// Current feedback-adjusted samples per service interval in Q16.16.
    pub current_q16_16: u32,
    /// Maximum allowed deviation (+/-) from `nominal_q16_16` in Q16.16.
    pub max_deviation_q16_16: u32,
    /// Fractional accumulator (low 16 bits carried across intervals).
    accumulator_frac: u32,
}

impl AdaptiveFeedback {
    /// Construct from an explicit Q16.16 nominal rate and maximum deviation.
    pub const fn new(nominal_q16_16: u32, max_deviation_q16_16: u32) -> Self {
        Self {
            nominal_q16_16,
            current_q16_16: nominal_q16_16,
            max_deviation_q16_16,
            accumulator_frac: 0,
        }
    }

    /// Construct from an audio sample rate (Hz), service interval (microframes),
    /// and maximum allowed clock drift in parts-per-million (e.g., 5000 ppm = +/-0.5%).
    pub const fn from_sample_rate(
        sample_rate_hz: u32,
        interval_uframes: u16,
        max_drift_ppm: u32,
    ) -> Self {
        let num = (sample_rate_hz as u64)
            .saturating_mul(interval_uframes as u64)
            .saturating_mul(1u64 << 16);
        let nominal = (num / (MICROFRAMES_PER_SEC as u64)) as u32;
        let max_dev = (((nominal as u64).saturating_mul(max_drift_ppm as u64)) / 1_000_000) as u32;
        Self::new(nominal, max_dev)
    }

    /// Apply a device feedback measurement (Q16.16 samples per service interval).
    /// Returns `(applied_q16_16, was_clamped)`.
    pub fn apply_feedback(&mut self, reported_q16_16: u32) -> (u32, bool) {
        let lo = self.nominal_q16_16.saturating_sub(self.max_deviation_q16_16);
        let hi = self.nominal_q16_16.saturating_add(self.max_deviation_q16_16);
        let clamped = reported_q16_16 < lo || reported_q16_16 > hi;
        let applied = reported_q16_16.clamp(lo, hi);
        self.current_q16_16 = applied;
        (applied, clamped)
    }

    /// Advance one service interval and return the exact integer sample count to
    /// transmit/receive for this interval while carrying the fractional remainder.
    pub fn next_interval_samples(&mut self) -> u32 {
        let total = self.accumulator_frac.saturating_add(self.current_q16_16);
        self.accumulator_frac = total & 0xFFFF;
        total >> 16
    }

    /// Reset fractional accumulator (e.g., after an underrun resync).
    pub fn reset_accumulator(&mut self) {
        self.accumulator_frac = 0;
    }
}

/// Lifecycle state of an individual isochronous ring slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Free,
    Queued,
    Completed,
    Missed,
}

/// Descriptor metadata for one scheduled isochronous transfer slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduledSlot {
    pub slot_idx: u8,
    pub stream_id: u8,
    /// Target 14-bit xHCI microframe index.
    pub target_mfindex: u16,
    /// Target 11-bit USB frame ID (`target_mfindex >> 3`).
    pub target_frame_id: u16,
    /// Payload size in bytes scheduled for this transfer.
    pub transfer_bytes: u32,
    pub state: SlotState,
}

impl ScheduledSlot {
    const fn empty() -> Self {
        Self {
            slot_idx: 0,
            stream_id: 0,
            target_mfindex: 0,
            target_frame_id: 0,
            transfer_bytes: 0,
            state: SlotState::Free,
        }
    }
}

/// Jitter, drop, feedback, and underrun telemetry counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IsocTelemetry {
    pub enqueued_transfers: u64,
    pub completed_transfers: u64,
    pub dropped_frames: u64,
    pub underrun_recoveries: u64,
    pub late_completions: u64,
    pub feedback_updates: u64,
    pub feedback_clamps: u64,
    pub last_jitter_uframes: i32,
    pub max_abs_jitter_uframes: u32,
    pub jitter_sum_abs_uframes: u64,
    pub jitter_samples: u64,
}

impl IsocTelemetry {
    pub const fn new() -> Self {
        Self {
            enqueued_transfers: 0,
            completed_transfers: 0,
            dropped_frames: 0,
            underrun_recoveries: 0,
            late_completions: 0,
            feedback_updates: 0,
            feedback_clamps: 0,
            last_jitter_uframes: 0,
            max_abs_jitter_uframes: 0,
            jitter_sum_abs_uframes: 0,
            jitter_samples: 0,
        }
    }

    fn record_jitter(&mut self, jitter_uframes: i32) {
        self.last_jitter_uframes = jitter_uframes;
        let abs_j = jitter_uframes.unsigned_abs();
        if abs_j > self.max_abs_jitter_uframes {
            self.max_abs_jitter_uframes = abs_j;
        }
        self.jitter_sum_abs_uframes = self.jitter_sum_abs_uframes.saturating_add(abs_j as u64);
        self.jitter_samples = self.jitter_samples.saturating_add(1);
        if jitter_uframes > 0 {
            self.late_completions = self.late_completions.saturating_add(1);
        }
    }

    /// Mean absolute jitter in microseconds (integer floor).
    pub const fn mean_abs_jitter_us(&self) -> u32 {
        if self.jitter_samples == 0 {
            return 0;
        }
        ((self.jitter_sum_abs_uframes.saturating_mul(MICROFRAME_US as u64)) / self.jitter_samples)
            as u32
    }
}

/// Errors returned by [`IsocRingScheduler`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedulerError {
    InvalidConfig,
    StreamTableFull,
    BandwidthExceeded {
        requested_uframe_bytes: u32,
        available_uframe_bytes: u32,
        budget_uframe_bytes: u32,
    },
    StreamNotFound,
    NoFeedbackConfigured,
    RingFull,
    SlotNotFound,
}

/// Summary returned by [`IsocRingScheduler::on_sof_tick`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SofTickOutcome {
    pub current_mfindex: u16,
    pub missed_slots: u32,
    pub underrun_recoveries: u32,
    pub replenished_slots: u32,
}

/// Per-stream state inside the scheduler.
#[derive(Clone, Copy, Debug)]
struct IsocStream {
    id: u8,
    config: IsocEndpointConfig,
    reserved_uframe_bytes: u32,
    feedback: Option<AdaptiveFeedback>,
    next_mfindex: u16,
    next_slot_cursor: u8,
    queued_count: u8,
    slots: [ScheduledSlot; RING_SLOTS],
    telemetry: IsocTelemetry,
}

impl IsocStream {
    fn new(
        id: u8,
        config: IsocEndpointConfig,
        reserved_uframe_bytes: u32,
        feedback: Option<AdaptiveFeedback>,
        start_mfindex: u16,
    ) -> Self {
        Self {
            id,
            config,
            reserved_uframe_bytes,
            feedback,
            next_mfindex: start_mfindex & MFINDEX_MASK,
            next_slot_cursor: 0,
            queued_count: 0,
            slots: [ScheduledSlot::empty(); RING_SLOTS],
            telemetry: IsocTelemetry::new(),
        }
    }

    fn compute_transfer_bytes(&mut self) -> u32 {
        let esit = self.config.max_esit_payload();
        if let Some(fb) = &mut self.feedback {
            let samples = fb.next_interval_samples();
            let bytes = samples.saturating_mul(self.config.frame_bytes as u32);
            bytes.min(esit)
        } else {
            self.config.nominal_bytes_per_interval.min(esit)
        }
    }

    fn enqueue_one(&mut self) -> Result<ScheduledSlot, SchedulerError> {
        if self.queued_count >= self.config.ring_depth {
            return Err(SchedulerError::RingFull);
        }
        // Find a free slot starting from next_slot_cursor.
        let mut chosen = None;
        for step in 0..RING_SLOTS {
            let idx = ((self.next_slot_cursor as usize) + step) % RING_SLOTS;
            if self.slots[idx].state == SlotState::Free {
                chosen = Some(idx);
                break;
            }
        }
        let idx = chosen.ok_or(SchedulerError::RingFull)?;
        let target = self.next_mfindex;
        let bytes = self.compute_transfer_bytes();
        let slot = ScheduledSlot {
            slot_idx: idx as u8,
            stream_id: self.id,
            target_mfindex: target,
            target_frame_id: mfindex_to_frame_id(target),
            transfer_bytes: bytes,
            state: SlotState::Queued,
        };
        self.slots[idx] = slot;
        self.next_slot_cursor = ((idx + 1) % RING_SLOTS) as u8;
        self.next_mfindex = mfindex_add(target, self.config.interval_uframes);
        self.queued_count = self.queued_count.saturating_add(1);
        self.telemetry.enqueued_transfers = self.telemetry.enqueued_transfers.saturating_add(1);
        Ok(slot)
    }
}

/// Zero-heap USB UAC2/UVC isochronous microframe ring scheduler.
pub struct IsocRingScheduler {
    speed: UsbSpeed,
    current_mfindex: u16,
    lead_uframes: u16,
    reserved_uframe_bytes: u32,
    streams: [Option<IsocStream>; MAX_ISOC_STREAMS],
    active_streams: usize,
    telemetry: IsocTelemetry,
}

impl IsocRingScheduler {
    /// Create a new scheduler for the given USB link speed.
    pub const fn new(speed: UsbSpeed) -> Self {
        Self {
            speed,
            current_mfindex: 0,
            lead_uframes: DEFAULT_LEAD_UFRAMES,
            reserved_uframe_bytes: 0,
            streams: [None; MAX_ISOC_STREAMS],
            active_streams: 0,
            telemetry: IsocTelemetry::new(),
        }
    }

    /// Create a scheduler with a custom minimum lead time ahead of SOF (in microframes).
    pub const fn with_lead(speed: UsbSpeed, lead_uframes: u16) -> Self {
        let lead = if lead_uframes == 0 { 1 } else { lead_uframes };
        Self {
            speed,
            current_mfindex: 0,
            lead_uframes: lead,
            reserved_uframe_bytes: 0,
            streams: [None; MAX_ISOC_STREAMS],
            active_streams: 0,
            telemetry: IsocTelemetry::new(),
        }
    }

    pub const fn speed(&self) -> UsbSpeed {
        self.speed
    }

    pub const fn current_mfindex(&self) -> u16 {
        self.current_mfindex
    }

    pub const fn active_streams(&self) -> usize {
        self.active_streams
    }

    pub const fn budget_bytes_per_uframe(&self) -> u32 {
        self.speed.periodic_budget_bytes_per_uframe()
    }

    pub const fn reserved_bytes_per_uframe(&self) -> u32 {
        self.reserved_uframe_bytes
    }

    pub const fn available_bytes_per_uframe(&self) -> u32 {
        self.budget_bytes_per_uframe()
            .saturating_sub(self.reserved_uframe_bytes)
    }

    pub const fn telemetry(&self) -> &IsocTelemetry {
        &self.telemetry
    }

    pub fn stream_telemetry(&self, stream_id: u8) -> Option<&IsocTelemetry> {
        self.streams
            .get(stream_id as usize)
            .and_then(|s| s.as_ref())
            .map(|s| &s.telemetry)
    }

    pub fn stream_queued_count(&self, stream_id: u8) -> Option<u8> {
        self.streams
            .get(stream_id as usize)
            .and_then(|s| s.as_ref())
            .map(|s| s.queued_count)
    }

    /// Register an isochronous endpoint if its periodic bandwidth fits within the
    /// link's periodic budget (USB 2.0 HS 80% / USB 3.x SS 90%).
    pub fn register_stream(
        &mut self,
        config: IsocEndpointConfig,
        feedback: Option<AdaptiveFeedback>,
    ) -> Result<u8, SchedulerError> {
        if !config.is_valid() {
            return Err(SchedulerError::InvalidConfig);
        }
        let requested = config.reserved_bytes_per_uframe();
        let budget = self.budget_bytes_per_uframe();
        let available = self.available_bytes_per_uframe();
        if requested > available {
            return Err(SchedulerError::BandwidthExceeded {
                requested_uframe_bytes: requested,
                available_uframe_bytes: available,
                budget_uframe_bytes: budget,
            });
        }
        let slot_id = self
            .streams
            .iter()
            .position(|s| s.is_none())
            .ok_or(SchedulerError::StreamTableFull)?;
        let start_mf = align_mfindex_up(
            mfindex_add(self.current_mfindex, self.lead_uframes),
            config.interval_uframes,
        );
        self.streams[slot_id] = Some(IsocStream::new(
            slot_id as u8,
            config,
            requested,
            feedback,
            start_mf,
        ));
        self.reserved_uframe_bytes = self.reserved_uframe_bytes.saturating_add(requested);
        self.active_streams += 1;
        Ok(slot_id as u8)
    }

    /// Unregister an active stream and release its periodic bandwidth reservation.
    pub fn unregister_stream(&mut self, stream_id: u8) -> Result<(), SchedulerError> {
        let entry = self
            .streams
            .get_mut(stream_id as usize)
            .ok_or(SchedulerError::StreamNotFound)?;
        let stream = entry.take().ok_or(SchedulerError::StreamNotFound)?;
        self.reserved_uframe_bytes = self
            .reserved_uframe_bytes
            .saturating_sub(stream.reserved_uframe_bytes);
        self.active_streams = self.active_streams.saturating_sub(1);
        Ok(())
    }

    /// Update the UAC2 asynchronous adaptive feedback rate (Q16.16 samples per interval).
    /// Returns the clamped Q16.16 rate applied to the stream.
    pub fn update_feedback(
        &mut self,
        stream_id: u8,
        reported_q16_16: u32,
    ) -> Result<u32, SchedulerError> {
        let stream = self
            .streams
            .get_mut(stream_id as usize)
            .and_then(|s| s.as_mut())
            .ok_or(SchedulerError::StreamNotFound)?;
        let fb = stream
            .feedback
            .as_mut()
            .ok_or(SchedulerError::NoFeedbackConfigured)?;
        let (applied, clamped) = fb.apply_feedback(reported_q16_16);
        stream.telemetry.feedback_updates = stream.telemetry.feedback_updates.saturating_add(1);
        self.telemetry.feedback_updates = self.telemetry.feedback_updates.saturating_add(1);
        if clamped {
            stream.telemetry.feedback_clamps = stream.telemetry.feedback_clamps.saturating_add(1);
            self.telemetry.feedback_clamps = self.telemetry.feedback_clamps.saturating_add(1);
        }
        Ok(applied)
    }

    /// Schedule the next microframe transfer slot for a stream.
    pub fn schedule_next(&mut self, stream_id: u8) -> Result<ScheduledSlot, SchedulerError> {
        let stream = self
            .streams
            .get_mut(stream_id as usize)
            .and_then(|s| s.as_mut())
            .ok_or(SchedulerError::StreamNotFound)?;
        let slot = stream.enqueue_one()?;
        self.telemetry.enqueued_transfers = self.telemetry.enqueued_transfers.saturating_add(1);
        Ok(slot)
    }

    /// Mark a queued transfer slot as completed at `actual_mfindex` and record jitter.
    /// Returns signed jitter in microframes (`actual_mfindex - target_mfindex`).
    pub fn complete_slot(
        &mut self,
        stream_id: u8,
        slot_idx: u8,
        actual_mfindex: u16,
    ) -> Result<i32, SchedulerError> {
        let stream = self
            .streams
            .get_mut(stream_id as usize)
            .and_then(|s| s.as_mut())
            .ok_or(SchedulerError::StreamNotFound)?;
        let slot = stream
            .slots
            .get_mut(slot_idx as usize)
            .ok_or(SchedulerError::SlotNotFound)?;
        if slot.state != SlotState::Queued {
            return Err(SchedulerError::SlotNotFound);
        }
        let jitter = mfindex_diff(actual_mfindex, slot.target_mfindex);
        slot.state = SlotState::Free;
        stream.queued_count = stream.queued_count.saturating_sub(1);
        stream.telemetry.completed_transfers =
            stream.telemetry.completed_transfers.saturating_add(1);
        stream.telemetry.record_jitter(jitter);
        self.telemetry.completed_transfers = self.telemetry.completed_transfers.saturating_add(1);
        self.telemetry.record_jitter(jitter);
        Ok(jitter)
    }

    /// Advance the 125 µs microframe SOF clock to `new_mfindex`.
    ///
    /// Detects and retires late/missed queued slots, recovers streams that suffered
    /// underrun by snapping `next_mfindex` ahead of `new_mfindex + lead_uframes`,
    /// and replenishes each active stream up to its configured `ring_depth`.
    pub fn on_sof_tick(&mut self, new_mfindex: u16) -> SofTickOutcome {
        self.current_mfindex = new_mfindex & MFINDEX_MASK;
        let mut outcome = SofTickOutcome {
            current_mfindex: self.current_mfindex,
            missed_slots: 0,
            underrun_recoveries: 0,
            replenished_slots: 0,
        };

        for maybe_stream in self.streams.iter_mut() {
            let Some(stream) = maybe_stream.as_mut() else {
                continue;
            };

            // 1. Retire any queued slots whose target microframe is already in the past.
            let mut stream_missed = 0u32;
            for slot in stream.slots.iter_mut() {
                if slot.state == SlotState::Queued
                    && mfindex_diff(self.current_mfindex, slot.target_mfindex) > 0
                {
                    slot.state = SlotState::Free;
                    stream.queued_count = stream.queued_count.saturating_sub(1);
                    stream_missed += 1;
                }
            }
            if stream_missed > 0 {
                stream.telemetry.dropped_frames = stream
                    .telemetry
                    .dropped_frames
                    .saturating_add(stream_missed as u64);
                self.telemetry.dropped_frames = self
                    .telemetry
                    .dropped_frames
                    .saturating_add(stream_missed as u64);
                outcome.missed_slots += stream_missed;
            }

            // 2. Detect underrun: either the ring drained completely after misses, or
            //    `next_mfindex` fell behind the minimum lead window.
            let min_next = mfindex_add(self.current_mfindex, self.lead_uframes);
            let behind_lead = mfindex_diff(stream.next_mfindex, min_next) < 0;
            if behind_lead {
                let resynced = align_mfindex_up(min_next, stream.config.interval_uframes);
                stream.next_mfindex = resynced;
                if let Some(fb) = &mut stream.feedback {
                    fb.reset_accumulator();
                }
                stream.telemetry.underrun_recoveries =
                    stream.telemetry.underrun_recoveries.saturating_add(1);
                self.telemetry.underrun_recoveries =
                    self.telemetry.underrun_recoveries.saturating_add(1);
                outcome.underrun_recoveries += 1;
            }

            // 3. Replenish queued slots up to `ring_depth`.
            while stream.queued_count < stream.config.ring_depth {
                if stream.enqueue_one().is_ok() {
                    self.telemetry.enqueued_transfers =
                        self.telemetry.enqueued_transfers.saturating_add(1);
                    outcome.replenished_slots += 1;
                } else {
                    break;
                }
            }
        }

        outcome
    }
}

/// Align a 14-bit MFINDEX upward to the next multiple of `interval_uframes` (power of 2).
#[inline]
const fn align_mfindex_up(mfindex: u16, interval_uframes: u16) -> u16 {
    if interval_uframes <= 1 {
        return mfindex & MFINDEX_MASK;
    }
    let mask = interval_uframes - 1;
    mfindex.wrapping_add(mask) & !mask & MFINDEX_MASK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uac2_48k_stereo_cfg() -> IsocEndpointConfig {
        IsocEndpointConfig {
            endpoint_addr: 0x01,
            class: StreamClass::Uac2AudioOut,
            max_packet_size: 48, // up to 12 stereo 16-bit frames per uframe
            burst_size: 1,
            mult: 1,
            interval_uframes: 1, // 125 us
            nominal_bytes_per_interval: 24, // 48 kHz * 4B / 8000 = 24 B/uframe
            frame_bytes: 4,
            ring_depth: 4,
        }
    }

    fn uvc_1080p_hs_cfg() -> IsocEndpointConfig {
        IsocEndpointConfig {
            endpoint_addr: 0x82,
            class: StreamClass::UvcVideoIn,
            max_packet_size: 1024,
            burst_size: 3, // HS high-bandwidth: 3 * 1024 = 3072 B/uframe
            mult: 1,
            interval_uframes: 1,
            nominal_bytes_per_interval: 3072,
            frame_bytes: 1,
            ring_depth: 8,
        }
    }

    #[test]
    fn mfindex_wraparound_arithmetic() {
        assert_eq!(mfindex_diff(0, 0), 0);
        assert_eq!(mfindex_diff(10, 5), 5);
        assert_eq!(mfindex_diff(5, 10), -5);
        assert_eq!(mfindex_diff(0, MFINDEX_MASK), 1);
        assert_eq!(mfindex_diff(MFINDEX_MASK, 0), -1);
        assert_eq!(mfindex_add(MFINDEX_MASK, 1), 0);
        assert_eq!(mfindex_add(MFINDEX_MASK, 4), 3);
        assert_eq!(mfindex_to_frame_id(0x3FFF), 0x7FF);
    }

    #[test]
    fn periodic_bandwidth_budget_hs_80_and_ss_90() {
        let mut hs = IsocRingScheduler::new(UsbSpeed::HighSpeed);
        assert_eq!(hs.budget_bytes_per_uframe(), 6_000); // 80% of 7500

        // First UVC HS stream: 3072 B/uframe -> fits (remaining 2928).
        let s0 = hs.register_stream(uvc_1080p_hs_cfg(), None).unwrap();
        assert_eq!(hs.reserved_bytes_per_uframe(), 3072);
        assert_eq!(hs.available_bytes_per_uframe(), 2928);

        // Second UVC HS stream: 3072 B/uframe -> exceeds 80% budget!
        let err = hs.register_stream(uvc_1080p_hs_cfg(), None).unwrap_err();
        assert_eq!(
            err,
            SchedulerError::BandwidthExceeded {
                requested_uframe_bytes: 3072,
                available_uframe_bytes: 2928,
                budget_uframe_bytes: 6000,
            }
        );

        // Smaller audio stream (48 B/uframe) still fits.
        let s1 = hs.register_stream(uac2_48k_stereo_cfg(), None).unwrap();
        assert_eq!(hs.reserved_bytes_per_uframe(), 3120);

        // Unregistering frees bandwidth cleanly.
        hs.unregister_stream(s0).unwrap();
        assert_eq!(hs.reserved_bytes_per_uframe(), 48);
        hs.unregister_stream(s1).unwrap();
        assert_eq!(hs.reserved_bytes_per_uframe(), 0);

        // SuperSpeed 90% budget: 56,250 B/uframe.
        let mut ss = IsocRingScheduler::new(UsbSpeed::SuperSpeed);
        assert_eq!(ss.budget_bytes_per_uframe(), 56_250);
        let ss_uvc = IsocEndpointConfig {
            endpoint_addr: 0x83,
            class: StreamClass::UvcVideoIn,
            max_packet_size: 1024,
            burst_size: 15,
            mult: 3, // 46,080 B/uframe
            interval_uframes: 1,
            nominal_bytes_per_interval: 46_080,
            frame_bytes: 1,
            ring_depth: 4,
        };
        ss.register_stream(ss_uvc, None).unwrap();
        assert_eq!(ss.available_bytes_per_uframe(), 56_250 - 46_080);
        // Second identical SS stream rejected.
        assert!(matches!(
            ss.register_stream(ss_uvc, None),
            Err(SchedulerError::BandwidthExceeded { .. })
        ));
    }

    #[test]
    fn microframe_sof_pacing_and_jitter_telemetry() {
        let mut sched = IsocRingScheduler::with_lead(UsbSpeed::HighSpeed, 8);
        let cfg = IsocEndpointConfig {
            interval_uframes: 2, // 250 us pacing
            ring_depth: 4,
            ..uac2_48k_stereo_cfg()
        };
        let sid = sched.register_stream(cfg, None).unwrap();

        let s0 = sched.schedule_next(sid).unwrap();
        let s1 = sched.schedule_next(sid).unwrap();
        let s2 = sched.schedule_next(sid).unwrap();
        assert_eq!(s0.target_mfindex, 8);
        assert_eq!(s1.target_mfindex, 10);
        assert_eq!(s2.target_mfindex, 12);
        assert_eq!(s0.target_frame_id, 1);

        // Complete s0 on time (jitter 0), s1 1 uframe late (+1), s2 1 uframe early (-1).
        assert_eq!(sched.complete_slot(sid, s0.slot_idx, 8).unwrap(), 0);
        assert_eq!(sched.complete_slot(sid, s1.slot_idx, 11).unwrap(), 1);
        assert_eq!(sched.complete_slot(sid, s2.slot_idx, 11).unwrap(), -1);

        let t = sched.telemetry();
        assert_eq!(t.completed_transfers, 3);
        assert_eq!(t.late_completions, 1);
        assert_eq!(t.max_abs_jitter_uframes, 1);
        assert_eq!(t.jitter_samples, 3);
        // Mean abs jitter = (0 + 1 + 1) * 125 / 3 = 83 us.
        assert_eq!(t.mean_abs_jitter_us(), 83);
    }

    #[test]
    fn uac2_adaptive_feedback_clock_adjustment_and_clamping() {
        let mut sched = IsocRingScheduler::new(UsbSpeed::HighSpeed);
        // 44.1 kHz stereo 16-bit PCM at 125 us interval:
        // 44100 / 8000 = 5.5125 samples/uframe -> Q16.16 = 361267.
        let fb = AdaptiveFeedback::from_sample_rate(44_100, 1, 5_000); // +/-0.5%
        let sid = sched.register_stream(uac2_48k_stereo_cfg(), Some(fb)).unwrap();

        // Over 80 microframes, average samples/uframe should closely match 5.5125 (~441 samples).
        let mut total_bytes = 0u32;
        for i in 0..80u16 {
            let slot = sched.schedule_next(sid).unwrap();
            total_bytes += slot.transfer_bytes;
            sched.complete_slot(sid, slot.slot_idx, slot.target_mfindex).unwrap();
            let _ = i;
        }
        let total_samples = total_bytes / 4;
        assert!((440..=442).contains(&total_samples), "got {}", total_samples);

        // Apply a small valid drift (+0.2%): should NOT clamp.
        let faster = fb.nominal_q16_16 + (fb.max_deviation_q16_16 / 2);
        let applied = sched.update_feedback(sid, faster).unwrap();
        assert_eq!(applied, faster);
        assert_eq!(sched.telemetry().feedback_updates, 1);
        assert_eq!(sched.telemetry().feedback_clamps, 0);

        // Apply an extreme rogue feedback (+50%): MUST clamp to nominal + max_dev.
        let rogue = fb.nominal_q16_16 + (fb.nominal_q16_16 / 2);
        let clamped = sched.update_feedback(sid, rogue).unwrap();
        assert_eq!(clamped, fb.nominal_q16_16 + fb.max_deviation_q16_16);
        assert_eq!(sched.telemetry().feedback_updates, 2);
        assert_eq!(sched.telemetry().feedback_clamps, 1);
    }

    #[test]
    fn missed_frame_drop_and_underrun_recovery_across_wraparound() {
        let mut sched = IsocRingScheduler::with_lead(UsbSpeed::HighSpeed, 4);
        let sid = sched.register_stream(uac2_48k_stereo_cfg(), None).unwrap();

        // Initial SOF tick near the 14-bit wraparound boundary.
        let init = sched.on_sof_tick(MFINDEX_MASK - 2);
        assert_eq!(init.replenished_slots, 4);
        assert_eq!(sched.stream_queued_count(sid), Some(4));

        // Stall the host for 32 microframes across the 16384 wrap boundary!
        // All 4 queued slots are now in the past and must be dropped & recovered.
        let stalled_mf = mfindex_add(MFINDEX_MASK - 2, 32);
        let rec = sched.on_sof_tick(stalled_mf);
        assert_eq!(rec.missed_slots, 4);
        assert_eq!(rec.underrun_recoveries, 1);
        assert_eq!(rec.replenished_slots, 4);
        assert_eq!(sched.stream_queued_count(sid), Some(4));

        let t = sched.telemetry();
        assert_eq!(t.dropped_frames, 4);
        assert_eq!(t.underrun_recoveries, 1);
    }

    #[test]
    fn invalid_config_rejected() {
        let mut sched = IsocRingScheduler::new(UsbSpeed::HighSpeed);
        let mut bad = uac2_48k_stereo_cfg();
        bad.interval_uframes = 3; // not power of two
        assert_eq!(
            sched.register_stream(bad, None),
            Err(SchedulerError::InvalidConfig)
        );
        bad.interval_uframes = 1;
        bad.max_packet_size = 0;
        assert_eq!(
            sched.register_stream(bad, None),
            Err(SchedulerError::InvalidConfig)
        );
    }
}
