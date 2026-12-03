// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Unified live NVMe I/O pipeline for `sexdrive` (`no_std`, zero-heap).
//!
//! Wires together:
//! - [`io_uring_sched::IoScheduler`]: 4-priority starvation-free lock-free ring
//!   scheduler with adjacent-LBA coalescing.
//! - [`wear_level_trim::TrimCoalescer`]: contiguous/overlapping range coalescer
//!   with flash erase-block alignment and foreground-I/O pause/rate-limiting.
//! - [`wear_level_trim::ThermalThrottleAdvisor`] + [`health::SmartHealth`]:
//!   composite temperature, SMART wear, critical-warning, and media-error
//!   queue-depth capping with cool-down hysteresis.
//!
//! Designed to compile both inside `apps/sexdrive` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

#[cfg(not(test))]
use crate::{health, io_uring_sched, wear_level_trim};

#[cfg(test)]
#[path = "health.rs"]
#[allow(dead_code)]
mod health;

#[cfg(test)]
#[path = "io_uring_sched.rs"]
#[allow(dead_code)]
mod io_uring_sched;

#[cfg(test)]
#[path = "wear_level_trim.rs"]
#[allow(dead_code)]
mod wear_level_trim;

#[allow(unused_imports)]
pub use health::{HealthStatus, SmartHealth, SMART_LOG_PAGE_BYTES};
#[allow(unused_imports)]
pub use io_uring_sched::{
    IoCompletion, IoOp, IoPriority, IoRequest, IoScheduler, IoTelemetry, SchedulerConfig,
    DEFAULT_RING_CAPACITY,
};
#[allow(unused_imports)]
pub use wear_level_trim::{
    IoActivity, QueueDepthAdvice, ThermalThrottleAdvisor, ThrottleLevel, TrimCoalescer, TrimConfig,
    TrimRange, TrimTelemetry, DEFAULT_HYSTERESIS_C, MAX_TRIM_RANGES,
};

/// Aggregate runtime telemetry reported by [`NvmePipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NvmePipelineStats {
    /// Total I/O requests dispatched by the pipeline.
    pub dispatched_ios: u64,
    /// Total adjacent-LBA I/O requests merged by the scheduler.
    pub coalesced_ios: u64,
    /// Total erase-block-aligned TRIM ranges issued.
    pub trims_issued: u64,
    /// Number of `dispatch_batch` cycles executed while queue depth was throttled.
    pub throttled_cycles: u64,
    /// Current effective maximum queue depth enforced by the pipeline.
    pub effective_qd: u32,
}

impl NvmePipelineStats {
    pub const fn new(effective_qd: u32) -> Self {
        Self {
            dispatched_ios: 0,
            coalesced_ios: 0,
            trims_issued: 0,
            throttled_cycles: 0,
            effective_qd,
        }
    }
}

/// Outcome of a single [`NvmePipeline::dispatch_batch`] scheduling cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchBatchResult {
    /// Number of I/O requests written into `io_out`.
    pub ios_dispatched: usize,
    /// Number of aligned TRIM ranges written into `trim_out`.
    pub trims_dispatched: usize,
    /// Effective queue-depth cap applied during this cycle.
    pub effective_qd: u32,
    /// `true` if queue depth was capped below `max_queue_depth`.
    pub throttled: bool,
    /// `true` if background TRIM was paused (active interactive/realtime burst
    /// or thermal/SMART throttle policy).
    pub trim_paused: bool,
}

/// Unified NVMe I/O scheduler, wear-level TRIM coalescer, and thermal/SMART
/// queue-depth governor (`no_std`, zero-heap).
pub struct NvmePipeline<
    const RING_CAP: usize = DEFAULT_RING_CAPACITY,
    const TRIM_CAP: usize = MAX_TRIM_RANGES,
> {
    scheduler: IoScheduler<RING_CAP>,
    trim_coalescer: TrimCoalescer<TRIM_CAP>,
    thermal_advisor: ThermalThrottleAdvisor,
    max_queue_depth: u32,
    current_advice: QueueDepthAdvice,
    health_status: HealthStatus,
    stats: NvmePipelineStats,
}

impl<const RING_CAP: usize, const TRIM_CAP: usize> NvmePipeline<RING_CAP, TRIM_CAP> {
    /// Creates a new pipeline for a controller with `max_queue_depth` I/O slots
    /// using default scheduler, TRIM, and thermal-hysteresis settings.
    pub const fn new(max_queue_depth: u32) -> Self {
        Self::with_config(
            max_queue_depth,
            SchedulerConfig::default_config(),
            TrimConfig::default_config(),
            DEFAULT_HYSTERESIS_C,
        )
    }

    /// Creates a new pipeline with explicit scheduler, TRIM, and hysteresis settings.
    pub const fn with_config(
        max_queue_depth: u32,
        sched_config: SchedulerConfig,
        trim_config: TrimConfig,
        hysteresis_c: i32,
    ) -> Self {
        let cap = if max_queue_depth == 0 {
            1
        } else {
            max_queue_depth
        };
        let initial_advice = QueueDepthAdvice {
            recommended_depth: cap,
            level: ThrottleLevel::None,
            pause_background_trim: false,
            thermal_limited: false,
            media_error_limited: false,
        };
        Self {
            scheduler: IoScheduler::with_config(sched_config),
            trim_coalescer: TrimCoalescer::with_config(trim_config),
            thermal_advisor: ThermalThrottleAdvisor::with_hysteresis(cap, hysteresis_c),
            max_queue_depth: cap,
            current_advice: initial_advice,
            health_status: HealthStatus::Healthy,
            stats: NvmePipelineStats::new(cap),
        }
    }

    /// Submits an I/O request into the lock-free ingress ring.
    pub fn submit_io(&mut self, req: IoRequest) -> Result<(), IoRequest> {
        self.scheduler.submit(req)
    }

    /// Queues a freed LBA range `[lba, lba + sector_count)` for coalesced,
    /// erase-block-aligned background TRIM.
    pub fn queue_trim(&mut self, lba: u64, sector_count: u64) -> bool {
        self.trim_coalescer.add_range(lba, sector_count)
    }

    /// Updates thermal, wear, and media-error throttling state from a decoded
    /// NVMe SMART / Health log page (`LID 0x02`).
    pub fn update_smart_telemetry(&mut self, smart: &SmartHealth) -> QueueDepthAdvice {
        let mut advice = self.thermal_advisor.advise(
            smart.composite_temp_celsius,
            smart.media_errors,
            smart.critical_warning,
        );

        // Fold SMART wear / spare degradation from `health.rs` into the QD cap
        // even when composite temperature and media_errors look nominal.
        let wear_critical =
            smart.percentage_used >= health::WEAR_CRITICAL_PCT || smart.spare_below_threshold();
        let wear_warning = !wear_critical && smart.status() == HealthStatus::WearWarning;

        if wear_critical {
            advice.recommended_depth = 1;
            advice.level = ThrottleLevel::Emergency;
            advice.pause_background_trim = true;
            advice.media_error_limited = true;
        } else if wear_warning {
            let moderate_cap = (self.max_queue_depth / 2).max(1);
            if advice.recommended_depth > moderate_cap {
                advice.recommended_depth = moderate_cap;
            }
            if advice.level < ThrottleLevel::Moderate {
                advice.level = ThrottleLevel::Moderate;
            }
            advice.pause_background_trim = true;
            advice.media_error_limited = true;
        }

        self.current_advice = advice;
        self.health_status = smart.status();
        self.stats.effective_qd = advice.recommended_depth;
        advice
    }

    /// Convenience helper that parses a raw 512-byte NVMe SMART log page and
    /// applies it via [`Self::update_smart_telemetry`].
    pub fn update_smart_log_page(
        &mut self,
        page: &[u8; SMART_LOG_PAGE_BYTES],
    ) -> QueueDepthAdvice {
        let smart = SmartHealth::parse_log_page(page);
        self.update_smart_telemetry(&smart)
    }

    /// Runs one scheduling cycle at `now_tick` given `in_flight` commands
    /// already active on the controller.
    ///
    /// - Enforces the current dynamic thermal/SMART queue-depth cap.
    /// - Prioritizes `RealtimeRead` and `InteractiveRead` over `SyncWrite` and
    ///   `BackgroundBulk`, while preserving starvation-free aging and
    ///   adjacent-LBA coalescing.
    /// - Automatically pauses background TRIM during active realtime or
    ///   interactive bursts, or whenever thermal/SMART policy requests it.
    pub fn dispatch_batch(
        &mut self,
        now_tick: u64,
        in_flight: u32,
        io_out: &mut [IoRequest],
        trim_out: &mut [TrimRange],
    ) -> DispatchBatchResult {
        self.scheduler.drain_submissions();

        let effective_qd = self
            .current_advice
            .recommended_depth
            .clamp(1, self.max_queue_depth);
        self.stats.effective_qd = effective_qd;
        let throttled =
            effective_qd < self.max_queue_depth || self.current_advice.level > ThrottleLevel::None;

        if throttled {
            self.stats.throttled_cycles = self.stats.throttled_cycles.saturating_add(1);
        }

        let qd_budget = effective_qd.saturating_sub(in_flight) as usize;
        let io_limit = qd_budget.min(io_out.len());

        let mut ios_dispatched = 0usize;
        let mut realtime_dispatched = 0u32;
        let mut interactive_dispatched = 0u32;

        while ios_dispatched < io_limit {
            let Some(req) = self.scheduler.dispatch_next(now_tick) else {
                break;
            };
            match req.priority {
                IoPriority::RealtimeRead => {
                    realtime_dispatched = realtime_dispatched.saturating_add(1);
                }
                IoPriority::InteractiveRead => {
                    interactive_dispatched = interactive_dispatched.saturating_add(1);
                }
                IoPriority::SyncWrite | IoPriority::BackgroundBulk => {}
            }
            io_out[ios_dispatched] = req;
            ios_dispatched += 1;
        }

        let remaining_interactive = self.scheduler.interactive_pending();
        let interactive_burst =
            realtime_dispatched > 0 || interactive_dispatched > 0 || remaining_interactive > 0;
        let trim_paused = self.current_advice.pause_background_trim || interactive_burst;

        let trim_slot_budget = qd_budget.saturating_sub(ios_dispatched);
        let trims_dispatched = if trim_paused || trim_slot_budget == 0 || trim_out.is_empty() {
            0
        } else {
            let trim_limit = trim_slot_budget.min(trim_out.len());
            let activity = IoActivity {
                realtime_in_flight: realtime_dispatched,
                interactive_in_flight: interactive_dispatched.saturating_add(remaining_interactive),
                now_tick,
            };
            self.trim_coalescer
                .drain_aligned_batch(activity, &mut trim_out[..trim_limit])
        };

        let sched_tel = self.scheduler.telemetry();
        let trim_tel = self.trim_coalescer.telemetry();
        self.stats.dispatched_ios = sched_tel.dispatched_total;
        self.stats.coalesced_ios = sched_tel.coalesced_merges;
        self.stats.trims_issued = trim_tel.ranges_emitted;

        DispatchBatchResult {
            ios_dispatched,
            trims_dispatched,
            effective_qd,
            throttled,
            trim_paused,
        }
    }

    /// Records a completed I/O request into the scheduler's completion ring.
    pub fn complete_io(
        &mut self,
        req: &IoRequest,
        status: u16,
        completed_us: u64,
    ) -> Result<(), IoCompletion> {
        self.scheduler.complete(req, status, completed_us)
    }

    /// Pops the next completed I/O entry from the lock-free completion ring.
    #[inline]
    pub fn poll_completion(&self) -> Option<IoCompletion> {
        self.scheduler.poll_completion()
    }

    /// Returns a snapshot of aggregate pipeline statistics.
    #[inline]
    pub const fn stats(&self) -> NvmePipelineStats {
        self.stats
    }

    /// Returns the most recent thermal/SMART queue-depth advice.
    #[inline]
    pub const fn current_advice(&self) -> QueueDepthAdvice {
        self.current_advice
    }

    /// Returns the most recent classified SMART health status.
    #[inline]
    pub const fn health_status(&self) -> HealthStatus {
        self.health_status
    }

    /// Configured hardware maximum queue depth.
    #[inline]
    pub const fn max_queue_depth(&self) -> u32 {
        self.max_queue_depth
    }

    /// Detailed underlying I/O scheduler telemetry.
    #[inline]
    pub const fn scheduler_telemetry(&self) -> IoTelemetry {
        self.scheduler.telemetry()
    }

    /// Detailed underlying TRIM coalescer telemetry.
    #[inline]
    pub const fn trim_telemetry(&self) -> TrimTelemetry {
        self.trim_coalescer.telemetry()
    }

    /// Total I/O requests currently waiting in the submission ring or staging table.
    #[inline]
    pub fn pending_ios(&self) -> usize {
        self.scheduler.sq_len() + self.scheduler.pending_len()
    }

    /// Number of coalesced TRIM ranges still pending in the coalescer.
    #[inline]
    pub const fn pending_trims(&self) -> usize {
        self.trim_coalescer.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u16_le(page: &mut [u8; SMART_LOG_PAGE_BYTES], offset: usize, val: u16) {
        page[offset..offset + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn put_u128_le(page: &mut [u8; SMART_LOG_PAGE_BYTES], offset: usize, val: u128) {
        page[offset..offset + 16].copy_from_slice(&val.to_le_bytes());
    }

    fn smart_page(temp_c: i32, wear_pct: u8, media_errors: u64, crit_warn: u8) -> [u8; 512] {
        let mut page = [0u8; 512];
        page[0] = crit_warn;
        let kelvin = (temp_c + health::KELVIN_ZERO_C) as u16;
        put_u16_le(&mut page, 1, kelvin);
        page[3] = 100; // available_spare
        page[4] = 10; // available_spare_threshold
        page[5] = wear_pct;
        put_u128_le(&mut page, 160, media_errors as u128);
        page
    }

    fn mk_io(id: u64, op: IoOp, prio: IoPriority, lba: u64, sectors: u32, tick: u64) -> IoRequest {
        IoRequest::new(id, 1, op, prio, lba, sectors, tick, tick * 100)
    }

    fn empty_io_buf<const N: usize>() -> [IoRequest; N] {
        [IoRequest::new(0, 0, IoOp::Read, IoPriority::BackgroundBulk, 0, 0, 0, 0); N]
    }

    #[test]
    fn interactive_priority_and_lba_coalescing_end_to_end() {
        let mut pipe: NvmePipeline<32, 32> = NvmePipeline::new(16);

        // Submit background bulk first, then sequential adjacent interactive reads,
        // then a realtime read and a sync write.
        pipe.submit_io(mk_io(1, IoOp::Read, IoPriority::BackgroundBulk, 5000, 8, 1))
            .unwrap();
        pipe.submit_io(mk_io(2, IoOp::Read, IoPriority::InteractiveRead, 100, 8, 1))
            .unwrap();
        pipe.submit_io(mk_io(3, IoOp::Read, IoPriority::InteractiveRead, 108, 8, 1))
            .unwrap();
        pipe.submit_io(mk_io(4, IoOp::Read, IoPriority::InteractiveRead, 116, 8, 1))
            .unwrap();
        pipe.submit_io(mk_io(5, IoOp::Write, IoPriority::SyncWrite, 8000, 16, 1))
            .unwrap();
        pipe.submit_io(mk_io(6, IoOp::Read, IoPriority::RealtimeRead, 2000, 4, 1))
            .unwrap();

        let mut io_out = empty_io_buf::<16>();
        let mut trim_out = [TrimRange::EMPTY; 8];

        let res = pipe.dispatch_batch(1, 0, &mut io_out, &mut trim_out);
        // 6 submitted -> 3 adjacent interactive reads merged into 1 => 4 dispatched
        assert_eq!(res.ios_dispatched, 4);
        assert_eq!(res.trims_dispatched, 0);
        assert!(!res.throttled);
        assert_eq!(res.effective_qd, 16);

        // Strict priority ordering: RealtimeRead -> coalesced InteractiveRead -> SyncWrite -> BackgroundBulk
        assert_eq!(io_out[0].id, 6);
        assert_eq!(io_out[0].priority, IoPriority::RealtimeRead);

        assert_eq!(io_out[1].id, 2);
        assert_eq!(io_out[1].priority, IoPriority::InteractiveRead);
        assert_eq!(io_out[1].lba, 100);
        assert_eq!(io_out[1].sector_count, 24);
        assert_eq!(io_out[1].coalesced_count, 3);

        assert_eq!(io_out[2].id, 5);
        assert_eq!(io_out[2].priority, IoPriority::SyncWrite);

        assert_eq!(io_out[3].id, 1);
        assert_eq!(io_out[3].priority, IoPriority::BackgroundBulk);

        // Verify pipeline stats
        let stats = pipe.stats();
        assert_eq!(stats.dispatched_ios, 4);
        assert_eq!(stats.coalesced_ios, 2);
        assert_eq!(stats.trims_issued, 0);
        assert_eq!(stats.throttled_cycles, 0);
        assert_eq!(stats.effective_qd, 16);

        // Verify completion round-trip
        pipe.complete_io(&io_out[1], 0, 250).unwrap();
        let cqe = pipe.poll_completion().unwrap();
        assert_eq!(cqe.id, 2);
        assert_eq!(cqe.sectors_completed, 24);
        assert_eq!(cqe.coalesced_count, 3);
        assert_eq!(cqe.latency_us, 150);
    }

    #[test]
    fn thermal_qd_throttling_on_high_smart_temp_and_cooldown_recovery() {
        let mut pipe: NvmePipeline<32, 32> = NvmePipeline::new(16);

        // Cool SMART baseline (42 C): full QD 16
        let cool = SmartHealth::parse_log_page(&smart_page(42, 10, 0, 0));
        let adv0 = pipe.update_smart_telemetry(&cool);
        assert_eq!(adv0.recommended_depth, 16);
        assert_eq!(pipe.health_status(), HealthStatus::Healthy);
        assert_eq!(pipe.stats().effective_qd, 16);

        // Queue 12 disjoint background reads + 2 aligned TRIM ranges
        for i in 0..12u64 {
            pipe.submit_io(mk_io(
                100 + i,
                IoOp::Read,
                IoPriority::BackgroundBulk,
                i * 100,
                8,
                10,
            ))
            .unwrap();
        }
        assert!(pipe.queue_trim(0, 4096));

        // Drive heats to 75 C (Severe -> 25% of 16 = QD 4, TRIM paused)
        let hot = SmartHealth::parse_log_page(&smart_page(75, 10, 0, 0));
        let adv_hot = pipe.update_smart_telemetry(&hot);
        assert_eq!(adv_hot.recommended_depth, 4);
        assert_eq!(adv_hot.level, ThrottleLevel::Severe);
        assert!(adv_hot.pause_background_trim);
        assert_eq!(pipe.health_status(), HealthStatus::ThermalWarning);

        let mut io_out = empty_io_buf::<16>();
        let mut trim_out = [TrimRange::EMPTY; 8];

        // Dispatch with 0 in-flight -> capped at 4 I/Os, 0 TRIMs
        let r1 = pipe.dispatch_batch(10, 0, &mut io_out, &mut trim_out);
        assert_eq!(r1.ios_dispatched, 4);
        assert_eq!(r1.trims_dispatched, 0);
        assert_eq!(r1.effective_qd, 4);
        assert!(r1.throttled);
        assert!(r1.trim_paused);

        // Dispatch with 3 already in-flight -> only 1 slot available under QD 4
        let r2 = pipe.dispatch_batch(11, 3, &mut io_out, &mut trim_out);
        assert_eq!(r2.ios_dispatched, 1);
        assert_eq!(r2.trims_dispatched, 0);
        assert!(r2.throttled);

        // Critical 80 C -> Emergency QD 1
        let crit = SmartHealth::parse_log_page(&smart_page(80, 10, 0, 0));
        let adv_crit = pipe.update_smart_telemetry(&crit);
        assert_eq!(adv_crit.recommended_depth, 1);
        assert_eq!(adv_crit.level, ThrottleLevel::Emergency);
        assert_eq!(pipe.health_status(), HealthStatus::Critical);

        let r3 = pipe.dispatch_batch(12, 0, &mut io_out, &mut trim_out);
        assert_eq!(r3.ios_dispatched, 1);
        assert_eq!(r3.effective_qd, 1);
        assert!(r3.throttled);

        // Stats reflect 3 throttled cycles and 6 dispatched I/Os so far
        assert_eq!(pipe.stats().throttled_cycles, 3);
        assert_eq!(pipe.stats().dispatched_ios, 6);
        assert_eq!(pipe.stats().effective_qd, 1);

        // Cool back down to 50 C -> full QD 16 restored, remaining 6 I/Os + TRIM drain
        let recovered = pipe.update_smart_log_page(&smart_page(50, 10, 0, 0));
        assert_eq!(recovered.recommended_depth, 16);
        assert!(!recovered.pause_background_trim);

        let r4 = pipe.dispatch_batch(20, 0, &mut io_out, &mut trim_out);
        assert_eq!(r4.ios_dispatched, 6);
        assert_eq!(r4.trims_dispatched, 1);
        assert_eq!(trim_out[0], TrimRange::new(0, 4096));
        assert!(!r4.throttled);
        assert!(!r4.trim_paused);
        assert_eq!(pipe.stats().throttled_cycles, 3);
        assert_eq!(pipe.stats().dispatched_ios, 12);
        assert_eq!(pipe.stats().trims_issued, 1);
        assert_eq!(pipe.stats().effective_qd, 16);
    }

    #[test]
    fn trim_pauses_during_realtime_and_interactive_bursts_then_drains_on_idle() {
        let mut pipe: NvmePipeline<32, 32> = NvmePipeline::new(16);

        // Queue contiguous freed ranges that coalesce into 2 full erase blocks [2048..6144)
        // plus unaligned edges [100..2048) and [6144..6500), and another aligned block [8192..10240).
        assert!(pipe.queue_trim(100, 3000));
        assert!(pipe.queue_trim(3100, 3400));
        assert!(pipe.queue_trim(8192, 2048));

        let mut io_out = empty_io_buf::<16>();
        let mut trim_out = [TrimRange::EMPTY; 8];

        // Cycle 1: Active RealtimeRead -> TRIM must be paused
        pipe.submit_io(mk_io(1, IoOp::Read, IoPriority::RealtimeRead, 400, 8, 1))
            .unwrap();
        let r1 = pipe.dispatch_batch(1, 0, &mut io_out, &mut trim_out);
        assert_eq!(r1.ios_dispatched, 1);
        assert_eq!(r1.trims_dispatched, 0);
        assert!(r1.trim_paused);
        assert_eq!(pipe.stats().trims_issued, 0);

        // Cycle 2: Active InteractiveRead burst -> TRIM still paused
        pipe.submit_io(mk_io(2, IoOp::Read, IoPriority::InteractiveRead, 900, 8, 2))
            .unwrap();
        let r2 = pipe.dispatch_batch(2, 0, &mut io_out, &mut trim_out);
        assert_eq!(r2.ios_dispatched, 1);
        assert_eq!(r2.trims_dispatched, 0);
        assert!(r2.trim_paused);
        assert_eq!(pipe.stats().trims_issued, 0);

        // Cycle 3: Idle (no foreground I/O) -> aligned TRIM ranges drain immediately
        let r3 = pipe.dispatch_batch(3, 0, &mut io_out, &mut trim_out);
        assert_eq!(r3.ios_dispatched, 0);
        assert_eq!(r3.trims_dispatched, 2);
        assert!(!r3.trim_paused);
        assert_eq!(trim_out[0], TrimRange::new(2048, 4096));
        assert_eq!(trim_out[1], TrimRange::new(8192, 2048));

        // Unaligned head/tail fragments remain pending (never over-trimmed)
        assert_eq!(pipe.pending_trims(), 2);
        assert_eq!(pipe.stats().trims_issued, 2);
        assert_eq!(pipe.trim_telemetry().sectors_trimmed, 4096 + 2048);
    }

    #[test]
    fn smart_wear_and_media_errors_cap_qd_and_track_stats() {
        let mut pipe: NvmePipeline<32, 32> = NvmePipeline::new(16);

        // 85% wear on a cool drive -> WearWarning caps QD to Moderate (50% = 8) & pauses TRIM
        let wear_adv = pipe.update_smart_log_page(&smart_page(40, 85, 0, 0));
        assert_eq!(pipe.health_status(), HealthStatus::WearWarning);
        assert_eq!(wear_adv.recommended_depth, 8);
        assert!(wear_adv.pause_background_trim);
        assert_eq!(pipe.stats().effective_qd, 8);

        // 1 media error on a cool drive -> Severe cap <= 4
        let media_adv = pipe.update_smart_log_page(&smart_page(40, 20, 1, 0));
        assert_eq!(pipe.health_status(), HealthStatus::Critical);
        assert_eq!(media_adv.recommended_depth, 4);
        assert!(media_adv.pause_background_trim);
        assert!(media_adv.media_error_limited);

        // 100% wear -> Emergency QD 1
        let eol_adv = pipe.update_smart_log_page(&smart_page(40, 100, 0, 0));
        assert_eq!(pipe.health_status(), HealthStatus::Critical);
        assert_eq!(eol_adv.recommended_depth, 1);
        assert_eq!(eol_adv.level, ThrottleLevel::Emergency);
        assert!(eol_adv.pause_background_trim);
        assert_eq!(pipe.stats().effective_qd, 1);
    }
}
