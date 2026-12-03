// SPDX-License-Identifier: GPL-3.0-only
//! Native Media Source Extensions (MSE) bounded buffer & Adaptive Bitrate (ABR)
//! controller (`#![no_std]` + `alloc`).
//!
//! Designed so 4K YouTube/DASH playback never OOMs and recovers cleanly from
//! network fluctuations:
//!
//! - [`TimeRange`] sorted coalescing and gap detection (`buffered_ranges`,
//!   `next_gap_after`, `buffered_ahead_ms`).
//! - [`SourceBuffer`] with a strict byte budget, `append_segment`, `remove_range`,
//!   and automatic eviction of already-played segments behind
//!   `playhead_ms - keep_behind_ms` under memory pressure.
//! - [`AbrController`] combining an EWMA throughput estimator with buffer-occupancy
//!   safety margins, rebuffer-avoidance downshifts, and hysteresis-gated upshifts
//!   across 360p..2160p quality rungs.

use alloc::vec::Vec;

/// Default gap tolerance (ms) when coalescing adjacent media segments.
pub const DEFAULT_GAP_TOLERANCE_MS: u64 = 50;

/// Half-open buffered time interval `[start_ms, end_ms)` in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeRange {
    pub start_ms: u64,
    pub end_ms: u64,
}

impl TimeRange {
    /// Creates a `TimeRange`, ensuring `end_ms >= start_ms`.
    #[inline]
    pub const fn new(start_ms: u64, end_ms: u64) -> Self {
        if end_ms >= start_ms {
            Self { start_ms, end_ms }
        } else {
            Self {
                start_ms: end_ms,
                end_ms: start_ms,
            }
        }
    }

    /// Length of the range in milliseconds.
    #[inline]
    pub const fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Returns `true` if `time_ms` falls within `[start_ms, end_ms)`.
    #[inline]
    pub const fn contains(&self, time_ms: u64) -> bool {
        time_ms >= self.start_ms && time_ms < self.end_ms
    }

    /// Returns `true` if `self` and `other` overlap or sit within `tolerance_ms`.
    #[inline]
    pub const fn overlaps_or_adjacent(&self, other: &TimeRange, tolerance_ms: u64) -> bool {
        self.start_ms <= other.end_ms.saturating_add(tolerance_ms)
            && other.start_ms <= self.end_ms.saturating_add(tolerance_ms)
    }
}

/// Sorts and coalesces overlapping or near-adjacent [`TimeRange`] intervals
/// (merging intervals separated by at most `gap_tolerance_ms`).
pub fn coalesce_ranges(ranges: &[TimeRange], gap_tolerance_ms: u64) -> Vec<TimeRange> {
    let mut sorted: Vec<TimeRange> = ranges
        .iter()
        .copied()
        .filter(|r| r.end_ms > r.start_ms)
        .collect();
    if sorted.is_empty() {
        return sorted;
    }
    sorted.sort_by_key(|r| (r.start_ms, r.end_ms));

    let mut out = Vec::with_capacity(sorted.len());
    let mut current = sorted[0];
    for r in sorted.into_iter().skip(1) {
        if r.start_ms <= current.end_ms.saturating_add(gap_tolerance_ms) {
            if r.end_ms > current.end_ms {
                current.end_ms = r.end_ms;
            }
        } else {
            out.push(current);
            current = r;
        }
    }
    out.push(current);
    out
}

/// A single appended media segment held inside [`SourceBuffer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub quality_id: u32,
    pub is_keyframe_aligned: bool,
    pub data: Vec<u8>,
}

impl MediaSegment {
    /// Creates a new media segment.
    pub fn new(
        start_ms: u64,
        end_ms: u64,
        quality_id: u32,
        is_keyframe_aligned: bool,
        data: Vec<u8>,
    ) -> Self {
        Self {
            start_ms,
            end_ms,
            quality_id,
            is_keyframe_aligned,
            data,
        }
    }

    /// Time range covered by this segment.
    #[inline]
    pub const fn time_range(&self) -> TimeRange {
        TimeRange {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
        }
    }

    /// Byte size of the segment payload.
    #[inline]
    pub fn byte_len(&self) -> usize {
        self.data.len()
    }
}

/// Outcome of [`SourceBuffer::append_segment`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppendResult {
    pub evicted_segments: usize,
    pub evicted_bytes: usize,
    pub buffered_bytes: usize,
}

/// Errors returned by [`SourceBuffer::append_segment`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceBufferError {
    /// Segment had `start_ms >= end_ms`.
    InvalidTimeRange,
    /// A single segment exceeded the buffer's entire `max_bytes` budget.
    SegmentExceedsBudget {
        segment_bytes: usize,
        max_bytes: usize,
    },
    /// Even after evicting eligible segments, not enough space remained.
    QuotaExceeded {
        needed_bytes: usize,
        available_bytes: usize,
    },
}

/// Bounded byte-budget MSE `SourceBuffer` with playhead-aware eviction.
#[derive(Clone, Debug)]
pub struct SourceBuffer {
    max_bytes: usize,
    keep_behind_ms: u64,
    gap_tolerance_ms: u64,
    segments: Vec<MediaSegment>,
    buffered_bytes: usize,
}

impl SourceBuffer {
    /// Creates a new bounded `SourceBuffer`.
    ///
    /// - `max_bytes`: hard memory cap in bytes.
    /// - `keep_behind_ms`: how much already-played history behind `playhead_ms` to
    ///   prefer retaining before evicting under memory pressure.
    pub fn new(max_bytes: usize, keep_behind_ms: u64) -> Self {
        Self {
            max_bytes,
            keep_behind_ms,
            gap_tolerance_ms: DEFAULT_GAP_TOLERANCE_MS,
            segments: Vec::new(),
            buffered_bytes: 0,
        }
    }

    /// Sets the gap tolerance (ms) used when coalescing [`Self::buffered_ranges`].
    pub fn with_gap_tolerance(mut self, tolerance_ms: u64) -> Self {
        self.gap_tolerance_ms = tolerance_ms;
        self
    }

    /// Maximum byte budget for this buffer.
    #[inline]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Current total payload bytes stored in this buffer.
    #[inline]
    pub const fn buffered_bytes(&self) -> usize {
        self.buffered_bytes
    }

    /// Number of media segments currently stored.
    #[inline]
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }

    /// Configured behind-playhead retention window (ms).
    #[inline]
    pub const fn keep_behind_ms(&self) -> u64 {
        self.keep_behind_ms
    }

    /// Updates the behind-playhead retention window (ms).
    #[inline]
    pub fn set_keep_behind_ms(&mut self, keep_behind_ms: u64) {
        self.keep_behind_ms = keep_behind_ms;
    }

    /// Appends `segment` into the buffer, automatically evicting already-played
    /// segments behind `playhead_ms - keep_behind_ms` (and if still needed,
    /// closer played segments or farthest-future segments) so the buffer never
    /// exceeds `max_bytes`.
    pub fn append_segment(
        &mut self,
        segment: MediaSegment,
        playhead_ms: u64,
    ) -> Result<AppendResult, SourceBufferError> {
        if segment.start_ms >= segment.end_ms {
            return Err(SourceBufferError::InvalidTimeRange);
        }
        let seg_bytes = segment.data.len();
        if seg_bytes > self.max_bytes {
            return Err(SourceBufferError::SegmentExceedsBudget {
                segment_bytes: seg_bytes,
                max_bytes: self.max_bytes,
            });
        }

        // Replace an existing segment covering the exact same time range (e.g. quality switch).
        if let Some(pos) = self
            .segments
            .iter()
            .position(|s| s.start_ms == segment.start_ms && s.end_ms == segment.end_ms)
        {
            let old = self.segments.remove(pos);
            self.buffered_bytes = self.buffered_bytes.saturating_sub(old.data.len());
        }

        let mut evicted_segments = 0usize;
        let mut evicted_bytes = 0usize;

        // Pass 1: evict already-played segments strictly behind `playhead_ms - keep_behind_ms`
        // (oldest first).
        let safe_cutoff = playhead_ms.saturating_sub(self.keep_behind_ms);
        while self.buffered_bytes.saturating_add(seg_bytes) > self.max_bytes {
            if let Some(idx) = self
                .segments
                .iter()
                .position(|s| s.end_ms <= safe_cutoff)
            {
                let removed = self.segments.remove(idx);
                let len = removed.data.len();
                self.buffered_bytes = self.buffered_bytes.saturating_sub(len);
                evicted_segments += 1;
                evicted_bytes += len;
            } else {
                break;
            }
        }

        // Pass 2: under tighter pressure, evict any remaining already-played segments
        // (`end_ms <= playhead_ms`), oldest first.
        while self.buffered_bytes.saturating_add(seg_bytes) > self.max_bytes {
            if let Some(idx) = self
                .segments
                .iter()
                .position(|s| s.end_ms <= playhead_ms)
            {
                let removed = self.segments.remove(idx);
                let len = removed.data.len();
                self.buffered_bytes = self.buffered_bytes.saturating_sub(len);
                evicted_segments += 1;
                evicted_bytes += len;
            } else {
                break;
            }
        }

        // Pass 3: if still over budget and we are inserting a segment closer to
        // playhead than far-future buffered segments, evict farthest-future segments
        // (never evicting the segment currently containing `playhead_ms`).
        while self.buffered_bytes.saturating_add(seg_bytes) > self.max_bytes {
            if let Some(idx) = self.segments.iter().rposition(|s| {
                s.start_ms > playhead_ms && s.start_ms > segment.start_ms
            }) {
                let removed = self.segments.remove(idx);
                let len = removed.data.len();
                self.buffered_bytes = self.buffered_bytes.saturating_sub(len);
                evicted_segments += 1;
                evicted_bytes += len;
            } else {
                break;
            }
        }

        if self.buffered_bytes.saturating_add(seg_bytes) > self.max_bytes {
            return Err(SourceBufferError::QuotaExceeded {
                needed_bytes: seg_bytes,
                available_bytes: self.max_bytes.saturating_sub(self.buffered_bytes),
            });
        }

        let insert_pos = self
            .segments
            .partition_point(|s| (s.start_ms, s.end_ms) <= (segment.start_ms, segment.end_ms));
        self.segments.insert(insert_pos, segment);
        self.buffered_bytes += seg_bytes;

        Ok(AppendResult {
            evicted_segments,
            evicted_bytes,
            buffered_bytes: self.buffered_bytes,
        })
    }

    /// Removes all segments overlapping `[start_ms, end_ms)` and returns the
    /// number of bytes freed.
    pub fn remove_range(&mut self, start_ms: u64, end_ms: u64) -> usize {
        if start_ms >= end_ms {
            return 0;
        }
        let mut freed = 0usize;
        self.segments.retain(|seg| {
            let overlaps = seg.start_ms < end_ms && seg.end_ms > start_ms;
            if overlaps {
                freed += seg.data.len();
                false
            } else {
                true
            }
        });
        self.buffered_bytes = self.buffered_bytes.saturating_sub(freed);
        freed
    }

    /// Explicitly evicts all segments whose `end_ms <= playhead_ms - keep_behind_ms`.
    /// Returns `(segments_evicted, bytes_evicted)`.
    pub fn evict_behind(&mut self, playhead_ms: u64) -> (usize, usize) {
        let cutoff = playhead_ms.saturating_sub(self.keep_behind_ms);
        let mut count = 0usize;
        let mut freed = 0usize;
        self.segments.retain(|seg| {
            if seg.end_ms <= cutoff {
                count += 1;
                freed += seg.data.len();
                false
            } else {
                true
            }
        });
        self.buffered_bytes = self.buffered_bytes.saturating_sub(freed);
        (count, freed)
    }

    /// Clears all buffered segments.
    pub fn clear(&mut self) {
        self.segments.clear();
        self.buffered_bytes = 0;
    }

    /// Returns the sorted, coalesced [`TimeRange`] intervals currently buffered.
    pub fn buffered_ranges(&self) -> Vec<TimeRange> {
        let raw: Vec<TimeRange> = self.segments.iter().map(MediaSegment::time_range).collect();
        coalesce_ranges(&raw, self.gap_tolerance_ms)
    }

    /// Detects the next unbuffered gap at or after `playhead_ms`.
    ///
    /// - If `playhead_ms` is unbuffered and a buffered range begins later at `r.start_ms`,
    ///   returns `Some(TimeRange { start_ms: playhead_ms, end_ms: r.start_ms })`.
    /// - If `playhead_ms` is inside buffered range `r_i` and another range `r_{i+1}`
    ///   follows, returns `Some(TimeRange { start_ms: r_i.end_ms, end_ms: r_{i+1}.start_ms })`.
    /// - Otherwise (no bounded gap ahead), returns `None`.
    pub fn next_gap_after(&self, playhead_ms: u64) -> Option<TimeRange> {
        let ranges = self.buffered_ranges();
        for (idx, r) in ranges.iter().enumerate() {
            if playhead_ms < r.start_ms {
                return Some(TimeRange {
                    start_ms: playhead_ms,
                    end_ms: r.start_ms,
                });
            }
            if playhead_ms >= r.start_ms && playhead_ms < r.end_ms {
                return ranges.get(idx + 1).map(|next| TimeRange {
                    start_ms: r.end_ms,
                    end_ms: next.start_ms,
                });
            }
        }
        None
    }

    /// Returns how many contiguous milliseconds of media are buffered ahead of
    /// `playhead_ms` (0 if `playhead_ms` is not currently buffered).
    pub fn buffered_ahead_ms(&self, playhead_ms: u64) -> u64 {
        for r in self.buffered_ranges() {
            if playhead_ms >= r.start_ms && playhead_ms < r.end_ms {
                return r.end_ms.saturating_sub(playhead_ms);
            }
        }
        0
    }

    /// Finds the stored segment containing `time_ms`, if any.
    pub fn segment_at(&self, time_ms: u64) -> Option<&MediaSegment> {
        self.segments
            .iter()
            .find(|s| time_ms >= s.start_ms && time_ms < s.end_ms)
    }
}

// ---------------------------------------------------------------------------
// Adaptive Bitrate (ABR) Controller
// ---------------------------------------------------------------------------

/// Standard YouTube/DASH video quality ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum QualityRung {
    P360,
    P480,
    P720,
    P1080,
    P1440,
    P2160,
}

impl QualityRung {
    /// All quality rungs ordered from lowest to highest.
    pub const ALL: [QualityRung; 6] = [
        QualityRung::P360,
        QualityRung::P480,
        QualityRung::P720,
        QualityRung::P1080,
        QualityRung::P1440,
        QualityRung::P2160,
    ];

    /// Vertical resolution in pixels.
    #[inline]
    pub const fn height(self) -> u32 {
        match self {
            QualityRung::P360 => 360,
            QualityRung::P480 => 480,
            QualityRung::P720 => 720,
            QualityRung::P1080 => 1080,
            QualityRung::P1440 => 1440,
            QualityRung::P2160 => 2160,
        }
    }

    /// Nominal required video bitrate in bits per second.
    #[inline]
    pub const fn target_bitrate_bps(self) -> u64 {
        match self {
            QualityRung::P360 => 750_000,
            QualityRung::P480 => 1_500_000,
            QualityRung::P720 => 3_000_000,
            QualityRung::P1080 => 6_000_000,
            QualityRung::P1440 => 12_000_000,
            QualityRung::P2160 => 25_000_000,
        }
    }

    /// Zero-based ladder index (`0` = 360p, `5` = 2160p).
    #[inline]
    pub const fn index(self) -> usize {
        match self {
            QualityRung::P360 => 0,
            QualityRung::P480 => 1,
            QualityRung::P720 => 2,
            QualityRung::P1080 => 3,
            QualityRung::P1440 => 4,
            QualityRung::P2160 => 5,
        }
    }

    /// Converts an index (clamped to `0..=5`) into a [`QualityRung`].
    #[inline]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            0 => QualityRung::P360,
            1 => QualityRung::P480,
            2 => QualityRung::P720,
            3 => QualityRung::P1080,
            4 => QualityRung::P1440,
            _ => QualityRung::P2160,
        }
    }

    /// One rung higher (clamped at [`QualityRung::P2160`]).
    #[inline]
    pub const fn step_up(self) -> Self {
        Self::from_index(self.index() + 1)
    }

    /// One rung lower (clamped at [`QualityRung::P360`]).
    #[inline]
    pub const fn step_down(self) -> Self {
        Self::from_index(self.index().saturating_sub(1))
    }
}

/// Tuning parameters for [`AbrController`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbrConfig {
    /// EWMA smoothing factor in `(0.0, 1.0]`. Higher values react faster.
    pub ewma_alpha: f64,
    /// Fraction of estimated throughput considered safe to consume (e.g. `0.80`).
    pub safety_margin: f64,
    /// Buffered-ahead threshold (ms) below which rebuffer-avoidance downshift fires.
    pub low_buffer_ms: u64,
    /// Critical buffer threshold (ms) triggering immediate panic drop to `P360`.
    pub critical_buffer_ms: u64,
    /// Minimum buffered-ahead duration (ms) required before upshifting.
    pub upshift_buffer_ms: u64,
    /// Consecutive eligible evaluations required before stepping up one rung.
    pub upshift_hysteresis_samples: u32,
    /// Maximum allowed quality rung (e.g. display height or user cap).
    pub max_rung: QualityRung,
}

impl Default for AbrConfig {
    fn default() -> Self {
        Self {
            ewma_alpha: 0.30,
            safety_margin: 0.80,
            low_buffer_ms: 4_000,
            critical_buffer_ms: 1_500,
            upshift_buffer_ms: 10_000,
            upshift_hysteresis_samples: 3,
            max_rung: QualityRung::P2160,
        }
    }
}

/// Why [`AbrController::select_quality`] chose a particular rung.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbrReason {
    Hold,
    Upshift,
    BandwidthDownshift,
    RebufferAvoidance,
    CriticalRebufferPanic,
}

/// Output of [`AbrController::select_quality`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbrDecision {
    pub selected: QualityRung,
    pub estimated_bps: u64,
    pub reason: AbrReason,
}

/// EWMA throughput + buffer-occupancy Adaptive Bitrate controller.
#[derive(Clone, Debug)]
pub struct AbrController {
    config: AbrConfig,
    current_rung: QualityRung,
    ewma_bps: Option<f64>,
    upshift_streak: u32,
    sample_count: u64,
}

impl AbrController {
    /// Creates an ABR controller starting at `initial_rung` with `config`.
    pub fn new(initial_rung: QualityRung, config: AbrConfig) -> Self {
        let clamped = initial_rung.min(config.max_rung);
        Self {
            config,
            current_rung: clamped,
            ewma_bps: None,
            upshift_streak: 0,
            sample_count: 0,
        }
    }

    /// Creates an ABR controller with default tuning, starting at 720p.
    pub fn with_defaults() -> Self {
        Self::new(QualityRung::P720, AbrConfig::default())
    }

    /// Records a completed segment download sample (`bytes` downloaded in `duration_ms`).
    pub fn record_sample(&mut self, bytes: usize, duration_ms: u64) {
        if bytes == 0 || duration_ms == 0 {
            return;
        }
        let sample_bps = (bytes as f64) * 8.0 * 1000.0 / (duration_ms as f64);
        let alpha = self.config.ewma_alpha.clamp(0.01, 1.0);
        self.ewma_bps = Some(match self.ewma_bps {
            Some(prev) => alpha * sample_bps + (1.0 - alpha) * prev,
            None => sample_bps,
        });
        self.sample_count += 1;
    }

    /// Current EWMA bandwidth estimate in bits per second (`0` if no samples yet).
    #[inline]
    pub fn estimated_bandwidth_bps(&self) -> u64 {
        self.ewma_bps.map_or(0, |v| if v > 0.0 { v as u64 } else { 0 })
    }

    /// Currently active quality rung.
    #[inline]
    pub const fn current_rung(&self) -> QualityRung {
        self.current_rung
    }

    /// Number of valid throughput samples recorded so far.
    #[inline]
    pub const fn sample_count(&self) -> u64 {
        self.sample_count
    }

    /// Updates the maximum allowed quality rung, immediately clamping `current_rung`.
    pub fn set_max_rung(&mut self, max_rung: QualityRung) {
        self.config.max_rung = max_rung;
        if self.current_rung > max_rung {
            self.current_rung = max_rung;
            self.upshift_streak = 0;
        }
    }

    /// Selects the optimal video quality rung given `buffered_ahead_ms`.
    pub fn select_quality(&mut self, buffered_ahead_ms: u64) -> AbrDecision {
        let est_bps = self.estimated_bandwidth_bps();

        // 1. Critical rebuffer panic: drop immediately to P360 to prevent stall.
        if buffered_ahead_ms <= self.config.critical_buffer_ms {
            self.upshift_streak = 0;
            let changed = self.current_rung != QualityRung::P360;
            self.current_rung = QualityRung::P360;
            return AbrDecision {
                selected: self.current_rung,
                estimated_bps: est_bps,
                reason: if changed {
                    AbrReason::CriticalRebufferPanic
                } else {
                    AbrReason::Hold
                },
            };
        }

        // Compute highest rung supported by safety-margined throughput.
        let safe_bps = match self.ewma_bps {
            Some(bw) => (bw * self.config.safety_margin.clamp(0.1, 1.0)) as u64,
            None => self.current_rung.target_bitrate_bps(),
        };
        let bw_ideal = self.highest_rung_for_bps(safe_bps);

        // 2. Low-buffer rebuffer avoidance: step down at least one rung (or to bw_ideal).
        if buffered_ahead_ms < self.config.low_buffer_ms {
            self.upshift_streak = 0;
            let target = self.current_rung.step_down().min(bw_ideal);
            let reason = if target < self.current_rung {
                self.current_rung = target;
                AbrReason::RebufferAvoidance
            } else {
                AbrReason::Hold
            };
            return AbrDecision {
                selected: self.current_rung,
                estimated_bps: est_bps,
                reason,
            };
        }

        // 3. Immediate bandwidth downshift if estimated throughput cannot sustain current rung.
        if bw_ideal < self.current_rung {
            self.upshift_streak = 0;
            self.current_rung = bw_ideal;
            return AbrDecision {
                selected: self.current_rung,
                estimated_bps: est_bps,
                reason: AbrReason::BandwidthDownshift,
            };
        }

        // 4. Hysteresis-gated upshift when both throughput and buffer occupancy are healthy.
        if bw_ideal > self.current_rung && buffered_ahead_ms >= self.config.upshift_buffer_ms {
            self.upshift_streak = self.upshift_streak.saturating_add(1);
            let required = self.config.upshift_hysteresis_samples.max(1);
            if self.upshift_streak >= required {
                self.current_rung = self
                    .current_rung
                    .step_up()
                    .min(bw_ideal)
                    .min(self.config.max_rung);
                self.upshift_streak = 0;
                return AbrDecision {
                    selected: self.current_rung,
                    estimated_bps: est_bps,
                    reason: AbrReason::Upshift,
                };
            }
            return AbrDecision {
                selected: self.current_rung,
                estimated_bps: est_bps,
                reason: AbrReason::Hold,
            };
        }

        // 5. Hold steady and reset any partial upshift streak if conditions dipped.
        if bw_ideal <= self.current_rung || buffered_ahead_ms < self.config.upshift_buffer_ms {
            self.upshift_streak = 0;
        }
        AbrDecision {
            selected: self.current_rung,
            estimated_bps: est_bps,
            reason: AbrReason::Hold,
        }
    }

    fn highest_rung_for_bps(&self, safe_bps: u64) -> QualityRung {
        let mut best = QualityRung::P360;
        for rung in QualityRung::ALL {
            if rung > self.config.max_rung {
                break;
            }
            if rung.target_bitrate_bps() <= safe_bps {
                best = rung;
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn make_seg(start_ms: u64, end_ms: u64, bytes: usize) -> MediaSegment {
        MediaSegment::new(start_ms, end_ms, 1080, true, vec![0xAB; bytes])
    }

    #[test]
    fn time_range_coalescing_and_gap_detection() {
        let mut buf = SourceBuffer::new(1024 * 1024, 5_000).with_gap_tolerance(50);

        // Append out-of-order segments with a tiny 20ms jitter (coalesced) and a real 4s gap.
        buf.append_segment(make_seg(10_000, 14_000, 100), 0).unwrap();
        buf.append_segment(make_seg(0, 4_000, 100), 0).unwrap();
        buf.append_segment(make_seg(4_020, 6_000, 100), 0).unwrap();

        let ranges = buf.buffered_ranges();
        assert_eq!(
            ranges,
            vec![
                TimeRange::new(0, 6_000),
                TimeRange::new(10_000, 14_000),
            ]
        );

        // From playhead inside first range, next gap is [6_000, 10_000).
        assert_eq!(buf.next_gap_after(2_000), Some(TimeRange::new(6_000, 10_000)));
        assert_eq!(buf.buffered_ahead_ms(2_000), 4_000);

        // From playhead inside the gap, next gap is [7_500, 10_000).
        assert_eq!(buf.next_gap_after(7_500), Some(TimeRange::new(7_500, 10_000)));
        assert_eq!(buf.buffered_ahead_ms(7_500), 0);

        // From playhead in final range, no bounded gap ahead.
        assert_eq!(buf.next_gap_after(11_000), None);
        assert_eq!(buf.buffered_ahead_ms(11_000), 3_000);
    }

    #[test]
    fn bounded_source_buffer_evicts_played_segments_behind_keep_window() {
        // Budget = 300 bytes, keep_behind = 4_000ms.
        let mut buf = SourceBuffer::new(300, 4_000);

        // 3 segments of 100 bytes each: [0..4s], [4..8s], [8..12s] -> 300 bytes full.
        buf.append_segment(make_seg(0, 4_000, 100), 0).unwrap();
        buf.append_segment(make_seg(4_000, 8_000, 100), 0).unwrap();
        buf.append_segment(make_seg(8_000, 12_000, 100), 0).unwrap();
        assert_eq!(buf.buffered_bytes(), 300);

        // Playhead advances to 10_000ms -> cutoff = 6_000ms -> [0..4s] is eligible for eviction.
        let res = buf.append_segment(make_seg(12_000, 16_000, 100), 10_000).unwrap();
        assert_eq!(res.evicted_segments, 1);
        assert_eq!(res.evicted_bytes, 100);
        assert_eq!(res.buffered_bytes, 300);
        assert!(buf.segment_at(1_000).is_none());
        assert!(buf.segment_at(5_000).is_some());
        assert!(buf.segment_at(13_000).is_some());
    }

    #[test]
    fn source_buffer_remove_range_and_error_bounds() {
        let mut buf = SourceBuffer::new(200, 2_000);

        assert_eq!(
            buf.append_segment(make_seg(5_000, 5_000, 10), 0),
            Err(SourceBufferError::InvalidTimeRange)
        );
        assert_eq!(
            buf.append_segment(make_seg(0, 2_000, 201), 0),
            Err(SourceBufferError::SegmentExceedsBudget {
                segment_bytes: 201,
                max_bytes: 200,
            })
        );

        buf.append_segment(make_seg(0, 4_000, 100), 0).unwrap();
        buf.append_segment(make_seg(4_000, 8_000, 100), 0).unwrap();

        // Replacing same range [4_000, 8_000) succeeds without exceeding budget.
        buf.append_segment(make_seg(4_000, 8_000, 80), 0).unwrap();
        assert_eq!(buf.buffered_bytes(), 180);

        // Removing [3_000, 5_000) overlaps both segments and clears both.
        let freed = buf.remove_range(3_000, 5_000);
        assert_eq!(freed, 180);
        assert_eq!(buf.buffered_bytes(), 0);
        assert!(buf.buffered_ranges().is_empty());
    }

    #[test]
    fn abr_controller_ewma_hysteresis_upshift_and_rebuffer_downshift() {
        let mut abr = AbrController::new(
            QualityRung::P720,
            AbrConfig {
                ewma_alpha: 0.5,
                safety_margin: 0.80,
                low_buffer_ms: 4_000,
                critical_buffer_ms: 1_500,
                upshift_buffer_ms: 10_000,
                upshift_hysteresis_samples: 3,
                max_rung: QualityRung::P2160,
            },
        );

        // Feed fast 40 Mbps samples (5 MB in 1000ms = 40_000_000 bps -> safe 32 Mbps >= 25 Mbps 4K).
        abr.record_sample(5_000_000, 1_000);
        assert_eq!(abr.estimated_bandwidth_bps(), 40_000_000);

        // Hysteresis requires 3 consecutive healthy-buffer evaluations before stepping up 720p -> 1080p.
        let d1 = abr.select_quality(12_000);
        assert_eq!(d1.selected, QualityRung::P720);
        assert_eq!(d1.reason, AbrReason::Hold);

        let d2 = abr.select_quality(12_000);
        assert_eq!(d2.selected, QualityRung::P720);
        assert_eq!(d2.reason, AbrReason::Hold);

        let d3 = abr.select_quality(12_000);
        assert_eq!(d3.selected, QualityRung::P1080);
        assert_eq!(d3.reason, AbrReason::Upshift);

        // Low buffer (< 4_000ms) triggers immediate rebuffer-avoidance downshift even with high throughput.
        let d4 = abr.select_quality(3_000);
        assert_eq!(d4.selected, QualityRung::P720);
        assert_eq!(d4.reason, AbrReason::RebufferAvoidance);

        // Critical buffer (<= 1_500ms) panics straight to 360p.
        let d5 = abr.select_quality(1_000);
        assert_eq!(d5.selected, QualityRung::P360);
        assert_eq!(d5.reason, AbrReason::CriticalRebufferPanic);
    }

    #[test]
    fn abr_controller_bandwidth_downshift_and_max_rung_cap() {
        let mut abr = AbrController::new(QualityRung::P1440, AbrConfig::default());

        // 2 Mbps throughput (250 KB in 1s) -> safe 1.6 Mbps -> P480 (1.5 Mbps).
        abr.record_sample(250_000, 1_000);
        let dec = abr.select_quality(15_000);
        assert_eq!(dec.selected, QualityRung::P480);
        assert_eq!(dec.reason, AbrReason::BandwidthDownshift);

        // Max rung cap immediately clamps current rung.
        abr.set_max_rung(QualityRung::P360);
        assert_eq!(abr.current_rung(), QualityRung::P360);
    }

    #[test]
    fn source_buffer_protects_active_playhead_segment_and_evicts_far_future() {
        // Budget = 200 bytes, keep_behind = 5_000ms.
        let mut buf = SourceBuffer::new(200, 5_000);
        // Playhead is at 2_000ms inside [0..4_000) (100 bytes), plus a far-future segment [20_000..24_000) (100 bytes).
        buf.append_segment(make_seg(0, 4_000, 100), 2_000).unwrap();
        buf.append_segment(make_seg(20_000, 24_000, 100), 2_000).unwrap();

        // Appending [4_000..8_000) (100 bytes) should evict far-future [20_000..24_000), keeping active [0..4_000).
        let res = buf.append_segment(make_seg(4_000, 8_000, 100), 2_000).unwrap();
        assert_eq!(res.evicted_segments, 1);
        assert!(buf.segment_at(2_000).is_some());
        assert!(buf.segment_at(5_000).is_some());
        assert!(buf.segment_at(21_000).is_none());

        // Appending [8_000..12_000) (150 bytes) cannot evict [0..4_000) (active) or [4_000..8_000) (closer than 8_000) -> QuotaExceeded.
        assert_eq!(
            buf.append_segment(make_seg(8_000, 12_000, 150), 2_000),
            Err(SourceBufferError::QuotaExceeded {
                needed_bytes: 150,
                available_bytes: 0,
            })
        );
    }

    #[test]
    fn abr_upshift_hysteresis_resets_on_buffer_dip_and_climbs_to_4k() {
        let mut abr = AbrController::new(
            QualityRung::P1080,
            AbrConfig {
                ewma_alpha: 1.0,
                safety_margin: 0.80,
                low_buffer_ms: 4_000,
                critical_buffer_ms: 1_500,
                upshift_buffer_ms: 10_000,
                upshift_hysteresis_samples: 2,
                max_rung: QualityRung::P2160,
            },
        );
        // 50 Mbps -> safe 40 Mbps (>= 25 Mbps 4K).
        abr.record_sample(6_250_000, 1_000);

        // 1st healthy eval builds streak = 1.
        assert_eq!(abr.select_quality(12_000).reason, AbrReason::Hold);
        // Buffer dips below upshift_buffer_ms (but above low_buffer_ms) -> streak resets to 0.
        assert_eq!(abr.select_quality(8_000).reason, AbrReason::Hold);
        // Now needs 2 consecutive healthy evals again to step 1080p -> 1440p.
        assert_eq!(abr.select_quality(12_000).reason, AbrReason::Hold);
        let up1 = abr.select_quality(12_000);
        assert_eq!(up1.selected, QualityRung::P1440);
        assert_eq!(up1.reason, AbrReason::Upshift);

        // 2 more healthy evals climb 1440p -> 2160p (4K).
        assert_eq!(abr.select_quality(15_000).reason, AbrReason::Hold);
        let up2 = abr.select_quality(15_000);
        assert_eq!(up2.selected, QualityRung::P2160);
        assert_eq!(up2.reason, AbrReason::Upshift);
    }
}
