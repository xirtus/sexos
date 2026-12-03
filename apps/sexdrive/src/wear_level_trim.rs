// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Smart TRIM/DISCARD range coalescer and NVMe thermal-throttling advisor for
//! `sexdrive` (`no_std`, zero-heap).
//!
//! Features:
//! - `TrimCoalescer`: fixed-capacity sorted range table that merges contiguous
//!   and overlapping freed LBA ranges, deduplicates subsets, aligns emitted
//!   DISCARD commands inward to flash erase-block boundaries (retaining
//!   unaligned edge fragments until adjacent frees complete a full block), and
//!   rate-limits background TRIM batches when interactive/realtime I/O is active.
//! - `ThermalThrottleAdvisor`: maps NVMe composite temperature (°C), SMART
//!   media error count, and critical-warning bitmask to recommended I/O
//!   queue-depth caps with thermal cool-down hysteresis.
//!
//! Designed to compile both inside `apps/sexdrive` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// Maximum number of pending coalesced TRIM ranges (matches NVMe DSM 256-range cap).
pub const MAX_TRIM_RANGES: usize = 256;

/// Default flash erase-block size in 512-byte sectors (2048 sectors = 1 MiB).
pub const DEFAULT_ERASE_BLOCK_SECTORS: u64 = 2048;

/// Thermal threshold constants aligned with `apps/sexdrive/src/health.rs`.
pub const TEMP_WARM_C: i32 = 65;
pub const TEMP_WARNING_C: i32 = 70;
pub const TEMP_SEVERE_C: i32 = 75;
pub const TEMP_CRITICAL_C: i32 = 80;
pub const DEFAULT_HYSTERESIS_C: i32 = 3;

/// Media error count threshold that triggers emergency depth-1 throttling.
pub const MEDIA_ERRORS_EMERGENCY_THRESHOLD: u64 = 16;

/// A contiguous LBA range `[lba, lba + sector_count)` queued for TRIM/DISCARD.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrimRange {
    pub lba: u64,
    pub sector_count: u64,
}

impl TrimRange {
    pub const EMPTY: Self = Self {
        lba: 0,
        sector_count: 0,
    };

    #[inline]
    pub const fn new(lba: u64, sector_count: u64) -> Self {
        Self { lba, sector_count }
    }

    /// Exclusive end LBA, saturating on overflow.
    #[inline]
    pub const fn end(&self) -> u64 {
        self.lba.saturating_add(self.sector_count)
    }

    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.sector_count == 0
    }
}

/// Snapshot of foreground I/O activity used to rate-limit background TRIM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoActivity {
    /// Active `RealtimeRead` commands currently in flight or queued.
    pub realtime_in_flight: u32,
    /// Active `InteractiveRead` commands currently in flight or queued.
    pub interactive_in_flight: u32,
    /// Monotonic scheduler tick.
    pub now_tick: u64,
}

/// Configuration for `TrimCoalescer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrimConfig {
    /// Flash erase-block alignment in logical sectors (`<= 1` disables alignment).
    pub erase_block_sectors: u64,
    /// Maximum ranges emitted per batch when the drive is idle.
    pub idle_max_ranges: usize,
    /// Maximum ranges emitted per batch when interactive (non-realtime) I/O is active.
    pub interactive_max_ranges: usize,
    /// Minimum ticks between TRIM batches while interactive I/O is active.
    pub interactive_cooldown_ticks: u64,
    /// Minimum ticks between TRIM batches while idle.
    pub idle_cooldown_ticks: u64,
}

impl TrimConfig {
    pub const fn default_config() -> Self {
        Self {
            erase_block_sectors: DEFAULT_ERASE_BLOCK_SECTORS,
            idle_max_ranges: 32,
            interactive_max_ranges: 2,
            interactive_cooldown_ticks: 8,
            idle_cooldown_ticks: 0,
        }
    }
}

/// Telemetry counters for `TrimCoalescer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrimTelemetry {
    pub ranges_submitted: u64,
    pub ranges_merged_or_deduped: u64,
    pub ranges_emitted: u64,
    pub sectors_trimmed: u64,
    pub deferred_for_io: u64,
    pub dropped_full: u64,
}

impl TrimTelemetry {
    pub const fn new() -> Self {
        Self {
            ranges_submitted: 0,
            ranges_merged_or_deduped: 0,
            ranges_emitted: 0,
            sectors_trimmed: 0,
            deferred_for_io: 0,
            dropped_full: 0,
        }
    }
}

#[inline]
const fn align_up(val: u64, align: u64) -> u64 {
    if align <= 1 {
        return val;
    }
    let rem = val % align;
    if rem == 0 {
        val
    } else {
        val.saturating_add(align - rem)
    }
}

#[inline]
const fn align_down(val: u64, align: u64) -> u64 {
    if align <= 1 {
        return val;
    }
    val - (val % align)
}

/// Fixed-capacity TRIM/DISCARD range coalescer with erase-block alignment and
/// interactive I/O rate limiting.
pub struct TrimCoalescer<const CAP: usize = MAX_TRIM_RANGES> {
    ranges: [TrimRange; CAP],
    len: usize,
    config: TrimConfig,
    last_emit_tick: Option<u64>,
    telemetry: TrimTelemetry,
}

impl<const CAP: usize> TrimCoalescer<CAP> {
    /// Creates a new coalescer with default configuration.
    pub const fn new() -> Self {
        Self::with_config(TrimConfig::default_config())
    }

    /// Creates a new coalescer with custom alignment and rate-limit settings.
    pub const fn with_config(config: TrimConfig) -> Self {
        Self {
            ranges: [TrimRange::EMPTY; CAP],
            len: 0,
            config,
            last_emit_tick: None,
            telemetry: TrimTelemetry::new(),
        }
    }

    /// Number of coalesced pending ranges currently held.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no ranges are pending.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Slice of sorted, non-overlapping pending ranges.
    #[inline]
    pub fn pending(&self) -> &[TrimRange] {
        &self.ranges[..self.len]
    }

    /// Snapshot of TRIM telemetry counters.
    #[inline]
    pub const fn telemetry(&self) -> TrimTelemetry {
        self.telemetry
    }

    /// Adds a freed LBA range, merging any contiguous or overlapping existing
    /// ranges and deduplicating subsets.
    ///
    /// Returns `true` if accepted, or `false` if the range was empty or the
    /// fixed-capacity table was full and could not merge the new range.
    pub fn add_range(&mut self, lba: u64, sector_count: u64) -> bool {
        if sector_count == 0 {
            return false;
        }
        self.telemetry.ranges_submitted = self.telemetry.ranges_submitted.saturating_add(1);

        let new_start = lba;
        let new_end = lba.saturating_add(sector_count);

        // Find first index `first` where existing.end() >= new_start (could overlap or touch).
        let mut first = 0usize;
        while first < self.len && self.ranges[first].end() < new_start {
            first += 1;
        }

        // Find range `[first..last)` of existing entries that overlap or touch `[new_start, new_end)`.
        let mut merged_start = new_start;
        let mut merged_end = new_end;
        let mut last = first;
        while last < self.len && self.ranges[last].lba <= merged_end {
            if self.ranges[last].lba < merged_start {
                merged_start = self.ranges[last].lba;
            }
            if self.ranges[last].end() > merged_end {
                merged_end = self.ranges[last].end();
            }
            last += 1;
        }

        let merged = TrimRange::new(merged_start, merged_end.saturating_sub(merged_start));
        let overlap_count = last - first;

        if overlap_count > 0 {
            // Replace `[first..last)` with the single merged range.
            self.ranges[first] = merged;
            let removed = overlap_count - 1;
            if removed > 0 {
                let mut i = first + 1;
                while i + removed < self.len {
                    self.ranges[i] = self.ranges[i + removed];
                    i += 1;
                }
                self.len -= removed;
            }
            self.telemetry.ranges_merged_or_deduped = self
                .telemetry
                .ranges_merged_or_deduped
                .saturating_add(overlap_count as u64);
            return true;
        }

        // Disjoint insertion at `first`.
        if self.len >= CAP {
            self.telemetry.dropped_full = self.telemetry.dropped_full.saturating_add(1);
            return false;
        }

        let mut i = self.len;
        while i > first {
            self.ranges[i] = self.ranges[i - 1];
            i -= 1;
        }
        self.ranges[first] = merged;
        self.len += 1;
        true
    }

    /// Emits up to `out.len()` erase-block-aligned TRIM ranges into `out`,
    /// respecting interactive/realtime I/O rate limits.
    ///
    /// Unaligned head/tail fragments remain in the coalescer so subsequent
    /// adjacent frees can complete an erase block without ever discarding
    /// live sectors.
    pub fn drain_aligned_batch(&mut self, activity: IoActivity, out: &mut [TrimRange]) -> usize {
        if out.is_empty() || self.len == 0 {
            return 0;
        }

        // Pause background TRIM completely while realtime reads are active.
        if activity.realtime_in_flight > 0 {
            self.telemetry.deferred_for_io = self.telemetry.deferred_for_io.saturating_add(1);
            return 0;
        }

        let (batch_limit, cooldown) = if activity.interactive_in_flight > 0 {
            (
                self.config.interactive_max_ranges,
                self.config.interactive_cooldown_ticks,
            )
        } else {
            (self.config.idle_max_ranges, self.config.idle_cooldown_ticks)
        };

        if batch_limit == 0 {
            self.telemetry.deferred_for_io = self.telemetry.deferred_for_io.saturating_add(1);
            return 0;
        }

        if let Some(last_tick) = self.last_emit_tick {
            if activity.now_tick.saturating_sub(last_tick) < cooldown {
                self.telemetry.deferred_for_io = self.telemetry.deferred_for_io.saturating_add(1);
                return 0;
            }
        }

        let max_emit = batch_limit.min(out.len());
        let eb = self.config.erase_block_sectors;
        let mut emitted = 0usize;
        let mut idx = 0usize;

        while idx < self.len && emitted < max_emit {
            let r = self.ranges[idx];
            let start = r.lba;
            let end = r.end();
            let aligned_start = align_up(start, eb);
            let aligned_end = align_down(end, eb);

            if aligned_end <= aligned_start {
                // Range does not cover a full erase block yet; keep it pending.
                idx += 1;
                continue;
            }

            let trimmed = TrimRange::new(aligned_start, aligned_end - aligned_start);
            out[emitted] = trimmed;
            emitted += 1;
            self.telemetry.ranges_emitted = self.telemetry.ranges_emitted.saturating_add(1);
            self.telemetry.sectors_trimmed = self
                .telemetry
                .sectors_trimmed
                .saturating_add(trimmed.sector_count);

            let has_head = aligned_start > start;
            let has_tail = end > aligned_end;

            match (has_head, has_tail) {
                (false, false) => {
                    // Entire range consumed; remove entry at `idx`.
                    self.remove_at(idx);
                }
                (true, false) => {
                    self.ranges[idx] = TrimRange::new(start, aligned_start - start);
                    idx += 1;
                }
                (false, true) => {
                    self.ranges[idx] = TrimRange::new(aligned_end, end - aligned_end);
                    idx += 1;
                }
                (true, true) => {
                    let head = TrimRange::new(start, aligned_start - start);
                    let tail = TrimRange::new(aligned_end, end - aligned_end);
                    self.ranges[idx] = head;
                    if self.len < CAP {
                        self.insert_at(idx + 1, tail);
                        idx += 2;
                    } else {
                        // Table full: keep head fragment and drop tail rather than corrupting order.
                        self.telemetry.dropped_full = self.telemetry.dropped_full.saturating_add(1);
                        idx += 1;
                    }
                }
            }
        }

        if emitted > 0 {
            self.last_emit_tick = Some(activity.now_tick);
        }
        emitted
    }

    fn remove_at(&mut self, idx: usize) {
        let mut i = idx;
        while i + 1 < self.len {
            self.ranges[i] = self.ranges[i + 1];
            i += 1;
        }
        self.len -= 1;
    }

    fn insert_at(&mut self, idx: usize, item: TrimRange) {
        let mut i = self.len;
        while i > idx {
            self.ranges[i] = self.ranges[i - 1];
            i -= 1;
        }
        self.ranges[idx] = item;
        self.len += 1;
    }
}

/// Thermal/reliability throttling severity level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ThrottleLevel {
    /// Full queue depth, background TRIM allowed.
    None = 0,
    /// Mild cap (75% depth), background TRIM allowed.
    Mild = 1,
    /// Moderate cap (50% depth), background TRIM paused.
    Moderate = 2,
    /// Severe cap (25% depth, capped <= 4 on media errors), background TRIM paused.
    Severe = 3,
    /// Emergency cap (depth 1), background TRIM paused.
    Emergency = 4,
}

/// Queue-depth and TRIM policy recommendation emitted by `ThermalThrottleAdvisor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueDepthAdvice {
    /// Recommended maximum in-flight NVMe I/O queue depth (`>= 1`).
    pub recommended_depth: u32,
    /// Active throttle severity level.
    pub level: ThrottleLevel,
    /// True if background TRIM should be paused to reduce thermal/media stress.
    pub pause_background_trim: bool,
    /// True if composite temperature contributed to the cap.
    pub thermal_limited: bool,
    /// True if SMART media errors or critical warnings contributed to the cap.
    pub media_error_limited: bool,
}

/// Stateful NVMe thermal and SMART media-error queue-depth throttling advisor
/// with cool-down hysteresis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThermalThrottleAdvisor {
    max_queue_depth: u32,
    hysteresis_c: i32,
    current_thermal_level: ThrottleLevel,
}

impl ThermalThrottleAdvisor {
    /// Creates an advisor for a controller with `max_queue_depth` entries.
    pub const fn new(max_queue_depth: u32) -> Self {
        Self::with_hysteresis(max_queue_depth, DEFAULT_HYSTERESIS_C)
    }

    /// Creates an advisor with explicit cool-down hysteresis in degrees Celsius.
    pub const fn with_hysteresis(max_queue_depth: u32, hysteresis_c: i32) -> Self {
        let cap = if max_queue_depth == 0 {
            1
        } else {
            max_queue_depth
        };
        let hyst = if hysteresis_c < 0 { 0 } else { hysteresis_c };
        Self {
            max_queue_depth: cap,
            hysteresis_c: hyst,
            current_thermal_level: ThrottleLevel::None,
        }
    }

    /// Current thermal-only throttle level (after hysteresis).
    #[inline]
    pub const fn thermal_level(&self) -> ThrottleLevel {
        self.current_thermal_level
    }

    /// Evaluates composite temperature (°C), SMART `media_errors`, and SMART
    /// `critical_warning` bitmask, updating hysteresis state and returning a
    /// `QueueDepthAdvice`.
    pub fn advise(
        &mut self,
        composite_temp_c: i32,
        media_errors: u64,
        critical_warning: u8,
    ) -> QueueDepthAdvice {
        let thermal_level = self.update_thermal_level(composite_temp_c);
        let thermal_depth = self.depth_for_level(thermal_level);

        let (media_level, media_depth) = if critical_warning != 0
            || media_errors >= MEDIA_ERRORS_EMERGENCY_THRESHOLD
        {
            (ThrottleLevel::Emergency, 1)
        } else if media_errors > 0 {
            let capped = self.depth_for_level(ThrottleLevel::Severe).min(4).max(1);
            (ThrottleLevel::Severe, capped)
        } else {
            (ThrottleLevel::None, self.max_queue_depth)
        };

        let level = if media_level > thermal_level {
            media_level
        } else {
            thermal_level
        };
        let recommended_depth = thermal_depth.min(media_depth).clamp(1, self.max_queue_depth);
        let pause_background_trim = level >= ThrottleLevel::Moderate;

        QueueDepthAdvice {
            recommended_depth,
            level,
            pause_background_trim,
            thermal_limited: thermal_level > ThrottleLevel::None,
            media_error_limited: media_level > ThrottleLevel::None,
        }
    }

    fn update_thermal_level(&mut self, temp_c: i32) -> ThrottleLevel {
        let raw = Self::raw_thermal_level(temp_c);
        if raw >= self.current_thermal_level {
            // Escalate immediately on rising temperature.
            self.current_thermal_level = raw;
            return raw;
        }

        // De-escalate only once temperature drops below (threshold - hysteresis).
        let mut level = self.current_thermal_level;
        loop {
            let release_below = match level {
                ThrottleLevel::Emergency => TEMP_CRITICAL_C - self.hysteresis_c,
                ThrottleLevel::Severe => TEMP_SEVERE_C - self.hysteresis_c,
                ThrottleLevel::Moderate => TEMP_WARNING_C - self.hysteresis_c,
                ThrottleLevel::Mild => TEMP_WARM_C - self.hysteresis_c,
                ThrottleLevel::None => break,
            };
            if temp_c < release_below {
                level = match level {
                    ThrottleLevel::Emergency => ThrottleLevel::Severe,
                    ThrottleLevel::Severe => ThrottleLevel::Moderate,
                    ThrottleLevel::Moderate => ThrottleLevel::Mild,
                    ThrottleLevel::Mild => ThrottleLevel::None,
                    ThrottleLevel::None => ThrottleLevel::None,
                };
            } else {
                break;
            }
        }
        self.current_thermal_level = level;
        level
    }

    #[inline]
    const fn raw_thermal_level(temp_c: i32) -> ThrottleLevel {
        if temp_c >= TEMP_CRITICAL_C {
            ThrottleLevel::Emergency
        } else if temp_c >= TEMP_SEVERE_C {
            ThrottleLevel::Severe
        } else if temp_c >= TEMP_WARNING_C {
            ThrottleLevel::Moderate
        } else if temp_c >= TEMP_WARM_C {
            ThrottleLevel::Mild
        } else {
            ThrottleLevel::None
        }
    }

    #[inline]
    const fn depth_for_level(&self, level: ThrottleLevel) -> u32 {
        let max_d = self.max_queue_depth;
        let scaled = match level {
            ThrottleLevel::None => max_d,
            ThrottleLevel::Mild => (max_d * 3) / 4,
            ThrottleLevel::Moderate => max_d / 2,
            ThrottleLevel::Severe => max_d / 4,
            ThrottleLevel::Emergency => 1,
        };
        if scaled == 0 {
            1
        } else {
            scaled
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_coalescer_merges_contiguous_overlapping_and_deduplicates_subsets() {
        let mut tc: TrimCoalescer<32> = TrimCoalescer::new();

        // Disjoint insertions out of order
        assert!(tc.add_range(4096, 1024));
        assert!(tc.add_range(0, 1024));
        assert_eq!(tc.len(), 2);

        // Contiguous range bridging [0..1024) + [1024..2048) -> [0..2048)
        assert!(tc.add_range(1024, 1024));
        assert_eq!(tc.len(), 2);
        assert_eq!(tc.pending()[0], TrimRange::new(0, 2048));

        // Duplicate / subset range inside [0..2048) -> deduplicated
        assert!(tc.add_range(512, 512));
        assert_eq!(tc.len(), 2);
        assert_eq!(tc.pending()[0], TrimRange::new(0, 2048));

        // Overlapping bridge connecting [0..2048) and [4096..5120) -> [0..5120)
        assert!(tc.add_range(1500, 3000));
        assert_eq!(tc.len(), 1);
        assert_eq!(tc.pending()[0], TrimRange::new(0, 5120));
        assert!(tc.telemetry().ranges_merged_or_deduped >= 4);
    }

    #[test]
    fn trim_coalescer_aligns_inward_to_erase_blocks_and_retains_edge_fragments() {
        let cfg = TrimConfig {
            erase_block_sectors: 2048,
            idle_max_ranges: 16,
            interactive_max_ranges: 2,
            interactive_cooldown_ticks: 4,
            idle_cooldown_ticks: 0,
        };
        let mut tc: TrimCoalescer<32> = TrimCoalescer::with_config(cfg);
        let idle = IoActivity {
            realtime_in_flight: 0,
            interactive_in_flight: 0,
            now_tick: 10,
        };

        // Partial block [100..2000): smaller than one aligned erase block -> 0 emitted
        assert!(tc.add_range(100, 1900));
        let mut out = [TrimRange::EMPTY; 8];
        assert_eq!(tc.drain_aligned_batch(idle, &mut out), 0);
        assert_eq!(tc.len(), 1);

        // Extend to [100..6500): covers aligned erase blocks [2048..6144) (2 blocks),
        // leaving head [100..2048) and tail [6144..6500).
        assert!(tc.add_range(2000, 4500));
        let n = tc.drain_aligned_batch(idle, &mut out);
        assert_eq!(n, 1);
        assert_eq!(out[0], TrimRange::new(2048, 4096));
        assert_eq!(tc.len(), 2);
        assert_eq!(tc.pending()[0], TrimRange::new(100, 1948));
        assert_eq!(tc.pending()[1], TrimRange::new(6144, 356));

        // Completing [0..100) makes [0..2048) a full erase block!
        assert!(tc.add_range(0, 100));
        let n2 = tc.drain_aligned_batch(idle, &mut out);
        assert_eq!(n2, 1);
        assert_eq!(out[0], TrimRange::new(0, 2048));
        assert_eq!(tc.len(), 1);
        assert_eq!(tc.pending()[0], TrimRange::new(6144, 356));
    }

    #[test]
    fn trim_coalescer_rate_limits_under_interactive_and_pauses_under_realtime() {
        let cfg = TrimConfig {
            erase_block_sectors: 1024,
            idle_max_ranges: 8,
            interactive_max_ranges: 1,
            interactive_cooldown_ticks: 10,
            idle_cooldown_ticks: 0,
        };
        let mut tc: TrimCoalescer<32> = TrimCoalescer::with_config(cfg);
        for i in 0..5u64 {
            // Disjoint aligned erase blocks: [0..1024), [2048..3072), ...
            assert!(tc.add_range(i * 2048, 1024));
        }

        let mut out = [TrimRange::EMPTY; 8];

        // Realtime I/O active -> 0 ranges emitted
        let rt_active = IoActivity {
            realtime_in_flight: 1,
            interactive_in_flight: 0,
            now_tick: 100,
        };
        assert_eq!(tc.drain_aligned_batch(rt_active, &mut out), 0);
        assert_eq!(tc.telemetry().deferred_for_io, 1);

        // Interactive I/O active -> capped to 1 range per batch
        let interactive_t100 = IoActivity {
            realtime_in_flight: 0,
            interactive_in_flight: 2,
            now_tick: 100,
        };
        assert_eq!(tc.drain_aligned_batch(interactive_t100, &mut out), 1);
        assert_eq!(out[0], TrimRange::new(0, 1024));

        // Within cooldown window (tick 105 < 100 + 10) -> deferred
        let interactive_t105 = IoActivity {
            realtime_in_flight: 0,
            interactive_in_flight: 1,
            now_tick: 105,
        };
        assert_eq!(tc.drain_aligned_batch(interactive_t105, &mut out), 0);
        assert_eq!(tc.telemetry().deferred_for_io, 2);

        // After cooldown expires (tick 110) -> 1 more range emitted
        let interactive_t110 = IoActivity {
            realtime_in_flight: 0,
            interactive_in_flight: 1,
            now_tick: 110,
        };
        assert_eq!(tc.drain_aligned_batch(interactive_t110, &mut out), 1);
        assert_eq!(out[0], TrimRange::new(2048, 1024));

        // Idle -> drains remaining 3 ranges in one batch
        let idle_t111 = IoActivity {
            realtime_in_flight: 0,
            interactive_in_flight: 0,
            now_tick: 111,
        };
        assert_eq!(tc.drain_aligned_batch(idle_t111, &mut out), 3);
        assert!(tc.is_empty());
        assert_eq!(tc.telemetry().sectors_trimmed, 5 * 1024);
    }

    #[test]
    fn thermal_throttle_advisor_tiers_hysteresis_and_media_error_caps() {
        let mut advisor = ThermalThrottleAdvisor::with_hysteresis(32, 3);

        // Cool drive: full depth 32
        let a0 = advisor.advise(45, 0, 0);
        assert_eq!(a0.recommended_depth, 32);
        assert_eq!(a0.level, ThrottleLevel::None);
        assert!(!a0.pause_background_trim);

        // Warm (65 °C): 75% => 24
        let a1 = advisor.advise(65, 0, 0);
        assert_eq!(a1.recommended_depth, 24);
        assert_eq!(a1.level, ThrottleLevel::Mild);
        assert!(!a1.pause_background_trim);

        // Warning (70 °C): 50% => 16, pause TRIM
        let a2 = advisor.advise(70, 0, 0);
        assert_eq!(a2.recommended_depth, 16);
        assert_eq!(a2.level, ThrottleLevel::Moderate);
        assert!(a2.pause_background_trim);

        // Severe (75 °C): 25% => 8
        let a3 = advisor.advise(75, 0, 0);
        assert_eq!(a3.recommended_depth, 8);
        assert_eq!(a3.level, ThrottleLevel::Severe);

        // Critical (80 °C): emergency depth 1
        let a4 = advisor.advise(80, 0, 0);
        assert_eq!(a4.recommended_depth, 1);
        assert_eq!(a4.level, ThrottleLevel::Emergency);

        // Hysteresis: cooling to 78 °C (not < 80 - 3 = 77) stays at Emergency
        let a5 = advisor.advise(78, 0, 0);
        assert_eq!(a5.level, ThrottleLevel::Emergency);
        assert_eq!(a5.recommended_depth, 1);

        // Cooling to 76 °C (< 77) releases to Severe (depth 8)
        let a6 = advisor.advise(76, 0, 0);
        assert_eq!(a6.level, ThrottleLevel::Severe);
        assert_eq!(a6.recommended_depth, 8);

        // Cooling all the way to 50 °C restores full depth
        let a7 = advisor.advise(50, 0, 0);
        assert_eq!(a7.level, ThrottleLevel::None);
        assert_eq!(a7.recommended_depth, 32);

        // SMART media errors on a cool drive: 1 error caps depth <= 4 & pauses TRIM
        let a8 = advisor.advise(42, 1, 0);
        assert_eq!(a8.level, ThrottleLevel::Severe);
        assert_eq!(a8.recommended_depth, 4);
        assert!(a8.pause_background_trim);
        assert!(a8.media_error_limited);
        assert!(!a8.thermal_limited);

        // Heavy media errors (>= 16) or critical warning bit -> emergency depth 1
        let a9 = advisor.advise(42, 16, 0);
        assert_eq!(a9.level, ThrottleLevel::Emergency);
        assert_eq!(a9.recommended_depth, 1);

        let a10 = advisor.advise(42, 0, 0x04);
        assert_eq!(a10.level, ThrottleLevel::Emergency);
        assert_eq!(a10.recommended_depth, 1);
    }
}
