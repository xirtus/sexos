// SPDX-License-Identifier: GPL-3.0-only
//! RFC 5545 recurrence (`RRULE`) parser, bounded date-window expander with `EXDATE`
//! exclusions and leap-year/month-end clamping, plus overlapping-event conflict detection
//! for Dreamroot Calendar (`apps/calendar`).
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::vec::Vec;

/// Civil Gregorian date (`year`, `month` `1..=12`, `day` `1..=31`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ymd {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

/// Day of week (ISO order: Monday = 0 .. Sunday = 6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Weekday {
    Mon = 0,
    Tue = 1,
    Wed = 2,
    Thu = 3,
    Fri = 4,
    Sat = 5,
    Sun = 6,
}

impl Weekday {
    #[inline]
    pub const fn index(self) -> u8 {
        self as u8
    }

    pub const fn from_index(idx: u8) -> Self {
        match idx % 7 {
            0 => Self::Mon,
            1 => Self::Tue,
            2 => Self::Wed,
            3 => Self::Thu,
            4 => Self::Fri,
            5 => Self::Sat,
            _ => Self::Sun,
        }
    }

    /// Parse a two-letter RFC 5545 weekday token (`MO`, `TU`, `WE`, `TH`, `FR`, `SA`, `SU`).
    pub fn from_ics(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() != 2 {
            return None;
        }
        let pair = [b[0].to_ascii_uppercase(), b[1].to_ascii_uppercase()];
        match &pair {
            b"MO" => Some(Self::Mon),
            b"TU" => Some(Self::Tue),
            b"WE" => Some(Self::Wed),
            b"TH" => Some(Self::Thu),
            b"FR" => Some(Self::Fri),
            b"SA" => Some(Self::Sat),
            b"SU" => Some(Self::Sun),
            _ => None,
        }
    }
}

/// Returns `true` if `year` is a Gregorian leap year.
#[inline]
pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Number of days in `(year, month)` for `month` in `1..=12` (returns `0` for invalid months).
#[inline]
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

impl Ymd {
    /// Construct a validated Gregorian date.
    pub const fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if month < 1 || month > 12 {
            return None;
        }
        let dim = days_in_month(year, month);
        if day < 1 || day > dim {
            return None;
        }
        Some(Self { year, month, day })
    }

    /// Days since `1970-01-01` (Howard Hinnant's proleptic Gregorian algorithm).
    pub const fn to_days(self) -> i64 {
        let y = self.year as i64 - if self.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400; // [0, 399]
        let m = self.month as i64;
        let d = self.day as i64;
        let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1; // [0, 365]
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
        era * 146_097 + doe - 719_468
    }

    /// Civil Gregorian date from days since `1970-01-01`.
    pub const fn from_days(days: i64) -> Self {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = mp + if mp < 10 { 3 } else { -9 }; // [1, 12]
        let year = y + if m <= 2 { 1 } else { 0 };
        Self {
            year: year as i32,
            month: m as u8,
            day: d as u8,
        }
    }

    /// Shift date by `delta` days.
    #[inline]
    pub const fn add_days(self, delta: i64) -> Self {
        Self::from_days(self.to_days() + delta)
    }

    /// Weekday of this date (`1970-01-01` was Thursday = index 3).
    #[inline]
    pub const fn weekday(self) -> Weekday {
        let idx = (self.to_days() + 3).rem_euclid(7) as u8;
        Weekday::from_index(idx)
    }

    /// Parse `YYYYMMDD`, `YYYYMMDDTHHMMSS[Z]`, or `YYYY-MM-DD`.
    pub fn parse_ics_date(input: &str) -> Option<Self> {
        let s = input.trim();
        let b = s.as_bytes();
        if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
            let year = s[0..4].parse::<i32>().ok()?;
            let month = s[5..7].parse::<u8>().ok()?;
            let day = s[8..10].parse::<u8>().ok()?;
            return Self::new(year, month, day);
        }
        if b.len() >= 8 {
            // Allow YYYYMMDD or YYYYMMDDT...
            if b.len() > 8 && b[8] != b'T' && b[8] != b't' {
                return None;
            }
            let year = s[0..4].parse::<i32>().ok()?;
            let month = s[4..6].parse::<u8>().ok()?;
            let day = s[6..8].parse::<u8>().ok()?;
            return Self::new(year, month, day);
        }
        None
    }
}

/// RFC 5545 recurrence frequency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// Single `BYDAY` entry (e.g. `MO`, `1MO`, `-1FR`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByDay {
    /// Optional ordinal (`1..=5` from start of month, `-5..=-1` from end of month).
    pub nth: Option<i8>,
    pub weekday: Weekday,
}

/// Parsed RFC 5545 `RRULE`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RRule {
    pub freq: Freq,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<Ymd>,
    pub byday: Vec<ByDay>,
    pub bymonthday: Option<i8>,
    pub wkst: Weekday,
}

/// Errors produced while parsing an `RRULE` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RRuleError {
    Empty,
    MissingFreq,
    InvalidFreq,
    InvalidInterval,
    InvalidCount,
    InvalidUntil,
    InvalidByDay,
    InvalidByMonthDay,
    InvalidWkst,
    InvalidSyntax,
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() {
        return None;
    }
    let (head, tail) = s.split_at(prefix.len());
    if head.eq_ignore_ascii_case(prefix) {
        Some(tail)
    } else {
        None
    }
}

fn parse_byday_item(item: &str) -> Result<ByDay, RRuleError> {
    let s = item.trim();
    if s.len() < 2 {
        return Err(RRuleError::InvalidByDay);
    }
    let (prefix, wd_str) = s.split_at(s.len() - 2);
    let weekday = Weekday::from_ics(wd_str).ok_or(RRuleError::InvalidByDay)?;
    let nth = if prefix.is_empty() {
        None
    } else {
        let n = prefix.parse::<i8>().map_err(|_| RRuleError::InvalidByDay)?;
        if n == 0 || n < -5 || n > 5 {
            return Err(RRuleError::InvalidByDay);
        }
        Some(n)
    };
    Ok(ByDay { nth, weekday })
}

/// Parse an RFC 5545 `RRULE` property value (with or without a leading `"RRULE:"` prefix).
///
/// Supported keys: `FREQ` (`DAILY|WEEKLY|MONTHLY|YEARLY`), `INTERVAL`, `COUNT`, `UNTIL`,
/// `BYDAY`, `BYMONTHDAY`, and `WKST`.
pub fn parse_rrule(input: &str) -> Result<RRule, RRuleError> {
    let raw = input.trim();
    let body = strip_prefix_ascii_ci(raw, "RRULE:").unwrap_or(raw).trim();
    if body.is_empty() {
        return Err(RRuleError::Empty);
    }

    let mut freq: Option<Freq> = None;
    let mut interval: u32 = 1;
    let mut count: Option<u32> = None;
    let mut until: Option<Ymd> = None;
    let mut byday: Vec<ByDay> = Vec::new();
    let mut bymonthday: Option<i8> = None;
    let mut wkst: Weekday = Weekday::Mon;

    for part in body.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (key, val) = part.split_once('=').ok_or(RRuleError::InvalidSyntax)?;
        let key = key.trim();
        let val = val.trim();
        if val.is_empty() {
            return Err(RRuleError::InvalidSyntax);
        }

        if key.eq_ignore_ascii_case("FREQ") {
            freq = Some(if val.eq_ignore_ascii_case("DAILY") {
                Freq::Daily
            } else if val.eq_ignore_ascii_case("WEEKLY") {
                Freq::Weekly
            } else if val.eq_ignore_ascii_case("MONTHLY") {
                Freq::Monthly
            } else if val.eq_ignore_ascii_case("YEARLY") {
                Freq::Yearly
            } else {
                return Err(RRuleError::InvalidFreq);
            });
        } else if key.eq_ignore_ascii_case("INTERVAL") {
            let n = val.parse::<u32>().map_err(|_| RRuleError::InvalidInterval)?;
            if n == 0 {
                return Err(RRuleError::InvalidInterval);
            }
            interval = n;
        } else if key.eq_ignore_ascii_case("COUNT") {
            let n = val.parse::<u32>().map_err(|_| RRuleError::InvalidCount)?;
            if n == 0 {
                return Err(RRuleError::InvalidCount);
            }
            count = Some(n);
        } else if key.eq_ignore_ascii_case("UNTIL") {
            let d = Ymd::parse_ics_date(val).ok_or(RRuleError::InvalidUntil)?;
            until = Some(d);
        } else if key.eq_ignore_ascii_case("BYDAY") {
            for token in val.split(',') {
                let bd = parse_byday_item(token)?;
                if !byday.contains(&bd) {
                    byday.push(bd);
                }
            }
            if byday.is_empty() {
                return Err(RRuleError::InvalidByDay);
            }
        } else if key.eq_ignore_ascii_case("BYMONTHDAY") {
            let d = val
                .parse::<i8>()
                .map_err(|_| RRuleError::InvalidByMonthDay)?;
            if d == 0 || d < -31 || d > 31 {
                return Err(RRuleError::InvalidByMonthDay);
            }
            bymonthday = Some(d);
        } else if key.eq_ignore_ascii_case("WKST") {
            wkst = Weekday::from_ics(val).ok_or(RRuleError::InvalidWkst)?;
        }
    }

    let freq = freq.ok_or(RRuleError::MissingFreq)?;
    Ok(RRule {
        freq,
        interval,
        count,
        until,
        byday,
        bymonthday,
        wkst,
    })
}

/// Parse an RFC 5545 `EXDATE` line or comma-separated date list (e.g.
/// `"EXDATE;VALUE=DATE:20260304,20260311"` or `"20260304T090000Z,20260311T090000Z"`).
pub fn parse_exdates(input: &str) -> Vec<Ymd> {
    let s = input.trim();
    let list = if let Some((_, rhs)) = s.split_once(':') {
        rhs
    } else {
        s
    };
    let mut dates = Vec::new();
    for tok in list.split(',') {
        if let Some(d) = Ymd::parse_ics_date(tok) {
            if !dates.contains(&d) {
                dates.push(d);
            }
        }
    }
    dates.sort();
    dates
}

/// Resolve all matching dates for `byday` within a given `(year, month)`.
fn resolve_byday_in_month(year: i32, month: u8, byday: &[ByDay]) -> Vec<Ymd> {
    let dim = days_in_month(year, month);
    let mut out = Vec::new();
    for spec in byday {
        let mut matches = Vec::new();
        for day in 1..=dim {
            let d = Ymd { year, month, day };
            if d.weekday() == spec.weekday {
                matches.push(d);
            }
        }
        match spec.nth {
            None => out.extend(matches),
            Some(n) if n > 0 => {
                let idx = (n - 1) as usize;
                if idx < matches.len() {
                    out.push(matches[idx]);
                }
            }
            Some(n) => {
                let from_end = (-n) as usize;
                if from_end <= matches.len() {
                    out.push(matches[matches.len() - from_end]);
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Compute the clamped target day in `(year, month)` for `MONTHLY` recurrence without `BYDAY`.
fn clamped_month_day(year: i32, month: u8, dtstart_day: u8, bymonthday: Option<i8>) -> u8 {
    let dim = days_in_month(year, month);
    match bymonthday {
        Some(d) if d > 0 => (d as u8).min(dim),
        Some(d) => {
            let computed = dim as i16 + 1 + d as i16;
            if computed < 1 {
                1
            } else if computed > dim as i16 {
                dim
            } else {
                computed as u8
            }
        }
        None => dtstart_day.min(dim),
    }
}

/// Hard safety ceiling on expansion steps so pathological rules cannot hang a UI thread.
const MAX_EXPANSION_STEPS: u64 = 100_000;

/// Expand an RFC 5545 [`RRule`] starting at `dtstart` within `[window_start, window_end]`
/// (inclusive), omitting any dates in `exdates`, and returning at most `max_instances`
/// chronologically ordered dates.
///
/// Semantics:
/// - `COUNT` counts recurrence instances generated from `dtstart` (including instances
///   before `window_start` and before `EXDATE` subtraction, per RFC 5545 §3.8.5.1).
/// - `UNTIL` caps the last generated instance (inclusive).
/// - Monthly recurrences clamp day-of-month to `days_in_month(year, month)` (e.g. Jan 31
///   yields Feb 28/29, Mar 31, Apr 30).
/// - Yearly recurrences on Feb 29 clamp to Feb 28 in non-leap years and return to Feb 29
///   in leap years.
pub fn expand_rrule(
    rule: &RRule,
    dtstart: Ymd,
    exdates: &[Ymd],
    window_start: Ymd,
    window_end: Ymd,
    max_instances: usize,
) -> Vec<Ymd> {
    let mut result = Vec::new();
    if max_instances == 0 || window_end < window_start || rule.interval == 0 {
        return result;
    }
    let effective_end = match rule.until {
        Some(u) if u < window_end => u,
        _ => window_end,
    };
    if effective_end < dtstart || effective_end < window_start {
        return result;
    }

    let mut generated: u32 = 0;
    let mut emit = |d: Ymd| -> bool {
        if d < dtstart {
            return true;
        }
        if let Some(u) = rule.until {
            if d > u {
                return false;
            }
        }
        if d > window_end {
            return false;
        }
        generated = generated.saturating_add(1);
        if d >= window_start && !exdates.contains(&d) {
            result.push(d);
            if result.len() >= max_instances {
                return false;
            }
        }
        if let Some(c) = rule.count {
            if generated >= c {
                return false;
            }
        }
        true
    };

    let interval = rule.interval as i64;

    match rule.freq {
        Freq::Daily => {
            let start_days = dtstart.to_days();
            let win_start_days = window_start.to_days();
            let mut step: i64 = if rule.count.is_none() && win_start_days > start_days {
                (win_start_days - start_days) / interval
            } else {
                0
            };
            let mut iters: u64 = 0;
            while iters < MAX_EXPANSION_STEPS {
                iters += 1;
                let cur = Ymd::from_days(start_days + step * interval);
                if cur > effective_end {
                    break;
                }
                let matches_wd = rule.byday.is_empty()
                    || rule.byday.iter().any(|b| b.weekday == cur.weekday());
                if matches_wd && !emit(cur) {
                    break;
                }
                step += 1;
            }
        }

        Freq::Weekly => {
            let offset =
                (dtstart.weekday().index() as i64 - rule.wkst.index() as i64).rem_euclid(7);
            let first_week_start = dtstart.to_days() - offset;
            let week_stride = interval * 7;
            let win_start_days = window_start.to_days();
            let mut week_idx: i64 = if rule.count.is_none() && win_start_days > first_week_start {
                (win_start_days - first_week_start) / week_stride
            } else {
                0
            };
            let mut iters: u64 = 0;
            'weekly: while iters < MAX_EXPANSION_STEPS {
                iters += 1;
                let ws = first_week_start + week_idx * week_stride;
                if Ymd::from_days(ws) > effective_end {
                    break;
                }
                if rule.byday.is_empty() {
                    let cur = Ymd::from_days(dtstart.to_days() + week_idx * week_stride);
                    if !emit(cur) {
                        break 'weekly;
                    }
                } else {
                    for d_off in 0..7 {
                        let cur = Ymd::from_days(ws + d_off);
                        if cur < dtstart {
                            continue;
                        }
                        if rule.byday.iter().any(|b| b.weekday == cur.weekday()) {
                            if !emit(cur) {
                                break 'weekly;
                            }
                        }
                    }
                }
                week_idx += 1;
            }
        }

        Freq::Monthly => {
            let start_ym = (dtstart.year as i64) * 12 + (dtstart.month as i64 - 1);
            let win_ym = (window_start.year as i64) * 12 + (window_start.month as i64 - 1);
            let mut k: i64 = if rule.count.is_none() && win_ym > start_ym {
                (win_ym - start_ym) / interval
            } else {
                0
            };
            let mut iters: u64 = 0;
            'monthly: while iters < MAX_EXPANSION_STEPS {
                iters += 1;
                let total_m = start_ym + k * interval;
                let y = total_m.div_euclid(12) as i32;
                let m = (total_m.rem_euclid(12) + 1) as u8;
                let first_of_month = Ymd {
                    year: y,
                    month: m,
                    day: 1,
                };
                if first_of_month > effective_end {
                    break;
                }
                if rule.byday.is_empty() {
                    let day = clamped_month_day(y, m, dtstart.day, rule.bymonthday);
                    let cur = Ymd {
                        year: y,
                        month: m,
                        day,
                    };
                    if !emit(cur) {
                        break 'monthly;
                    }
                } else {
                    let dates = resolve_byday_in_month(y, m, &rule.byday);
                    for cur in dates {
                        if cur < dtstart {
                            continue;
                        }
                        if !emit(cur) {
                            break 'monthly;
                        }
                    }
                }
                k += 1;
            }
        }

        Freq::Yearly => {
            let mut k: i64 = if rule.count.is_none() && window_start.year > dtstart.year {
                (window_start.year as i64 - dtstart.year as i64) / interval
            } else {
                0
            };
            let mut iters: u64 = 0;
            'yearly: while iters < MAX_EXPANSION_STEPS {
                iters += 1;
                let y = dtstart.year as i64 + k * interval;
                if y > i32::MAX as i64 {
                    break;
                }
                let y = y as i32;
                let first_of_year = Ymd {
                    year: y,
                    month: 1,
                    day: 1,
                };
                if first_of_year > effective_end {
                    break;
                }
                if rule.byday.is_empty() {
                    let day = clamped_month_day(y, dtstart.month, dtstart.day, rule.bymonthday);
                    let cur = Ymd {
                        year: y,
                        month: dtstart.month,
                        day,
                    };
                    if !emit(cur) {
                        break 'yearly;
                    }
                } else {
                    let dates = resolve_byday_in_month(y, dtstart.month, &rule.byday);
                    for cur in dates {
                        if cur < dtstart {
                            continue;
                        }
                        if !emit(cur) {
                            break 'yearly;
                        }
                    }
                }
                k += 1;
            }
        }
    }

    result
}

/// A timed event interval for agenda conflict detection.
///
/// `start_min` and `end_min` are half-open `[start_min, end_min)` minute timestamps
/// (either minutes since midnight `0..1440` for single-day agendas or epoch minutes
/// `day.to_days() * 1440 + minute_of_day` for multi-day agendas).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgendaEvent {
    pub id: u64,
    pub start_min: i64,
    pub end_min: i64,
}

impl AgendaEvent {
    /// Construct an [`AgendaEvent`] from a civil date and minute-of-day range `[start, end)`.
    #[inline]
    pub const fn on_day(id: u64, day: Ymd, start_minute_of_day: u16, end_minute_of_day: u16) -> Self {
        let base = day.to_days() * 1440;
        Self {
            id,
            start_min: base + start_minute_of_day as i64,
            end_min: base + end_minute_of_day as i64,
        }
    }
}

/// Pairwise time-interval overlap between two agenda events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub first_id: u64,
    pub second_id: u64,
    pub overlap_start: i64,
    pub overlap_end: i64,
}

/// Detect all pairwise overlapping timed events in `events`.
///
/// - Back-to-back events (`a.end_min == b.start_min`) do **not** conflict.
/// - Zero-length or inverted events (`end_min <= start_min`) are ignored.
/// - Output is deterministically sorted by `(overlap_start, first_id, second_id)` with
///   `first_id <= second_id` (or by original pair order when IDs match).
pub fn find_conflicts(events: &[AgendaEvent]) -> Vec<Conflict> {
    let mut valid: Vec<AgendaEvent> = events
        .iter()
        .copied()
        .filter(|e| e.end_min > e.start_min)
        .collect();
    valid.sort_by_key(|e| (e.start_min, e.end_min, e.id));

    let mut conflicts = Vec::new();
    for i in 0..valid.len() {
        let a = valid[i];
        for b in &valid[i + 1..] {
            // Because `valid` is sorted by `start_min`, once `b.start_min >= a.end_min`
            // no subsequent event can overlap `a`.
            if b.start_min >= a.end_min {
                break;
            }
            let overlap_start = if a.start_min > b.start_min {
                a.start_min
            } else {
                b.start_min
            };
            let overlap_end = if a.end_min < b.end_min {
                a.end_min
            } else {
                b.end_min
            };
            if overlap_start < overlap_end {
                let (first_id, second_id) = if a.id <= b.id {
                    (a.id, b.id)
                } else {
                    (b.id, a.id)
                };
                conflicts.push(Conflict {
                    first_id,
                    second_id,
                    overlap_start,
                    overlap_end,
                });
            }
        }
    }

    conflicts.sort_by_key(|c| (c.overlap_start, c.first_id, c.second_id));
    conflicts
}

/// Return sorted, deduplicated event IDs that participate in at least one conflict.
pub fn conflicting_event_ids(events: &[AgendaEvent]) -> Vec<u64> {
    let conflicts = find_conflicts(events);
    let mut ids = Vec::with_capacity(conflicts.len() * 2);
    for c in conflicts {
        ids.push(c.first_id);
        ids.push(c.second_id);
    }
    ids.sort();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn d(y: i32, m: u8, day: u8) -> Ymd {
        Ymd::new(y, m, day).unwrap()
    }

    #[test]
    fn date_roundtrip_and_weekdays() {
        assert_eq!(d(1970, 1, 1).to_days(), 0);
        assert_eq!(d(1970, 1, 1).weekday(), Weekday::Thu);
        assert_eq!(d(2024, 2, 29).weekday(), Weekday::Thu);
        assert!(Ymd::new(2023, 2, 29).is_none());
        assert!(Ymd::new(2000, 2, 29).is_some());
        assert!(Ymd::new(1900, 2, 29).is_none());

        for offset in [-10000i64, -1, 0, 1, 19782, 25000] {
            let ymd = Ymd::from_days(offset);
            assert_eq!(ymd.to_days(), offset);
        }
    }

    #[test]
    fn parse_rrule_valid_and_invalid() {
        let r = parse_rrule("RRULE:FREQ=WEEKLY;INTERVAL=2;COUNT=6;BYDAY=MO,WE,FR").unwrap();
        assert_eq!(r.freq, Freq::Weekly);
        assert_eq!(r.interval, 2);
        assert_eq!(r.count, Some(6));
        assert_eq!(r.byday.len(), 3);
        assert_eq!(r.byday[0].weekday, Weekday::Mon);
        assert_eq!(r.byday[1].weekday, Weekday::Wed);
        assert_eq!(r.byday[2].weekday, Weekday::Fri);

        let r2 = parse_rrule("FREQ=DAILY;UNTIL=20260315T235959Z").unwrap();
        assert_eq!(r2.freq, Freq::Daily);
        assert_eq!(r2.until, Some(d(2026, 3, 15)));

        assert_eq!(parse_rrule(""), Err(RRuleError::Empty));
        assert_eq!(parse_rrule("INTERVAL=2"), Err(RRuleError::MissingFreq));
        assert_eq!(parse_rrule("FREQ=HOURLY"), Err(RRuleError::InvalidFreq));
        assert_eq!(
            parse_rrule("FREQ=DAILY;INTERVAL=0"),
            Err(RRuleError::InvalidInterval)
        );
        assert_eq!(
            parse_rrule("FREQ=DAILY;COUNT=0"),
            Err(RRuleError::InvalidCount)
        );
        assert_eq!(
            parse_rrule("FREQ=WEEKLY;BYDAY=XX"),
            Err(RRuleError::InvalidByDay)
        );
    }

    #[test]
    fn expand_weekly_byday_count_and_exdate() {
        // 2026-03-02 is Monday
        let rule = parse_rrule("FREQ=WEEKLY;INTERVAL=1;COUNT=6;BYDAY=MO,WE,FR").unwrap();
        let exdates = parse_exdates("EXDATE;VALUE=DATE:20260304,20260311");
        let got = expand_rrule(&rule, d(2026, 3, 2), &exdates, d(2026, 3, 1), d(2026, 3, 31), 32);
        // Generated 6 instances: Mar 2 (MO), Mar 4 (WE - excluded), Mar 6 (FR),
        //                        Mar 9 (MO), Mar 11 (WE - excluded), Mar 13 (FR)
        assert_eq!(
            got,
            vec![d(2026, 3, 2), d(2026, 3, 6), d(2026, 3, 9), d(2026, 3, 13)]
        );
    }

    #[test]
    fn expand_daily_interval_and_until() {
        let rule = parse_rrule("FREQ=DAILY;INTERVAL=3;UNTIL=20260412").unwrap();
        let got = expand_rrule(&rule, d(2026, 4, 1), &[], d(2026, 4, 1), d(2026, 4, 30), 64);
        assert_eq!(
            got,
            vec![d(2026, 4, 1), d(2026, 4, 4), d(2026, 4, 7), d(2026, 4, 10)]
        );
    }

    #[test]
    fn expand_monthly_month_end_clamping_and_leap_year() {
        // Jan 31 monthly across leap year 2024: Jan 31, Feb 29, Mar 31, Apr 30, May 31
        let rule = parse_rrule("FREQ=MONTHLY;INTERVAL=1;COUNT=5").unwrap();
        let got = expand_rrule(&rule, d(2024, 1, 31), &[], d(2024, 1, 1), d(2024, 12, 31), 32);
        assert_eq!(
            got,
            vec![
                d(2024, 1, 31),
                d(2024, 2, 29),
                d(2024, 3, 31),
                d(2024, 4, 30),
                d(2024, 5, 31),
            ]
        );

        // Jan 31 monthly in non-leap year 2025: Jan 31, Feb 28, Mar 31
        let rule2 = parse_rrule("FREQ=MONTHLY;COUNT=3").unwrap();
        let got2 = expand_rrule(&rule2, d(2025, 1, 31), &[], d(2025, 1, 1), d(2025, 12, 31), 32);
        assert_eq!(got2, vec![d(2025, 1, 31), d(2025, 2, 28), d(2025, 3, 31)]);
    }

    #[test]
    fn expand_yearly_leap_day_clamping() {
        // Feb 29 yearly from 2024 to 2028: 2024-02-29, 2025-02-28, 2026-02-28, 2027-02-28, 2028-02-29
        let rule = parse_rrule("FREQ=YEARLY;INTERVAL=1").unwrap();
        let got = expand_rrule(&rule, d(2024, 2, 29), &[], d(2024, 1, 1), d(2028, 12, 31), 16);
        assert_eq!(
            got,
            vec![
                d(2024, 2, 29),
                d(2025, 2, 28),
                d(2026, 2, 28),
                d(2027, 2, 28),
                d(2028, 2, 29),
            ]
        );
    }

    #[test]
    fn expand_monthly_ordinal_byday() {
        // Last Friday of each month (-1FR) in Q1 2026: Jan 30, Feb 27, Mar 27
        let rule = parse_rrule("FREQ=MONTHLY;BYDAY=-1FR").unwrap();
        let got = expand_rrule(&rule, d(2026, 1, 1), &[], d(2026, 1, 1), d(2026, 3, 31), 10);
        assert_eq!(got, vec![d(2026, 1, 30), d(2026, 2, 27), d(2026, 3, 27)]);
    }

    #[test]
    fn expand_respects_window_and_max_instances() {
        let rule = parse_rrule("FREQ=DAILY;INTERVAL=1").unwrap();
        // Fast-forward from 2020 to 2026 without COUNT, capped at 3 instances
        let got = expand_rrule(&rule, d(2020, 1, 1), &[], d(2026, 6, 10), d(2026, 6, 30), 3);
        assert_eq!(got, vec![d(2026, 6, 10), d(2026, 6, 11), d(2026, 6, 12)]);
    }

    #[test]
    fn find_conflicts_detects_overlaps_and_ignores_adjacent_or_empty() {
        let day = d(2026, 3, 2);
        let events = vec![
            AgendaEvent::on_day(1, day, 9 * 60, 10 * 60),       // 09:00-10:00
            AgendaEvent::on_day(2, day, 9 * 60 + 30, 10 * 60 + 30), // 09:30-10:30 (overlaps 1 & 3)
            AgendaEvent::on_day(3, day, 10 * 60, 11 * 60),      // 10:00-11:00 (adjacent to 1, overlaps 2)
            AgendaEvent::on_day(4, day, 11 * 60, 12 * 60),      // 11:00-12:00 (adjacent to 3, no conflict)
            AgendaEvent::on_day(5, day, 9 * 60 + 45, 9 * 60 + 45), // zero-duration (ignored)
        ];

        let conflicts = find_conflicts(&events);
        let base = day.to_days() * 1440;
        assert_eq!(
            conflicts,
            vec![
                Conflict {
                    first_id: 1,
                    second_id: 2,
                    overlap_start: base + 9 * 60 + 30,
                    overlap_end: base + 10 * 60,
                },
                Conflict {
                    first_id: 2,
                    second_id: 3,
                    overlap_start: base + 10 * 60,
                    overlap_end: base + 10 * 60 + 30,
                },
            ]
        );
        assert_eq!(conflicting_event_ids(&events), vec![1, 2, 3]);
    }
}
