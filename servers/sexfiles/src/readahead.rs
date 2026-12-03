// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` adaptive sequential and strided readahead predictor
//! for `sexfiles`.
//!
//! Design properties:
//! - Per-file [`ReadaheadPredictor`] tracks recent access offsets and detects
//!   both contiguous sequential streams and fixed-stride (forward or reverse)
//!   access patterns.
//! - Exponential prefetch window ramp-up (`1 -> 2 -> 4 -> ... -> max_window`
//!   extents) on consecutive sequential or strided hits.
//! - Immediate prefetch cancellation or halving on random seeks to prevent
//!   page-cache pollution, flushing any unconsumed prefetched extents.
//! - Deduplicates outstanding prefetches via a bounded FIFO tracker and records
//!   exact prefetch hit, waste, and cancellation telemetry.

extern crate alloc;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

/// Default initial prefetch window in extents when a stream is first detected.
pub const DEFAULT_INITIAL_WINDOW: u32 = 1;
/// Default maximum prefetch window in extents.
pub const DEFAULT_MAX_WINDOW: u32 = 32;
/// Default number of consecutive matching non-unit deltas required to confirm
/// a fixed-stride pattern.
pub const DEFAULT_MIN_STRIDE_CONFIRMATIONS: u32 = 2;
/// Default maximum number of outstanding prefetched extents tracked for
/// deduplication and hit/waste accounting.
pub const DEFAULT_MAX_TRACKED_PREFETCHES: usize = 64;

/// Policy applied to the active prefetch window when a random seek occurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RandomSeekPolicy {
    /// Immediately cancel prefetching (`window = 0`) and flush pending extents.
    Cancel,
    /// Immediately halve the active prefetch window (`window /= 2`) and flush
    /// pending extents; cancels completely once the window reaches `0`.
    Halve,
}

/// Configuration for [`ReadaheadPredictor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadaheadConfig {
    /// Initial window size (in extents) emitted on the first sequential or
    /// confirmed strided hit. Clamped to `>= 1`.
    pub initial_window: u32,
    /// Maximum prefetch window size (in extents). Clamped to `>= initial_window`.
    pub max_window: u32,
    /// Consecutive identical non-sequential deltas required to lock onto a
    /// strided pattern. Clamped to `>= 2`.
    pub min_stride_confirmations: u32,
    /// Maximum outstanding prefetched extents retained for deduplication and
    /// hit/waste telemetry. Clamped to `>= 1`.
    pub max_tracked_prefetches: usize,
    /// Reaction when a random seek interrupts an active stream.
    pub random_seek_policy: RandomSeekPolicy,
}

impl Default for ReadaheadConfig {
    fn default() -> Self {
        Self {
            initial_window: DEFAULT_INITIAL_WINDOW,
            max_window: DEFAULT_MAX_WINDOW,
            min_stride_confirmations: DEFAULT_MIN_STRIDE_CONFIRMATIONS,
            max_tracked_prefetches: DEFAULT_MAX_TRACKED_PREFETCHES,
            random_seek_policy: RandomSeekPolicy::Cancel,
        }
    }
}

impl ReadaheadConfig {
    #[inline]
    fn normalized(self) -> Self {
        let initial_window = self.initial_window.max(1);
        let max_window = self.max_window.max(initial_window);
        let min_stride_confirmations = self.min_stride_confirmations.max(2);
        let max_tracked_prefetches = self.max_tracked_prefetches.max(1);
        Self {
            initial_window,
            max_window,
            min_stride_confirmations,
            max_tracked_prefetches,
            random_seek_policy: self.random_seek_policy,
        }
    }
}

/// Detected I/O access pattern for a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccessPattern {
    /// Fewer than two reads observed; pattern not yet established.
    Initial,
    /// Contiguous forward reads (`next_start == prev_end`).
    Sequential,
    /// Fixed-stride reads (`next_start - prev_start == stride`, forward or reverse).
    Strided { stride: i64 },
    /// Irregular seek that broke the previous stream.
    Random,
}

/// Prefetch decision returned by [`ReadaheadPredictor::on_read`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefetchPlan {
    /// Current detected access pattern after incorporating the read.
    pub pattern: AccessPattern,
    /// Active target prefetch window in extents (`0` when cancelled/inactive).
    pub window_extents: u32,
    /// Newly scheduled extent indices to prefetch (already deduplicated against
    /// currently outstanding prefetches).
    pub extents: Vec<u64>,
    /// Number of previously pending prefetches cancelled due to a random seek
    /// on this read.
    pub cancelled_pending: u32,
}

/// Cumulative telemetry for prefetch effectiveness and waste.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadaheadTelemetry {
    /// Total read observations processed.
    pub total_reads: u64,
    /// Reads that continued a contiguous sequential stream.
    pub sequential_hits: u64,
    /// Reads that matched a confirmed fixed-stride stream.
    pub strided_hits: u64,
    /// Reads classified as random seeks.
    pub random_seeks: u64,
    /// Total individual extent prefetch requests emitted.
    pub prefetches_issued: u64,
    /// Prefetched extents subsequently consumed by a demand read.
    pub prefetches_hit: u64,
    /// Prefetched extents discarded (cancelled on random seek, evicted, or
    /// flushed on close) without being read.
    pub prefetches_wasted: u64,
    /// Number of random-seek cancellation/halving events triggered.
    pub prefetches_cancelled: u64,
}

impl ReadaheadTelemetry {
    /// Returns the prefetch hit rate in permille (`0..=1000`) over resolved
    /// prefetches (`prefetches_hit + prefetches_wasted`), or `0` if none have
    /// resolved yet.
    #[inline]
    pub const fn hit_rate_permille(&self) -> u32 {
        let resolved = self.prefetches_hit.saturating_add(self.prefetches_wasted);
        if resolved == 0 {
            return 0;
        }
        ((self.prefetches_hit as u128 * 1000) / (resolved as u128)) as u32
    }

    /// Returns the prefetch waste rate in permille (`0..=1000`) over resolved
    /// prefetches (`prefetches_hit + prefetches_wasted`), or `0` if none have
    /// resolved yet.
    #[inline]
    pub const fn waste_rate_permille(&self) -> u32 {
        let resolved = self.prefetches_hit.saturating_add(self.prefetches_wasted);
        if resolved == 0 {
            return 0;
        }
        ((self.prefetches_wasted as u128 * 1000) / (resolved as u128)) as u32
    }

    /// Returns `prefetches_hit / prefetches_issued` in permille (`0..=1000`).
    #[inline]
    pub const fn issued_hit_ratio_permille(&self) -> u32 {
        if self.prefetches_issued == 0 {
            return 0;
        }
        ((self.prefetches_hit as u128 * 1000) / (self.prefetches_issued as u128)) as u32
    }

    /// Accumulates another telemetry snapshot into `self`.
    pub fn merge_from(&mut self, other: &Self) {
        self.total_reads = self.total_reads.saturating_add(other.total_reads);
        self.sequential_hits = self.sequential_hits.saturating_add(other.sequential_hits);
        self.strided_hits = self.strided_hits.saturating_add(other.strided_hits);
        self.random_seeks = self.random_seeks.saturating_add(other.random_seeks);
        self.prefetches_issued = self.prefetches_issued.saturating_add(other.prefetches_issued);
        self.prefetches_hit = self.prefetches_hit.saturating_add(other.prefetches_hit);
        self.prefetches_wasted = self.prefetches_wasted.saturating_add(other.prefetches_wasted);
        self.prefetches_cancelled = self
            .prefetches_cancelled
            .saturating_add(other.prefetches_cancelled);
    }
}

/// Per-file adaptive readahead predictor.
#[derive(Clone, Debug)]
pub struct ReadaheadPredictor {
    config: ReadaheadConfig,
    pattern: AccessPattern,
    /// `(start_extent, count)` of the most recent demand read.
    last_read: Option<(u64, u32)>,
    /// Candidate non-unit stride currently being confirmed.
    candidate_stride: Option<i64>,
    /// Number of consecutive reads matching `candidate_stride`.
    stride_streak: u32,
    /// Active prefetch window in extents (`0` when idle/cancelled).
    current_window: u32,
    /// Outstanding prefetched extents awaiting consumption by demand reads.
    pending_prefetches: VecDeque<u64>,
    telemetry: ReadaheadTelemetry,
}

impl Default for ReadaheadPredictor {
    fn default() -> Self {
        Self::new(ReadaheadConfig::default())
    }
}

impl ReadaheadPredictor {
    /// Creates a new predictor with the given configuration.
    pub fn new(config: ReadaheadConfig) -> Self {
        let cfg = config.normalized();
        Self {
            config: cfg,
            pattern: AccessPattern::Initial,
            last_read: None,
            candidate_stride: None,
            stride_streak: 0,
            current_window: 0,
            pending_prefetches: VecDeque::with_capacity(cfg.max_tracked_prefetches.min(64)),
            telemetry: ReadaheadTelemetry::default(),
        }
    }

    /// Returns the normalized configuration.
    #[inline]
    pub const fn config(&self) -> ReadaheadConfig {
        self.config
    }

    /// Returns the currently detected access pattern.
    #[inline]
    pub const fn pattern(&self) -> AccessPattern {
        self.pattern
    }

    /// Returns the current prefetch window size in extents.
    #[inline]
    pub const fn current_window(&self) -> u32 {
        self.current_window
    }

    /// Returns the number of currently outstanding (unconsumed) prefetches.
    #[inline]
    pub fn pending_count(&self) -> usize {
        self.pending_prefetches.len()
    }

    /// Returns a snapshot of the predictor's telemetry counters.
    #[inline]
    pub const fn telemetry(&self) -> ReadaheadTelemetry {
        self.telemetry
    }

    /// Resets stream tracking state while preserving cumulative telemetry.
    pub fn reset_stream(&mut self) {
        self.flush_pending();
        self.pattern = AccessPattern::Initial;
        self.last_read = None;
        self.candidate_stride = None;
        self.stride_streak = 0;
        self.current_window = 0;
    }

    /// Resets cumulative telemetry counters to zero.
    pub fn reset_telemetry(&mut self) {
        self.telemetry = ReadaheadTelemetry::default();
    }

    /// Flushes all unconsumed pending prefetches, accounting them as wasted.
    /// Returns the number of flushed extents.
    pub fn flush_pending(&mut self) -> u32 {
        let wasted = self.pending_prefetches.len() as u32;
        if wasted > 0 {
            self.telemetry.prefetches_wasted = self
                .telemetry
                .prefetches_wasted
                .saturating_add(wasted as u64);
            self.pending_prefetches.clear();
        }
        wasted
    }

    /// Convenience wrapper for a single-extent demand read.
    #[inline]
    pub fn on_read_extent(&mut self, extent_idx: u64) -> PrefetchPlan {
        self.on_read(extent_idx, 1)
    }

    /// Records a demand read of `count` contiguous extents starting at
    /// `extent_idx` and returns the resulting [`PrefetchPlan`].
    pub fn on_read(&mut self, extent_idx: u64, count: u32) -> PrefetchPlan {
        let count = count.max(1);
        let read_end = extent_idx.saturating_add(count as u64);
        self.telemetry.total_reads = self.telemetry.total_reads.saturating_add(1);

        // Credit any demand read extents that were already prefetched.
        self.consume_pending_hits(extent_idx, read_end);

        let Some((prev_start, prev_count)) = self.last_read else {
            self.last_read = Some((extent_idx, count));
            self.pattern = AccessPattern::Initial;
            self.current_window = 0;
            return PrefetchPlan {
                pattern: self.pattern,
                window_extents: 0,
                extents: Vec::new(),
                cancelled_pending: 0,
            };
        };

        let prev_end = prev_start.saturating_add(prev_count as u64);
        self.last_read = Some((extent_idx, count));

        // 1. Contiguous sequential hit (`extent_idx == prev_end`).
        if extent_idx == prev_end {
            self.pattern = AccessPattern::Sequential;
            self.candidate_stride = None;
            self.stride_streak = 0;
            self.telemetry.sequential_hits = self.telemetry.sequential_hits.saturating_add(1);
            self.ramp_window();
            let extents = self.schedule_sequential(read_end);
            return PrefetchPlan {
                pattern: self.pattern,
                window_extents: self.current_window,
                extents,
                cancelled_pending: 0,
            };
        }

        // 2. Check signed delta for fixed-stride pattern detection.
        let delta_i128 = (extent_idx as i128) - (prev_start as i128);
        let delta = i64::try_from(delta_i128).ok().filter(|&d| d != 0);

        if let Some(d) = delta {
            // Continuing an already-confirmed strided stream.
            if self.pattern == (AccessPattern::Strided { stride: d }) {
                self.telemetry.strided_hits = self.telemetry.strided_hits.saturating_add(1);
                self.ramp_window();
                let extents = self.schedule_strided(extent_idx, d);
                return PrefetchPlan {
                    pattern: self.pattern,
                    window_extents: self.current_window,
                    extents,
                    cancelled_pending: 0,
                };
            }

            // Confirming a candidate stride.
            if self.candidate_stride == Some(d) {
                self.stride_streak = self.stride_streak.saturating_add(1);
                if self.stride_streak >= self.config.min_stride_confirmations {
                    self.pattern = AccessPattern::Strided { stride: d };
                    self.telemetry.strided_hits = self.telemetry.strided_hits.saturating_add(1);
                    self.current_window = self.config.initial_window;
                    let extents = self.schedule_strided(extent_idx, d);
                    return PrefetchPlan {
                        pattern: self.pattern,
                        window_extents: self.current_window,
                        extents,
                        cancelled_pending: 0,
                    };
                }
            } else {
                self.candidate_stride = Some(d);
                self.stride_streak = 1;
            }
        } else {
            self.candidate_stride = None;
            self.stride_streak = 0;
        }

        // 3. Random seek: immediately cancel or halve prefetch window and
        //    discard unconsumed prefetches to avoid cache pollution.
        self.telemetry.random_seeks = self.telemetry.random_seeks.saturating_add(1);
        let had_active_prefetch = self.current_window > 0 || !self.pending_prefetches.is_empty();
        let cancelled_pending = self.flush_pending();
        if had_active_prefetch {
            self.telemetry.prefetches_cancelled =
                self.telemetry.prefetches_cancelled.saturating_add(1);
        }

        self.pattern = AccessPattern::Random;
        self.current_window = match self.config.random_seek_policy {
            RandomSeekPolicy::Cancel => 0,
            RandomSeekPolicy::Halve => self.current_window / 2,
        };

        PrefetchPlan {
            pattern: self.pattern,
            window_extents: self.current_window,
            extents: Vec::new(),
            cancelled_pending,
        }
    }

    #[inline]
    fn ramp_window(&mut self) {
        if self.current_window == 0 {
            self.current_window = self.config.initial_window;
        } else {
            self.current_window = self
                .current_window
                .saturating_mul(2)
                .min(self.config.max_window);
        }
    }

    fn consume_pending_hits(&mut self, start: u64, end: u64) {
        if self.pending_prefetches.is_empty() {
            return;
        }
        let mut hits: u64 = 0;
        self.pending_prefetches.retain(|&ext| {
            if ext >= start && ext < end {
                hits += 1;
                false
            } else {
                true
            }
        });
        self.telemetry.prefetches_hit = self.telemetry.prefetches_hit.saturating_add(hits);
    }

    fn push_pending(&mut self, ext: u64) -> bool {
        if self.pending_prefetches.contains(&ext) {
            return false;
        }
        while self.pending_prefetches.len() >= self.config.max_tracked_prefetches {
            self.pending_prefetches.pop_front();
            self.telemetry.prefetches_wasted =
                self.telemetry.prefetches_wasted.saturating_add(1);
        }
        self.pending_prefetches.push_back(ext);
        self.telemetry.prefetches_issued = self.telemetry.prefetches_issued.saturating_add(1);
        true
    }

    fn schedule_sequential(&mut self, start_ext: u64) -> Vec<u64> {
        let win = self.current_window as usize;
        let mut out = Vec::with_capacity(win);
        for i in 0..self.current_window {
            let Some(ext) = start_ext.checked_add(i as u64) else {
                break;
            };
            if self.push_pending(ext) {
                out.push(ext);
            }
        }
        out
    }

    fn schedule_strided(&mut self, current_ext: u64, stride: i64) -> Vec<u64> {
        let win = self.current_window as usize;
        let mut out = Vec::with_capacity(win);
        let mut cursor = current_ext as i128;
        let step = stride as i128;
        for _ in 0..self.current_window {
            cursor += step;
            if cursor < 0 || cursor > u64::MAX as i128 {
                break;
            }
            let ext = cursor as u64;
            if self.push_pending(ext) {
                out.push(ext);
            }
        }
        out
    }
}

/// Multi-file registry of per-inode [`ReadaheadPredictor`] instances.
#[derive(Clone, Debug)]
pub struct ReadaheadTable {
    config: ReadaheadConfig,
    predictors: BTreeMap<u64, ReadaheadPredictor>,
}

impl Default for ReadaheadTable {
    fn default() -> Self {
        Self::new(ReadaheadConfig::default())
    }
}

impl ReadaheadTable {
    /// Creates an empty per-inode readahead table with the given default config.
    pub fn new(config: ReadaheadConfig) -> Self {
        Self {
            config: config.normalized(),
            predictors: BTreeMap::new(),
        }
    }

    /// Records a demand read for `inode_id` and returns its [`PrefetchPlan`].
    pub fn on_read(&mut self, inode_id: u64, extent_idx: u64, count: u32) -> PrefetchPlan {
        let cfg = self.config;
        let pred = self
            .predictors
            .entry(inode_id)
            .or_insert_with(|| ReadaheadPredictor::new(cfg));
        pred.on_read(extent_idx, count)
    }

    /// Removes and returns the predictor for `inode_id` (e.g., on file close).
    pub fn remove(&mut self, inode_id: u64) -> Option<ReadaheadPredictor> {
        self.predictors.remove(&inode_id)
    }

    /// Returns a reference to the predictor for `inode_id`, if present.
    pub fn get(&self, inode_id: u64) -> Option<&ReadaheadPredictor> {
        self.predictors.get(&inode_id)
    }

    /// Returns the number of tracked files.
    pub fn len(&self) -> usize {
        self.predictors.len()
    }

    /// Returns `true` if no files are currently tracked.
    pub fn is_empty(&self) -> bool {
        self.predictors.is_empty()
    }

    /// Aggregates telemetry across all tracked files.
    pub fn aggregate_telemetry(&self) -> ReadaheadTelemetry {
        let mut total = ReadaheadTelemetry::default();
        for pred in self.predictors.values() {
            total.merge_from(&pred.telemetry());
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_window_ramps_exponentially_to_max_window() {
        let cfg = ReadaheadConfig {
            initial_window: 1,
            max_window: 16,
            ..ReadaheadConfig::default()
        };
        let mut pred = ReadaheadPredictor::new(cfg);

        // First read: Initial, no speculative prefetch yet.
        let p0 = pred.on_read_extent(0);
        assert_eq!(p0.pattern, AccessPattern::Initial);
        assert_eq!(p0.window_extents, 0);
        assert!(p0.extents.is_empty());

        // Second read (1): Sequential detected, window = 1 -> prefetch [2].
        let p1 = pred.on_read_extent(1);
        assert_eq!(p1.pattern, AccessPattern::Sequential);
        assert_eq!(p1.window_extents, 1);
        assert_eq!(p1.extents, alloc::vec![2]);

        // Third read (2): hits prefetch 2, window = 2 -> prefetch [3, 4].
        let p2 = pred.on_read_extent(2);
        assert_eq!(p2.window_extents, 2);
        assert_eq!(p2.extents, alloc::vec![3, 4]);

        // Fourth read (3): hits prefetch 3, window = 4 -> [4] already pending, emits [5, 6, 7].
        let p3 = pred.on_read_extent(3);
        assert_eq!(p3.window_extents, 4);
        assert_eq!(p3.extents, alloc::vec![5, 6, 7]);

        // Fifth read (4): window = 8 -> [5, 6, 7] pending, emits [8, 9, 10, 11, 12].
        let p4 = pred.on_read_extent(4);
        assert_eq!(p4.window_extents, 8);
        assert_eq!(p4.extents, alloc::vec![8, 9, 10, 11, 12]);

        // Sixth read (5): window = 16 (max_window).
        let p5 = pred.on_read_extent(5);
        assert_eq!(p5.window_extents, 16);
        assert_eq!(p5.extents.len(), 9); // 13..=21

        // Seventh read (6): clamped at max_window = 16, emits only leading edge [22].
        let p6 = pred.on_read_extent(6);
        assert_eq!(p6.window_extents, 16);
        assert_eq!(p6.extents, alloc::vec![22]);

        let t = pred.telemetry();
        assert_eq!(t.total_reads, 7);
        assert_eq!(t.sequential_hits, 6);
        assert_eq!(t.prefetches_hit, 5); // extents 2, 3, 4, 5, 6
        assert_eq!(t.prefetches_wasted, 0);
        assert_eq!(t.hit_rate_permille(), 1000);
    }

    #[test]
    fn strided_forward_and_reverse_detection_and_ramp() {
        let cfg = ReadaheadConfig {
            initial_window: 1,
            max_window: 8,
            min_stride_confirmations: 2,
            ..ReadaheadConfig::default()
        };
        let mut pred = ReadaheadPredictor::new(cfg);

        // Forward stride +4: 10, 14, 18, 22, 26
        assert!(pred.on_read_extent(10).extents.is_empty());
        // First jump (+4) records candidate stride (streak = 1), not yet confirmed.
        let p1 = pred.on_read_extent(14);
        assert_eq!(p1.pattern, AccessPattern::Random);
        assert!(p1.extents.is_empty());

        // Second consecutive +4 confirms Strided { stride: 4 }, window = 1 -> [22].
        let p2 = pred.on_read_extent(18);
        assert_eq!(p2.pattern, AccessPattern::Strided { stride: 4 });
        assert_eq!(p2.window_extents, 1);
        assert_eq!(p2.extents, alloc::vec![22]);

        // Third +4 hits prefetch 22, window ramps to 2 -> [26, 30].
        let p3 = pred.on_read_extent(22);
        assert_eq!(p3.pattern, AccessPattern::Strided { stride: 4 });
        assert_eq!(p3.window_extents, 2);
        assert_eq!(p3.extents, alloc::vec![26, 30]);

        // Fourth +4 hits prefetch 26, window ramps to 4 -> [30 pending], emits [34, 38, 42].
        let p4 = pred.on_read_extent(26);
        assert_eq!(p4.window_extents, 4);
        assert_eq!(p4.extents, alloc::vec![34, 38, 42]);
        assert_eq!(pred.telemetry().prefetches_hit, 2);

        // Reverse stride -5 near zero must stop cleanly without underflow.
        let mut rev = ReadaheadPredictor::new(cfg);
        rev.on_read_extent(20);
        rev.on_read_extent(15);
        let r2 = rev.on_read_extent(10);
        assert_eq!(r2.pattern, AccessPattern::Strided { stride: -5 });
        assert_eq!(r2.extents, alloc::vec![5]);

        let r3 = rev.on_read_extent(5);
        assert_eq!(r3.window_extents, 2);
        // Only extent 0 is valid; -5 is clipped cleanly.
        assert_eq!(r3.extents, alloc::vec![0]);
    }

    #[test]
    fn random_seek_immediately_cancels_prefetch_and_records_waste() {
        let cfg = ReadaheadConfig {
            initial_window: 1,
            max_window: 16,
            random_seek_policy: RandomSeekPolicy::Cancel,
            ..ReadaheadConfig::default()
        };
        let mut pred = ReadaheadPredictor::new(cfg);

        // Build up a sequential window of 8.
        for ext in 0..=4 {
            pred.on_read_extent(ext);
        }
        assert_eq!(pred.current_window(), 8);
        let pending_before = pred.pending_count() as u32;
        assert!(pending_before >= 4);

        // Random jump to extent 500 must cancel immediately and emit nothing.
        let seek = pred.on_read_extent(500);
        assert_eq!(seek.pattern, AccessPattern::Random);
        assert_eq!(seek.window_extents, 0);
        assert!(seek.extents.is_empty());
        assert_eq!(seek.cancelled_pending, pending_before);
        assert_eq!(pred.pending_count(), 0);

        let t = pred.telemetry();
        assert_eq!(t.random_seeks, 1);
        assert_eq!(t.prefetches_cancelled, 1);
        assert_eq!(t.prefetches_wasted, pending_before as u64);
        assert!(t.waste_rate_permille() > 0);
        let sum = t.hit_rate_permille() + t.waste_rate_permille();
        assert!(sum == 999 || sum == 1000);
    }

    #[test]
    fn random_seek_halve_policy_halves_window_without_polluting_cache() {
        let cfg = ReadaheadConfig {
            initial_window: 1,
            max_window: 16,
            random_seek_policy: RandomSeekPolicy::Halve,
            ..ReadaheadConfig::default()
        };
        let mut pred = ReadaheadPredictor::new(cfg);

        for ext in 0..=4 {
            pred.on_read_extent(ext);
        }
        assert_eq!(pred.current_window(), 8);

        let s1 = pred.on_read_extent(100);
        assert_eq!(s1.pattern, AccessPattern::Random);
        assert_eq!(s1.window_extents, 4);
        assert!(s1.extents.is_empty());

        let s2 = pred.on_read_extent(300);
        assert_eq!(s2.window_extents, 2);
        assert!(s2.extents.is_empty());

        let s3 = pred.on_read_extent(700);
        assert_eq!(s3.window_extents, 1);

        let s4 = pred.on_read_extent(900);
        assert_eq!(s4.window_extents, 0);
    }

    #[test]
    fn multi_extent_reads_and_per_file_table_isolation() {
        let mut table = ReadaheadTable::default();

        // Inode 1: sequential 2-extent reads: [0..2), [2..4), [4..6)
        assert!(table.on_read(1, 0, 2).extents.is_empty());
        let p1 = table.on_read(1, 2, 2);
        assert_eq!(p1.pattern, AccessPattern::Sequential);
        assert_eq!(p1.extents, alloc::vec![4]);
        let p2 = table.on_read(1, 4, 2);
        assert_eq!(p2.window_extents, 2);
        assert_eq!(p2.extents, alloc::vec![6, 7]);

        // Inode 2: purely random reads do not disturb Inode 1.
        for ext in [50, 3, 99, 12] {
            let plan = table.on_read(2, ext, 1);
            assert!(plan.extents.is_empty());
        }

        assert_eq!(table.len(), 2);
        assert_eq!(table.get(1).unwrap().pattern(), AccessPattern::Sequential);
        assert_eq!(table.get(2).unwrap().pattern(), AccessPattern::Random);

        let agg = table.aggregate_telemetry();
        assert_eq!(agg.total_reads, 7);
        assert_eq!(agg.sequential_hits, 2);
        assert_eq!(agg.random_seeks, 3);
        assert_eq!(agg.prefetches_hit, 1);
    }
}
