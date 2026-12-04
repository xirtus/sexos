// SPDX-License-Identifier: GPL-3.0-only
//! Multi-calendar Free/Busy interval merger and focus-time-aware `SmartSlotFinder`
//! for Dreamroot Calendar (`apps/calendar`).
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

/// Half-open time interval `[start_min, end_min)` expressed in minutes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimeInterval {
    pub start_min: i64,
    pub end_min: i64,
}

impl TimeInterval {
    pub const fn new(start_min: i64, end_min: i64) -> Self {
        Self { start_min, end_min }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.end_min > self.start_min
    }

    #[inline]
    pub const fn duration(self) -> i64 {
        if self.end_min > self.start_min {
            self.end_min - self.start_min
        } else {
            0
        }
    }

    /// Overlap duration in minutes between two intervals (`0` if disjoint or adjacent).
    #[inline]
    pub fn overlap_minutes(self, other: Self) -> i64 {
        let start = self.start_min.max(other.start_min);
        let end = self.end_min.min(other.end_min);
        (end - start).max(0)
    }

    /// Intersect two intervals, returning `None` if empty.
    #[inline]
    pub fn intersect(self, other: Self) -> Option<Self> {
        let start = self.start_min.max(other.start_min);
        let end = self.end_min.min(other.end_min);
        if end > start {
            Some(Self::new(start, end))
        } else {
            None
        }
    }
}

/// Free/Busy, working-hours, and focus-time view for a single attendee calendar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttendeeCalendar {
    pub attendee_id: String,
    /// Existing busy blocks (meetings, OOO, etc.).
    pub busy: Vec<TimeInterval>,
    /// Allowed working-hours windows. Empty means unrestricted within the search window.
    pub working_hours: Vec<TimeInterval>,
    /// Protected deep-work / focus-time blocks.
    pub focus_blocks: Vec<TimeInterval>,
}

impl AttendeeCalendar {
    pub fn new(attendee_id: impl Into<String>) -> Self {
        Self {
            attendee_id: attendee_id.into(),
            busy: Vec::new(),
            working_hours: Vec::new(),
            focus_blocks: Vec::new(),
        }
    }
}

/// Sort and merge overlapping or adjacent valid intervals into minimal disjoint spans.
pub fn merge_intervals(intervals: &[TimeInterval]) -> Vec<TimeInterval> {
    let mut valid: Vec<TimeInterval> = intervals.iter().copied().filter(|i| i.is_valid()).collect();
    if valid.is_empty() {
        return Vec::new();
    }
    valid.sort_unstable_by_key(|i| (i.start_min, i.end_min));

    let mut merged: Vec<TimeInterval> = Vec::with_capacity(valid.len());
    let mut cur = valid[0];
    for next in valid.into_iter().skip(1) {
        if next.start_min <= cur.end_min {
            if next.end_min > cur.end_min {
                cur.end_min = next.end_min;
            }
        } else {
            merged.push(cur);
            cur = next;
        }
    }
    merged.push(cur);
    merged
}

/// Union and merge all busy blocks across `N` attendee calendars.
pub fn merge_multi_calendar_busy(calendars: &[AttendeeCalendar]) -> Vec<TimeInterval> {
    let total: usize = calendars.iter().map(|c| c.busy.len()).sum();
    let mut all = Vec::with_capacity(total);
    for cal in calendars {
        all.extend_from_slice(&cal.busy);
    }
    merge_intervals(&all)
}

/// Intersect two sets of (possibly unsorted/overlapping) intervals.
pub fn intersect_interval_sets(a: &[TimeInterval], b: &[TimeInterval]) -> Vec<TimeInterval> {
    let ma = merge_intervals(a);
    let mb = merge_intervals(b);
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < ma.len() && j < mb.len() {
        if let Some(inter) = ma[i].intersect(mb[j]) {
            out.push(inter);
        }
        if ma[i].end_min < mb[j].end_min {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Subtract `busy` intervals from a single `window`, yielding sorted disjoint free spans.
pub fn invert_busy_to_free(window: TimeInterval, busy: &[TimeInterval]) -> Vec<TimeInterval> {
    if !window.is_valid() {
        return Vec::new();
    }
    let merged_busy = merge_intervals(busy);
    let mut free = Vec::new();
    let mut cursor = window.start_min;

    for b in merged_busy {
        if b.end_min <= window.start_min {
            continue;
        }
        if b.start_min >= window.end_min {
            break;
        }
        if b.start_min > cursor {
            free.push(TimeInterval::new(cursor, b.start_min.min(window.end_min)));
        }
        cursor = cursor.max(b.end_min);
        if cursor >= window.end_min {
            break;
        }
    }

    if cursor < window.end_min {
        free.push(TimeInterval::new(cursor, window.end_min));
    }
    free
}

/// Scheduling query parameters for `SmartSlotFinder`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleRequest {
    /// Required contiguous meeting duration `D` in minutes.
    pub duration_min: i64,
    /// Required free buffer immediately before the meeting (minutes).
    pub buffer_before_min: i64,
    /// Required free buffer immediately after the meeting (minutes).
    pub buffer_after_min: i64,
    /// Step granularity for candidate start times (minutes, e.g. 15).
    pub step_min: i64,
    /// Overall horizon to search within.
    pub search_window: TimeInterval,
    /// Maximum number of ranked candidate slots to return.
    pub max_results: usize,
    /// If `false`, attendee focus blocks are treated as hard busy blocks.
    /// If `true`, slots may overlap focus blocks at a steep score penalty.
    pub allow_focus_overlap: bool,
    /// Minimum contiguous free/focus block length considered useful for deep work (minutes).
    /// Leftover non-zero fragments shorter than this incur fragmentation penalty.
    pub min_useful_focus_min: i64,
}

impl ScheduleRequest {
    pub const fn new(duration_min: i64, search_window: TimeInterval) -> Self {
        Self {
            duration_min,
            buffer_before_min: 0,
            buffer_after_min: 0,
            step_min: 15,
            search_window,
            max_results: 10,
            allow_focus_overlap: false,
            min_useful_focus_min: 60,
        }
    }
}

/// A valid candidate meeting slot ranked by focus-preservation quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateSlot {
    /// Meeting start time (minutes).
    pub start_min: i64,
    /// Meeting end time (`start_min + duration_min`).
    pub end_min: i64,
    /// Overall quality score (higher is better; `base_score - penalty`).
    pub score: i64,
    /// Total penalty accumulated (lower is better).
    pub penalty: i64,
    /// Minutes of overlap with protected focus blocks (0 when `allow_focus_overlap == false`).
    pub focus_overlap_min: i64,
    /// Penalty for shattering or encroaching on focus-time blocks.
    pub focus_fragmentation_penalty: i64,
    /// Penalty for fragmenting the surrounding contiguous free block into small gaps.
    pub gap_fragmentation_penalty: i64,
}

/// Focus-time-aware multi-calendar meeting slot finder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SmartSlotFinder {
    /// Penalty per minute of direct focus-block overlap.
    pub focus_overlap_weight: i64,
    /// Penalty for splitting a contiguous free block into two non-zero sides.
    pub split_block_penalty: i64,
    /// Penalty per minute of "shattered" leftover gap (`0 < gap < min_useful_focus_min`).
    pub shattered_gap_weight: i64,
}

impl Default for SmartSlotFinder {
    fn default() -> Self {
        Self::new()
    }
}

impl SmartSlotFinder {
    pub const fn new() -> Self {
        Self {
            focus_overlap_weight: 20,
            split_block_penalty: 120,
            shattered_gap_weight: 4,
        }
    }

    /// Find and rank optimal contiguous meeting slots across `calendars`.
    ///
    /// - Enforces all attendees' busy blocks + configured pre/post buffer minutes.
    /// - Intersects all attendees' `working_hours` (if non-empty) with `req.search_window`.
    /// - Protects `focus_blocks` either as hard blocks (`!req.allow_focus_overlap`) or
    ///   via focus-overlap & fragmentation penalties (`req.allow_focus_overlap`).
    /// - Returns up to `req.max_results` slots sorted deterministically by
    ///   `(penalty ASC, start_min ASC)` (equivalently `score DESC, start_min ASC`).
    pub fn find_slots(
        &self,
        calendars: &[AttendeeCalendar],
        req: &ScheduleRequest,
    ) -> Vec<CandidateSlot> {
        if req.duration_min <= 0
            || req.max_results == 0
            || !req.search_window.is_valid()
            || req.buffer_before_min < 0
            || req.buffer_after_min < 0
        {
            return Vec::new();
        }
        let step = req.step_min.max(1);

        // 1. Compute common working windows across all attendees within search_window.
        let mut allowed_windows = alloc::vec![req.search_window];
        for cal in calendars {
            if !cal.working_hours.is_empty() {
                allowed_windows = intersect_interval_sets(&allowed_windows, &cal.working_hours);
                if allowed_windows.is_empty() {
                    return Vec::new();
                }
            }
        }

        // 2. Merge hard busy blocks across all attendees.
        let mut hard_busy = merge_multi_calendar_busy(calendars);

        // Collect all focus blocks across attendees.
        let mut all_focus_raw = Vec::new();
        for cal in calendars {
            all_focus_raw.extend_from_slice(&cal.focus_blocks);
        }
        let merged_focus = merge_intervals(&all_focus_raw);

        if !req.allow_focus_overlap && !merged_focus.is_empty() {
            hard_busy.extend_from_slice(&merged_focus);
            hard_busy = merge_intervals(&hard_busy);
        }

        // Expand each hard busy interval by buffers:
        // If a busy block is [B_start, B_end), then:
        // - a meeting ending at E needs E + buffer_after <= B_start  => E <= B_start - buffer_after
        // - a meeting starting at S needs S - buffer_before >= B_end => S >= B_end + buffer_before
        // Equivalently, expand every busy block to [B_start - buffer_after, B_end + buffer_before)
        // when checking against the meeting interval [S, S + D).
        let buffered_busy: Vec<TimeInterval> = hard_busy
            .iter()
            .map(|b| {
                TimeInterval::new(
                    b.start_min.saturating_sub(req.buffer_after_min),
                    b.end_min.saturating_add(req.buffer_before_min),
                )
            })
            .collect();
        let merged_buffered_busy = merge_intervals(&buffered_busy);

        // 3. Compute available free spans inside each allowed working window.
        let mut free_spans = Vec::new();
        for win in &allowed_windows {
            let mut spans = invert_busy_to_free(*win, &merged_buffered_busy);
            free_spans.append(&mut spans);
        }

        // 4. Enumerate candidate start times on `step` grid inside each free span and score them.
        const BASE_SCORE: i64 = 10_000;
        let mut candidates = Vec::new();

        for span in &free_spans {
            if span.duration() < req.duration_min {
                continue;
            }
            let latest_start = span.end_min - req.duration_min;
            // Align first start to the next multiple of `step` relative to search_window.start_min,
            // while also allowing span.start_min itself if it's already aligned.
            let offset = span.start_min - req.search_window.start_min;
            let rem = offset.rem_euclid(step);
            let mut start = if rem == 0 {
                span.start_min
            } else {
                span.start_min + (step - rem)
            };

            while start <= latest_start {
                let end = start + req.duration_min;
                let meeting = TimeInterval::new(start, end);

                let (focus_overlap_min, focus_frag_pen) =
                    self.score_focus_impact(meeting, &merged_focus, req.min_useful_focus_min);
                let gap_frag_pen =
                    self.score_gap_fragmentation(meeting, *span, req.min_useful_focus_min);

                let penalty = focus_overlap_min
                    .saturating_mul(self.focus_overlap_weight)
                    .saturating_add(focus_frag_pen)
                    .saturating_add(gap_frag_pen);

                candidates.push(CandidateSlot {
                    start_min: start,
                    end_min: end,
                    score: BASE_SCORE.saturating_sub(penalty),
                    penalty,
                    focus_overlap_min,
                    focus_fragmentation_penalty: focus_frag_pen,
                    gap_fragmentation_penalty: gap_frag_pen,
                });

                start = start.saturating_add(step);
            }
        }

        // Deterministic sort: lowest penalty first, then earliest start_min.
        candidates.sort_unstable_by_key(|c| (c.penalty, c.start_min));
        if candidates.len() > req.max_results {
            candidates.truncate(req.max_results);
        }
        candidates
    }

    fn score_gap_fragmentation(
        &self,
        meeting: TimeInterval,
        free_span: TimeInterval,
        min_useful_focus_min: i64,
    ) -> i64 {
        let left_rem = meeting.start_min - free_span.start_min;
        let right_rem = free_span.end_min - meeting.end_min;
        let mut pen = 0i64;

        // Splitting a contiguous free block into two non-empty pieces incurs a split penalty.
        if left_rem > 0 && right_rem > 0 {
            pen = pen.saturating_add(self.split_block_penalty);
        }

        // Leftover fragments shorter than `min_useful_focus_min` are shattered deep-work time.
        if left_rem > 0 && left_rem < min_useful_focus_min {
            pen = pen.saturating_add(
                (min_useful_focus_min - left_rem).saturating_mul(self.shattered_gap_weight),
            );
        }
        if right_rem > 0 && right_rem < min_useful_focus_min {
            pen = pen.saturating_add(
                (min_useful_focus_min - right_rem).saturating_mul(self.shattered_gap_weight),
            );
        }
        pen
    }

    fn score_focus_impact(
        &self,
        meeting: TimeInterval,
        focus_blocks: &[TimeInterval],
        min_useful_focus_min: i64,
    ) -> (i64, i64) {
        let mut total_overlap = 0i64;
        let mut frag_penalty = 0i64;

        for f in focus_blocks {
            let ov = meeting.overlap_minutes(*f);
            if ov == 0 {
                continue;
            }
            total_overlap = total_overlap.saturating_add(ov);

            let left_rem = (meeting.start_min - f.start_min).max(0);
            let right_rem = (f.end_min - meeting.end_min).max(0);
            if left_rem > 0 && right_rem > 0 {
                frag_penalty = frag_penalty.saturating_add(self.split_block_penalty * 2);
            }
            if left_rem > 0 && left_rem < min_useful_focus_min {
                frag_penalty = frag_penalty.saturating_add(
                    (min_useful_focus_min - left_rem).saturating_mul(self.shattered_gap_weight * 2),
                );
            }
            if right_rem > 0 && right_rem < min_useful_focus_min {
                frag_penalty = frag_penalty.saturating_add(
                    (min_useful_focus_min - right_rem).saturating_mul(self.shattered_gap_weight * 2),
                );
            }
        }

        (total_overlap, frag_penalty)
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn hm(h: i64, m: i64) -> i64 {
        h * 60 + m
    }

    fn iv(h1: i64, m1: i64, h2: i64, m2: i64) -> TimeInterval {
        TimeInterval::new(hm(h1, m1), hm(h2, m2))
    }

    #[test]
    fn merge_multi_calendar_busy_handles_overlaps_adjacent_and_invalid() {
        let mut alice = AttendeeCalendar::new("alice");
        alice.busy = vec![
            iv(10, 0, 11, 0),
            iv(9, 0, 9, 30),
            iv(10, 0, 10, 0), // zero-length invalid -> ignored
            TimeInterval::new(hm(12, 0), hm(11, 0)), // reversed -> ignored
        ];

        let mut bob = AttendeeCalendar::new("bob");
        bob.busy = vec![
            iv(9, 30, 10, 15), // adjacent to alice 09:00-09:30, overlaps 10:00-11:00
            iv(13, 0, 14, 0),
        ];

        let mut carol = AttendeeCalendar::new("carol");
        carol.busy = vec![iv(13, 30, 14, 30)];

        let merged = merge_multi_calendar_busy(&[alice, bob, carol]);
        assert_eq!(merged, vec![iv(9, 0, 11, 0), iv(13, 0, 14, 30)]);

        let free = invert_busy_to_free(iv(8, 0, 17, 0), &merged);
        assert_eq!(
            free,
            vec![iv(8, 0, 9, 0), iv(11, 0, 13, 0), iv(14, 30, 17, 0)]
        );
    }

    #[test]
    fn buffer_minutes_and_common_working_hours_enforced() {
        let mut alice = AttendeeCalendar::new("alice");
        alice.working_hours = vec![iv(9, 0, 17, 0)];
        alice.busy = vec![iv(10, 0, 11, 0)];

        let mut bob = AttendeeCalendar::new("bob");
        bob.working_hours = vec![iv(10, 0, 16, 0)]; // common working hours: 10:00-16:00
        bob.busy = vec![iv(12, 30, 13, 30)];

        let mut req = ScheduleRequest::new(60, iv(8, 0, 18, 0));
        req.buffer_before_min = 15;
        req.buffer_after_min = 15;
        req.step_min = 15;
        req.max_results = 20;

        let finder = SmartSlotFinder::new();
        let slots = finder.find_slots(&[alice, bob], &req);

        // Between 11:00 (alice ends) and 12:30 (bob starts), with 15m before & 15m after:
        // earliest start = 11:15, latest end = 12:15 => exact 60-min slot 11:15-12:15!
        assert!(slots
            .iter()
            .any(|s| s.start_min == hm(11, 15) && s.end_min == hm(12, 15)));

        // Every returned slot must stay within common working hours [10:00, 16:00]
        // and maintain 15m buffer around [10:00, 11:00) and [12:30, 13:30).
        for s in &slots {
            assert!(s.start_min >= hm(10, 0) && s.end_min <= hm(16, 0));
            let with_buf = TimeInterval::new(s.start_min - 15, s.end_min + 15);
            assert_eq!(with_buf.overlap_minutes(iv(10, 0, 11, 0)), 0);
            assert_eq!(with_buf.overlap_minutes(iv(12, 30, 13, 30)), 0);
        }
    }

    #[test]
    fn focus_fragmentation_prefers_edge_aligned_over_mid_block_split() {
        // Single wide free window 09:00-13:00 (4 hours). Need a 60-min meeting.
        // Edge-aligned slots (09:00-10:00 or 12:00-13:00) leave a single 3-hour contiguous block (0 penalty).
        // Mid-block slots (e.g. 09:30-10:30) leave a 30-min shattered fragment + split penalty.
        let mut org = AttendeeCalendar::new("organizer");
        org.working_hours = vec![iv(9, 0, 13, 0)];

        let mut req = ScheduleRequest::new(60, iv(9, 0, 13, 0));
        req.step_min = 30;
        req.min_useful_focus_min = 60;
        req.max_results = 10;

        let finder = SmartSlotFinder::new();
        let slots = finder.find_slots(&[org], &req);
        assert!(!slots.is_empty());

        // Best slot should be 09:00-10:00 (zero penalty, earliest tie-break over 12:00-13:00).
        assert_eq!(slots[0].start_min, hm(9, 0));
        assert_eq!(slots[0].end_min, hm(10, 0));
        assert_eq!(slots[0].penalty, 0);

        // Second best should be the other edge: 12:00-13:00 (also zero penalty).
        assert_eq!(slots[1].start_min, hm(12, 0));
        assert_eq!(slots[1].end_min, hm(13, 0));
        assert_eq!(slots[1].penalty, 0);

        // A mid-block slot like 09:30-10:30 must have a strictly higher penalty than edge slots.
        let mid = slots.iter().find(|s| s.start_min == hm(9, 30)).unwrap();
        assert!(mid.penalty > slots[0].penalty);
        assert!(mid.gap_fragmentation_penalty > 0);
    }

    #[test]
    fn focus_time_windows_blocked_or_penalized_cleanly() {
        let mut org = AttendeeCalendar::new("organizer");
        org.working_hours = vec![iv(9, 0, 15, 0)];
        org.focus_blocks = vec![iv(9, 0, 12, 0)]; // Morning deep work

        // Hard focus protection: no slots before 12:00.
        let mut req_hard = ScheduleRequest::new(60, iv(9, 0, 15, 0));
        req_hard.allow_focus_overlap = false;
        req_hard.step_min = 30;
        let finder = SmartSlotFinder::new();
        let hard_slots = finder.find_slots(&[org.clone()], &req_hard);
        assert!(!hard_slots.is_empty());
        assert_eq!(hard_slots[0].start_min, hm(12, 0));
        assert!(hard_slots.iter().all(|s| s.start_min >= hm(12, 0)));

        // Soft focus protection: afternoon slots (0 focus overlap) strictly outrank morning focus slots.
        let mut req_soft = ScheduleRequest::new(60, iv(9, 0, 15, 0));
        req_soft.allow_focus_overlap = true;
        req_soft.step_min = 60;
        req_soft.max_results = 10;
        let soft_slots = finder.find_slots(&[org], &req_soft);
        assert_eq!(soft_slots[0].focus_overlap_min, 0);
        assert!(soft_slots[0].start_min >= hm(12, 0));

        // Morning focus-overlapping slots exist but are ranked strictly worse.
        let morning = soft_slots.iter().find(|s| s.start_min == hm(10, 0)).unwrap();
        assert_eq!(morning.focus_overlap_min, 60);
        assert!(morning.score < soft_slots[0].score);
    }

    #[test]
    fn returns_empty_when_no_contiguous_slot_fits() {
        let mut a = AttendeeCalendar::new("a");
        a.working_hours = vec![iv(9, 0, 12, 0)];
        a.busy = vec![iv(9, 30, 10, 30), iv(11, 0, 11, 30)];

        // Largest free gap is 30 min; asking for 45 min yields no slots.
        let req = ScheduleRequest::new(45, iv(9, 0, 12, 0));
        let finder = SmartSlotFinder::new();
        assert!(finder.find_slots(&[a], &req).is_empty());

        // Zero duration request is rejected cleanly.
        let bad_req = ScheduleRequest::new(0, iv(9, 0, 12, 0));
        assert!(finder.find_slots(&[], &bad_req).is_empty());
    }
}
