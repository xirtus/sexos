// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Lock-free fixed-capacity submission/completion ring I/O scheduler for
//! `sexdrive` (`no_std`, zero-heap).
//!
//! Features:
//! - Lock-free SPSC fixed-capacity submission and completion rings backed by
//!   `AtomicU32` head/tail indices.
//! - Four I/O priority classes: `RealtimeRead`, `InteractiveRead`,
//!   `SyncWrite`, and `BackgroundBulk`.
//! - Starvation-free aging: pending lower-priority requests promote one tier
//!   per `promote_interval_ticks` so background bulk I/O never starves under
//!   sustained realtime/interactive load.
//! - Adjacent-LBA sequential request coalescing for matching `(nsid, op)`
//!   requests up to `max_coalesce_sectors`.
//! - Per-priority and aggregate latency/IOPS telemetry counters.
//!
//! Designed to compile both inside `apps/sexdrive` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, Ordering};

/// Default power-of-two capacity for the lock-free submission and completion rings.
pub const DEFAULT_RING_CAPACITY: usize = 64;

/// Maximum pending requests held in the scheduler's priority staging table.
pub const MAX_PENDING_REQUESTS: usize = 64;

/// Default maximum sector count for a single coalesced request (256 * 512B = 128 KiB).
pub const DEFAULT_MAX_COALESCE_SECTORS: u32 = 256;

/// Default ticks before a waiting request promotes by one priority tier.
pub const DEFAULT_PROMOTE_INTERVAL_TICKS: u64 = 16;

/// Number of priority classes.
pub const PRIORITY_CLASS_COUNT: usize = 4;

/// Block I/O operation kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IoOp {
    Read,
    Write,
    Flush,
    Trim,
}

/// I/O scheduling priority class, ordered from highest (0) to lowest (3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum IoPriority {
    /// Latency-critical audio/compositor/kernel-paging reads.
    RealtimeRead = 0,
    /// Foreground UI/shell/app interactive reads.
    InteractiveRead = 1,
    /// Synchronous metadata/journal/fsync writes.
    SyncWrite = 2,
    /// Background indexing, scrubbing, and bulk transfers.
    BackgroundBulk = 3,
}

impl IoPriority {
    /// Numeric index `0..4` suitable for fixed-size telemetry arrays.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Promotes the priority by `tiers` levels toward `RealtimeRead`.
    #[inline]
    pub const fn promote_by(self, tiers: u8) -> Self {
        let rank = (self as u8).saturating_sub(tiers);
        match rank {
            0 => Self::RealtimeRead,
            1 => Self::InteractiveRead,
            2 => Self::SyncWrite,
            _ => Self::BackgroundBulk,
        }
    }

    /// Returns the higher-urgency of two priorities (lower numeric rank).
    #[inline]
    pub const fn max_urgency(self, other: Self) -> Self {
        if (self as u8) <= (other as u8) {
            self
        } else {
            other
        }
    }

    /// True if this class is latency-sensitive interactive or realtime I/O.
    #[inline]
    pub const fn is_interactive(self) -> bool {
        matches!(self, Self::RealtimeRead | Self::InteractiveRead)
    }
}

/// Submission queue entry describing a logical block I/O request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoRequest {
    /// Caller-assigned request identifier.
    pub id: u64,
    /// NVMe namespace ID (typically 1).
    pub nsid: u32,
    /// Operation kind.
    pub op: IoOp,
    /// Base priority class assigned by the caller.
    pub priority: IoPriority,
    /// Starting logical block address (sector index).
    pub lba: u64,
    /// Number of logical sectors to transfer.
    pub sector_count: u32,
    /// Monotonic scheduler tick when the request was submitted.
    pub submitted_tick: u64,
    /// Monotonic microsecond timestamp when the request was submitted.
    pub submitted_us: u64,
    /// Number of original requests merged into this entry (1 = unmerged).
    pub coalesced_count: u16,
}

impl IoRequest {
    /// Constructs a new unmerged I/O request.
    #[inline]
    pub const fn new(
        id: u64,
        nsid: u32,
        op: IoOp,
        priority: IoPriority,
        lba: u64,
        sector_count: u32,
        submitted_tick: u64,
        submitted_us: u64,
    ) -> Self {
        Self {
            id,
            nsid,
            op,
            priority,
            lba,
            sector_count,
            submitted_tick,
            submitted_us,
            coalesced_count: 1,
        }
    }

    /// Exclusive end LBA (`lba + sector_count`), saturating on overflow.
    #[inline]
    pub const fn end_lba(&self) -> u64 {
        self.lba.saturating_add(self.sector_count as u64)
    }
}

/// Completion queue entry returned after a request finishes on the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoCompletion {
    /// Identifier of the completed (or leading coalesced) request.
    pub id: u64,
    /// Base priority of the completed request.
    pub priority: IoPriority,
    /// NVMe completion status code (`0` = success).
    pub status: u16,
    /// Sectors transferred.
    pub sectors_completed: u32,
    /// End-to-end latency in microseconds.
    pub latency_us: u64,
    /// Number of original requests satisfied by this completion.
    pub coalesced_count: u16,
}

/// Lock-free single-producer / single-consumer fixed-capacity ring buffer.
///
/// `N` MUST be a power of two and at least 2. Holds up to `N - 1` items so
/// `head == tail` unambiguously represents empty and `(tail + 1) & mask == head`
/// represents full without requiring any mutex.
pub struct LockFreeRing<T: Copy, const N: usize> {
    head: AtomicU32,
    tail: AtomicU32,
    slots: [UnsafeCell<MaybeUninit<T>>; N],
}

// SAFETY: `LockFreeRing` enforces SPSC ownership via Release/Acquire ordering on
// `head` and `tail`: the producer exclusively writes `slots[tail]` before
// releasing `tail`, and the consumer exclusively reads `slots[head]` after
// acquiring `tail` and before releasing `head`.
unsafe impl<T: Copy + Send, const N: usize> Sync for LockFreeRing<T, N> {}
unsafe impl<T: Copy + Send, const N: usize> Send for LockFreeRing<T, N> {}

impl<T: Copy, const N: usize> LockFreeRing<T, N> {
    const MASK: u32 = (N as u32) - 1;

    /// Creates an empty lock-free ring.
    pub const fn new() -> Self {
        assert!(N >= 2 && (N & (N - 1)) == 0, "LockFreeRing capacity must be a power of two >= 2");
        Self {
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            slots: [const { UnsafeCell::new(MaybeUninit::uninit()) }; N],
        }
    }

    /// Maximum number of elements the ring can hold simultaneously (`N - 1`).
    #[inline]
    pub const fn capacity(&self) -> usize {
        N - 1
    }

    /// Approximate number of elements currently in the ring.
    #[inline]
    pub fn len(&self) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Acquire);
        tail.wrapping_sub(head) as usize
    }

    /// Returns `true` if the ring currently holds no elements.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns `true` if the ring is full.
    #[inline]
    pub fn is_full(&self) -> bool {
        self.len() >= N - 1
    }

    /// Pushes `item` into the ring without blocking. Returns `Err(item)` if full.
    pub fn try_push(&self, item: T) -> Result<(), T> {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) >= (N as u32) - 1 {
            return Err(item);
        }
        let idx = (tail & Self::MASK) as usize;
        // SAFETY: Producer exclusively owns `slots[idx]` while `tail - head < N - 1`.
        unsafe {
            (*self.slots[idx].get()).write(item);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        Ok(())
    }

    /// Pops the oldest element from the ring without blocking.
    pub fn try_pop(&self) -> Option<T> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let idx = (head & Self::MASK) as usize;
        // SAFETY: Producer released `slots[idx]` before advancing `tail`.
        let item = unsafe { (*self.slots[idx].get()).assume_init_read() };
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(item)
    }
}

/// Configuration for starvation-free aging and sequential coalescing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulerConfig {
    /// Ticks a request must wait before promoting by one priority tier.
    /// Set to `0` to disable aging.
    pub promote_interval_ticks: u64,
    /// Maximum combined sectors allowed in a single coalesced request.
    pub max_coalesce_sectors: u32,
    /// Enable adjacent-LBA coalescing for matching Read/Write requests.
    pub enable_coalescing: bool,
}

impl SchedulerConfig {
    pub const fn default_config() -> Self {
        Self {
            promote_interval_ticks: DEFAULT_PROMOTE_INTERVAL_TICKS,
            max_coalesce_sectors: DEFAULT_MAX_COALESCE_SECTORS,
            enable_coalescing: true,
        }
    }
}

/// Snapshot of scheduler latency, throughput, coalescing, and aging telemetry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoTelemetry {
    pub submitted_total: u64,
    pub dispatched_total: u64,
    pub completed_total: u64,
    pub ring_full_drops: u64,
    pub pending_full_drops: u64,
    pub coalesced_merges: u64,
    pub coalesced_sectors_merged: u64,
    pub aged_promotions: u64,
    pub total_latency_us: u64,
    pub min_latency_us: u64,
    pub max_latency_us: u64,
    pub dispatched_by_priority: [u64; PRIORITY_CLASS_COUNT],
    pub completed_by_priority: [u64; PRIORITY_CLASS_COUNT],
    pub latency_sum_by_priority: [u64; PRIORITY_CLASS_COUNT],
}

impl IoTelemetry {
    pub const fn new() -> Self {
        Self {
            submitted_total: 0,
            dispatched_total: 0,
            completed_total: 0,
            ring_full_drops: 0,
            pending_full_drops: 0,
            coalesced_merges: 0,
            coalesced_sectors_merged: 0,
            aged_promotions: 0,
            total_latency_us: 0,
            min_latency_us: u64::MAX,
            max_latency_us: 0,
            dispatched_by_priority: [0; PRIORITY_CLASS_COUNT],
            completed_by_priority: [0; PRIORITY_CLASS_COUNT],
            latency_sum_by_priority: [0; PRIORITY_CLASS_COUNT],
        }
    }

    /// Average completion latency in microseconds across all completed requests.
    #[inline]
    pub const fn avg_latency_us(&self) -> u64 {
        if self.completed_total == 0 {
            0
        } else {
            self.total_latency_us / self.completed_total
        }
    }

    /// Average completion latency in microseconds for a specific priority class.
    #[inline]
    pub const fn avg_latency_for(&self, prio: IoPriority) -> u64 {
        let count = self.completed_by_priority[prio.index()];
        if count == 0 {
            0
        } else {
            self.latency_sum_by_priority[prio.index()] / count
        }
    }

    /// Computes achieved IOPS given an elapsed window in microseconds.
    #[inline]
    pub const fn iops(&self, elapsed_us: u64) -> u64 {
        if elapsed_us == 0 {
            0
        } else {
            // Use u128 intermediate to prevent overflow on large counters.
            ((self.completed_total as u128 * 1_000_000u128) / (elapsed_us as u128)) as u64
        }
    }
}

/// Internal slot in the scheduler's staging queue.
#[derive(Clone, Copy)]
struct PendingSlot {
    occupied: bool,
    seq: u64,
    req: IoRequest,
}

impl PendingSlot {
    const EMPTY: Self = Self {
        occupied: false,
        seq: 0,
        req: IoRequest::new(0, 0, IoOp::Read, IoPriority::BackgroundBulk, 0, 0, 0, 0),
    };
}

/// Priority I/O scheduler with lock-free submission/completion rings,
/// starvation-free aging, adjacent-LBA coalescing, and telemetry.
pub struct IoScheduler<const RING_CAP: usize = DEFAULT_RING_CAPACITY> {
    sq: LockFreeRing<IoRequest, RING_CAP>,
    cq: LockFreeRing<IoCompletion, RING_CAP>,
    pending: [PendingSlot; MAX_PENDING_REQUESTS],
    pending_count: usize,
    next_seq: u64,
    config: SchedulerConfig,
    telemetry: IoTelemetry,
}

impl<const RING_CAP: usize> IoScheduler<RING_CAP> {
    /// Creates a new scheduler with the default configuration.
    pub const fn new() -> Self {
        Self::with_config(SchedulerConfig::default_config())
    }

    /// Creates a new scheduler with explicit aging/coalescing settings.
    pub const fn with_config(config: SchedulerConfig) -> Self {
        Self {
            sq: LockFreeRing::new(),
            cq: LockFreeRing::new(),
            pending: [PendingSlot::EMPTY; MAX_PENDING_REQUESTS],
            pending_count: 0,
            next_seq: 0,
            config,
            telemetry: IoTelemetry::new(),
        }
    }

    /// Lock-free submission into the ingress submission ring.
    pub fn submit(&mut self, req: IoRequest) -> Result<(), IoRequest> {
        match self.sq.try_push(req) {
            Ok(()) => {
                self.telemetry.submitted_total = self.telemetry.submitted_total.saturating_add(1);
                Ok(())
            }
            Err(r) => {
                self.telemetry.ring_full_drops = self.telemetry.ring_full_drops.saturating_add(1);
                Err(r)
            }
        }
    }

    /// Number of requests currently sitting in the lock-free submission ring.
    #[inline]
    pub fn sq_len(&self) -> usize {
        self.sq.len()
    }

    /// Number of completions currently waiting in the lock-free completion ring.
    #[inline]
    pub fn cq_len(&self) -> usize {
        self.cq.len()
    }

    /// Number of staged requests awaiting dispatch.
    #[inline]
    pub fn pending_len(&self) -> usize {
        self.pending_count
    }

    /// Counts staged requests belonging to `RealtimeRead` or `InteractiveRead`.
    pub fn interactive_pending(&self) -> u32 {
        let mut count = 0u32;
        for slot in &self.pending {
            if slot.occupied && slot.req.priority.is_interactive() {
                count += 1;
            }
        }
        count
    }

    /// Returns a copy of current telemetry counters.
    #[inline]
    pub const fn telemetry(&self) -> IoTelemetry {
        self.telemetry
    }

    /// Drains the lock-free submission ring into the staged priority table,
    /// coalescing adjacent-LBA sequential requests when enabled.
    ///
    /// Returns the number of requests drained from the submission ring.
    pub fn drain_submissions(&mut self) -> usize {
        let mut drained = 0usize;
        while self.pending_count < MAX_PENDING_REQUESTS {
            let Some(req) = self.sq.try_pop() else {
                break;
            };
            drained += 1;
            if self.config.enable_coalescing && self.try_coalesce_into_pending(&req) {
                continue;
            }
            if !self.insert_pending(req) {
                self.telemetry.pending_full_drops =
                    self.telemetry.pending_full_drops.saturating_add(1);
                break;
            }
        }
        drained
    }

    /// Computes the effective priority of `req` at `now_tick`, accounting for
    /// starvation-free aging.
    #[inline]
    pub const fn effective_priority(&self, req: &IoRequest, now_tick: u64) -> IoPriority {
        if self.config.promote_interval_ticks == 0 {
            return req.priority;
        }
        let age = now_tick.saturating_sub(req.submitted_tick);
        let tiers = age / self.config.promote_interval_ticks;
        let clamped_tiers = if tiers > 3 { 3 } else { tiers as u8 };
        req.priority.promote_by(clamped_tiers)
    }

    /// Selects and removes the next request to dispatch to the NVMe controller
    /// at `now_tick`.
    ///
    /// Drains any newly arrived submission-ring entries first, then selects the
    /// highest effective-priority request (breaking ties by oldest FIFO `seq`).
    pub fn dispatch_next(&mut self, now_tick: u64) -> Option<IoRequest> {
        self.drain_submissions();
        if self.pending_count == 0 {
            return None;
        }

        let mut best_idx: Option<usize> = None;
        let mut best_eff = IoPriority::BackgroundBulk;
        let mut best_seq = u64::MAX;

        for (idx, slot) in self.pending.iter().enumerate() {
            if !slot.occupied {
                continue;
            }
            let eff = self.effective_priority(&slot.req, now_tick);
            let is_better = match best_idx {
                None => true,
                Some(_) => eff < best_eff || (eff == best_eff && slot.seq < best_seq),
            };
            if is_better {
                best_idx = Some(idx);
                best_eff = eff;
                best_seq = slot.seq;
            }
        }

        let idx = best_idx?;
        let req = self.pending[idx].req;
        self.pending[idx].occupied = false;
        self.pending_count -= 1;

        if best_eff < req.priority {
            self.telemetry.aged_promotions = self.telemetry.aged_promotions.saturating_add(1);
        }
        self.telemetry.dispatched_total = self.telemetry.dispatched_total.saturating_add(1);
        self.telemetry.dispatched_by_priority[req.priority.index()] =
            self.telemetry.dispatched_by_priority[req.priority.index()].saturating_add(1);

        Some(req)
    }

    /// Records a device completion into the lock-free completion ring and updates
    /// latency/IOPS telemetry.
    pub fn complete(
        &mut self,
        req: &IoRequest,
        status: u16,
        completed_us: u64,
    ) -> Result<(), IoCompletion> {
        let latency_us = completed_us.saturating_sub(req.submitted_us);
        let cqe = IoCompletion {
            id: req.id,
            priority: req.priority,
            status,
            sectors_completed: req.sector_count,
            latency_us,
            coalesced_count: req.coalesced_count,
        };
        self.cq.try_push(cqe)?;

        self.telemetry.completed_total = self.telemetry.completed_total.saturating_add(1);
        self.telemetry.total_latency_us = self.telemetry.total_latency_us.saturating_add(latency_us);
        if latency_us < self.telemetry.min_latency_us {
            self.telemetry.min_latency_us = latency_us;
        }
        if latency_us > self.telemetry.max_latency_us {
            self.telemetry.max_latency_us = latency_us;
        }
        let pidx = req.priority.index();
        self.telemetry.completed_by_priority[pidx] =
            self.telemetry.completed_by_priority[pidx].saturating_add(1);
        self.telemetry.latency_sum_by_priority[pidx] =
            self.telemetry.latency_sum_by_priority[pidx].saturating_add(latency_us);

        Ok(())
    }

    /// Pops the next completed request from the lock-free completion ring.
    #[inline]
    pub fn poll_completion(&self) -> Option<IoCompletion> {
        self.cq.try_pop()
    }

    fn insert_pending(&mut self, req: IoRequest) -> bool {
        for slot in &mut self.pending {
            if !slot.occupied {
                slot.occupied = true;
                slot.seq = self.next_seq;
                slot.req = req;
                self.next_seq = self.next_seq.saturating_add(1);
                self.pending_count += 1;
                return true;
            }
        }
        false
    }

    fn try_coalesce_into_pending(&mut self, incoming: &IoRequest) -> bool {
        if !matches!(incoming.op, IoOp::Read | IoOp::Write) || incoming.sector_count == 0 {
            return false;
        }

        for slot in &mut self.pending {
            if !slot.occupied {
                continue;
            }
            let existing = &mut slot.req;
            if existing.nsid != incoming.nsid || existing.op != incoming.op {
                continue;
            }
            let combined_sectors = match existing.sector_count.checked_add(incoming.sector_count) {
                Some(sum) if sum <= self.config.max_coalesce_sectors => sum,
                _ => continue,
            };

            let forward_adj = existing.end_lba() == incoming.lba;
            let reverse_adj = incoming.end_lba() == existing.lba;
            if !forward_adj && !reverse_adj {
                continue;
            }

            if reverse_adj {
                existing.lba = incoming.lba;
            }
            existing.sector_count = combined_sectors;
            existing.priority = existing.priority.max_urgency(incoming.priority);
            if incoming.submitted_tick < existing.submitted_tick {
                existing.submitted_tick = incoming.submitted_tick;
            }
            if incoming.submitted_us < existing.submitted_us {
                existing.submitted_us = incoming.submitted_us;
            }
            existing.coalesced_count = existing
                .coalesced_count
                .saturating_add(incoming.coalesced_count);

            self.telemetry.coalesced_merges = self.telemetry.coalesced_merges.saturating_add(1);
            self.telemetry.coalesced_sectors_merged = self
                .telemetry
                .coalesced_sectors_merged
                .saturating_add(incoming.sector_count as u64);
            return true;
        }

        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_req(
        id: u64,
        op: IoOp,
        priority: IoPriority,
        lba: u64,
        sectors: u32,
        tick: u64,
        us: u64,
    ) -> IoRequest {
        IoRequest::new(id, 1, op, priority, lba, sectors, tick, us)
    }

    #[test]
    fn lock_free_ring_wraparound_and_capacity_bounds() {
        let ring: LockFreeRing<u32, 4> = LockFreeRing::new();
        assert_eq!(ring.capacity(), 3);
        assert!(ring.is_empty());

        assert!(ring.try_push(10).is_ok());
        assert!(ring.try_push(20).is_ok());
        assert!(ring.try_push(30).is_ok());
        assert!(ring.is_full());
        assert_eq!(ring.try_push(40), Err(40));

        assert_eq!(ring.try_pop(), Some(10));
        assert_eq!(ring.try_pop(), Some(20));
        // Wrap around indices
        assert!(ring.try_push(40).is_ok());
        assert!(ring.try_push(50).is_ok());
        assert!(ring.is_full());

        assert_eq!(ring.try_pop(), Some(30));
        assert_eq!(ring.try_pop(), Some(40));
        assert_eq!(ring.try_pop(), Some(50));
        assert_eq!(ring.try_pop(), None);
        assert!(ring.is_empty());
    }

    #[test]
    fn priority_ordering_favors_realtime_and_interactive_over_bulk() {
        let mut sched: IoScheduler<32> = IoScheduler::new();

        // Submit in reverse priority order at tick 0 (disjoint LBAs to avoid coalescing)
        sched
            .submit(mk_req(1, IoOp::Read, IoPriority::BackgroundBulk, 1000, 8, 0, 100))
            .unwrap();
        sched
            .submit(mk_req(2, IoOp::Write, IoPriority::SyncWrite, 2000, 8, 0, 110))
            .unwrap();
        sched
            .submit(mk_req(3, IoOp::Read, IoPriority::InteractiveRead, 3000, 8, 0, 120))
            .unwrap();
        sched
            .submit(mk_req(4, IoOp::Read, IoPriority::RealtimeRead, 4000, 8, 0, 130))
            .unwrap();
        sched
            .submit(mk_req(5, IoOp::Read, IoPriority::InteractiveRead, 5000, 8, 0, 140))
            .unwrap();

        let d1 = sched.dispatch_next(0).unwrap();
        let d2 = sched.dispatch_next(0).unwrap();
        let d3 = sched.dispatch_next(0).unwrap();
        let d4 = sched.dispatch_next(0).unwrap();
        let d5 = sched.dispatch_next(0).unwrap();

        assert_eq!(d1.id, 4); // RealtimeRead
        assert_eq!(d2.id, 3); // InteractiveRead (FIFO first)
        assert_eq!(d3.id, 5); // InteractiveRead (FIFO second)
        assert_eq!(d4.id, 2); // SyncWrite
        assert_eq!(d5.id, 1); // BackgroundBulk
        assert!(sched.dispatch_next(0).is_none());
    }

    #[test]
    fn anti_starvation_aging_promotes_bulk_above_fresh_interactive() {
        let cfg = SchedulerConfig {
            promote_interval_ticks: 10,
            max_coalesce_sectors: 256,
            enable_coalescing: false,
        };
        let mut sched: IoScheduler<32> = IoScheduler::with_config(cfg);

        // Enqueue a BackgroundBulk request at tick 0.
        sched
            .submit(mk_req(100, IoOp::Read, IoPriority::BackgroundBulk, 0, 8, 0, 0))
            .unwrap();
        sched.drain_submissions();

        // At tick 15 (age 15 => +1 tier => SyncWrite), fresh InteractiveRead still wins.
        sched
            .submit(mk_req(101, IoOp::Read, IoPriority::InteractiveRead, 100, 8, 15, 150))
            .unwrap();
        let first = sched.dispatch_next(15).unwrap();
        assert_eq!(first.id, 101);

        // At tick 30 (age 30 => +3 tiers => RealtimeRead), the aged bulk request
        // beats a newly arrived InteractiveRead AND a newly arrived RealtimeRead
        // (because its FIFO seq is older).
        sched
            .submit(mk_req(102, IoOp::Read, IoPriority::RealtimeRead, 200, 8, 30, 300))
            .unwrap();
        let second = sched.dispatch_next(30).unwrap();
        assert_eq!(second.id, 100);
        assert_eq!(sched.telemetry().aged_promotions, 1);

        let third = sched.dispatch_next(30).unwrap();
        assert_eq!(third.id, 102);
    }

    #[test]
    fn adjacent_lba_coalescing_merges_forward_and_reverse_respecting_limits() {
        let cfg = SchedulerConfig {
            promote_interval_ticks: 16,
            max_coalesce_sectors: 24,
            enable_coalescing: true,
        };
        let mut sched: IoScheduler<32> = IoScheduler::with_config(cfg);

        // Forward adjacent reads: [100..108) + [108..116) -> [100..116)
        sched
            .submit(mk_req(1, IoOp::Read, IoPriority::BackgroundBulk, 100, 8, 1, 100))
            .unwrap();
        sched
            .submit(mk_req(2, IoOp::Read, IoPriority::InteractiveRead, 108, 8, 2, 120))
            .unwrap();
        // Reverse adjacent read: [92..100) prepends to [100..116) -> [92..116) (24 sectors == cap)
        sched
            .submit(mk_req(3, IoOp::Read, IoPriority::BackgroundBulk, 92, 8, 3, 140))
            .unwrap();
        // Exceeds max_coalesce_sectors (24 + 8 = 32 > 24) -> stays separate
        sched
            .submit(mk_req(4, IoOp::Read, IoPriority::BackgroundBulk, 116, 8, 4, 160))
            .unwrap();
        // Adjacent LBA but different op (Write vs Read) -> stays separate
        sched
            .submit(mk_req(5, IoOp::Write, IoPriority::SyncWrite, 124, 8, 4, 170))
            .unwrap();

        sched.drain_submissions();
        assert_eq!(sched.pending_len(), 3);
        assert_eq!(sched.telemetry().coalesced_merges, 2);
        assert_eq!(sched.telemetry().coalesced_sectors_merged, 16);

        // Merged request inherited InteractiveRead priority from req 2, so it dispatches first.
        let merged = sched.dispatch_next(4).unwrap();
        assert_eq!(merged.lba, 92);
        assert_eq!(merged.sector_count, 24);
        assert_eq!(merged.priority, IoPriority::InteractiveRead);
        assert_eq!(merged.coalesced_count, 3);
        assert_eq!(merged.submitted_tick, 1);

        let write_req = sched.dispatch_next(4).unwrap();
        assert_eq!(write_req.id, 5);

        let overflow_req = sched.dispatch_next(4).unwrap();
        assert_eq!(overflow_req.id, 4);
        assert_eq!(overflow_req.lba, 116);
        assert_eq!(overflow_req.sector_count, 8);
    }

    #[test]
    fn completion_ring_and_latency_iops_telemetry() {
        let mut sched: IoScheduler<16> = IoScheduler::new();

        sched
            .submit(mk_req(1, IoOp::Read, IoPriority::RealtimeRead, 0, 8, 0, 1_000))
            .unwrap();
        sched
            .submit(mk_req(2, IoOp::Write, IoPriority::SyncWrite, 64, 16, 0, 2_000))
            .unwrap();

        let r1 = sched.dispatch_next(0).unwrap();
        let r2 = sched.dispatch_next(0).unwrap();

        sched.complete(&r1, 0, 1_150).unwrap(); // 150 us
        sched.complete(&r2, 0, 2_450).unwrap(); // 450 us

        let c1 = sched.poll_completion().unwrap();
        let c2 = sched.poll_completion().unwrap();
        assert_eq!(c1.id, 1);
        assert_eq!(c1.latency_us, 150);
        assert_eq!(c2.id, 2);
        assert_eq!(c2.latency_us, 450);
        assert!(sched.poll_completion().is_none());

        let t = sched.telemetry();
        assert_eq!(t.submitted_total, 2);
        assert_eq!(t.dispatched_total, 2);
        assert_eq!(t.completed_total, 2);
        assert_eq!(t.min_latency_us, 150);
        assert_eq!(t.max_latency_us, 450);
        assert_eq!(t.avg_latency_us(), 300);
        assert_eq!(t.avg_latency_for(IoPriority::RealtimeRead), 150);
        assert_eq!(t.avg_latency_for(IoPriority::SyncWrite), 450);
        assert_eq!(t.iops(1_000), 2_000); // 2 completions in 1 ms = 2,000 IOPS
    }
}
