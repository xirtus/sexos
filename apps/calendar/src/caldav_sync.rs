// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust RFC 5545 iCalendar (`VEVENT` / `VTODO`) parser & serializer and
//! ETag-based 3-way `CalDavSyncEngine` with deterministic conflict resolution
//! for Dreamroot Calendar (`apps/calendar`).
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// RFC 5545 component type supported by Dreamroot Calendar sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ComponentKind {
    VEvent,
    VTodo,
}

impl ComponentKind {
    pub const fn as_ics(self) -> &'static str {
        match self {
            Self::VEvent => "VEVENT",
            Self::VTodo => "VTODO",
        }
    }
}

/// Timezone qualifier on an RFC 5545 `DTSTART` / `DTEND` value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum IcsTimezone {
    /// Floating local time (no `Z`, no `TZID`).
    Floating,
    /// UTC time (`Z` suffix).
    Utc,
    /// Named timezone via `TZID=...` parameter (e.g. `America/Chicago`).
    Tzid(String),
    /// Explicit fixed offset from UTC in minutes (e.g. `-300` for `-05:00`).
    FixedOffsetMinutes(i32),
}

/// Parsed RFC 5545 date or date-time value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IcsDateTime {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// `true` when represented as `VALUE=DATE` (`YYYYMMDD`).
    pub all_day: bool,
    pub tz: IcsTimezone,
}

impl IcsDateTime {
    /// Construct a UTC date-time.
    pub const fn utc(year: i32, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            all_day: false,
            tz: IcsTimezone::Utc,
        }
    }

    /// Construct a `TZID`-qualified date-time.
    pub fn with_tzid(
        year: i32,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        tzid: impl Into<String>,
    ) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
            all_day: false,
            tz: IcsTimezone::Tzid(tzid.into()),
        }
    }

    /// Construct an all-day `VALUE=DATE` date.
    pub const fn all_day(year: i32, month: u8, day: u8) -> Self {
        Self {
            year,
            month,
            day,
            hour: 0,
            minute: 0,
            second: 0,
            all_day: true,
            tz: IcsTimezone::Floating,
        }
    }

    /// Convert to Unix epoch seconds using civil calendar arithmetic.
    ///
    /// For `FixedOffsetMinutes(off)`, subtracts `off * 60` to yield UTC seconds.
    /// For `Utc`, `Floating`, and `Tzid(_)`, treats wall components as-is unless
    /// an external TZ offset is supplied via `to_epoch_secs_with_offset`.
    pub fn to_epoch_secs(&self) -> i64 {
        let offset_min = match self.tz {
            IcsTimezone::FixedOffsetMinutes(m) => m as i64,
            _ => 0,
        };
        self.to_epoch_secs_with_offset(offset_min)
    }

    /// Convert to Unix epoch seconds given an explicit UTC offset in minutes.
    pub fn to_epoch_secs_with_offset(&self, offset_minutes: i64) -> i64 {
        let days = civil_to_days(self.year, self.month, self.day);
        let wall_secs = days * 86_400
            + (self.hour as i64) * 3600
            + (self.minute as i64) * 60
            + (self.second as i64);
        wall_secs - offset_minutes * 60
    }

    /// Format property parameters + value suffix (everything after property name).
    pub fn format_property_line(&self, prop_name: &str) -> String {
        if self.all_day {
            return format!(
                "{};VALUE=DATE:{:04}{:02}{:02}",
                prop_name, self.year, self.month, self.day
            );
        }
        match &self.tz {
            IcsTimezone::Utc => format!(
                "{}:{:04}{:02}{:02}T{:02}{:02}{:02}Z",
                prop_name, self.year, self.month, self.day, self.hour, self.minute, self.second
            ),
            IcsTimezone::Floating => format!(
                "{}:{:04}{:02}{:02}T{:02}{:02}{:02}",
                prop_name, self.year, self.month, self.day, self.hour, self.minute, self.second
            ),
            IcsTimezone::Tzid(tzid) => format!(
                "{};TZID={}:{:04}{:02}{:02}T{:02}{:02}{:02}",
                prop_name,
                tzid,
                self.year,
                self.month,
                self.day,
                self.hour,
                self.minute,
                self.second
            ),
            IcsTimezone::FixedOffsetMinutes(mins) => {
                // Normalize to UTC with Z suffix per RFC 5545 §3.3.5.
                let utc_secs = self.to_epoch_secs_with_offset(*mins as i64);
                let (y, m, d, hh, mm, ss) = epoch_secs_to_civil(utc_secs);
                format!(
                    "{}:{:04}{:02}{:02}T{:02}{:02}{:02}Z",
                    prop_name, y, m, d, hh, mm, ss
                )
            }
        }
    }
}

/// Parsed `VEVENT` or `VTODO` component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalendarComponent {
    pub kind: ComponentKind,
    pub uid: String,
    pub dtstart: Option<IcsDateTime>,
    pub dtend: Option<IcsDateTime>,
    pub summary: String,
    pub description: Option<String>,
    pub location: Option<String>,
    pub status: Option<String>,
    pub priority: Option<u8>,
    pub sequence: u32,
    /// Raw RFC 5545 `RRULE` value passthrough (without the `RRULE:` prefix).
    pub rrule: Option<String>,
    /// Optional `LAST-MODIFIED` timestamp.
    pub last_modified: Option<IcsDateTime>,
}

impl CalendarComponent {
    /// Create a minimal `VEVENT` component.
    pub fn new_event(uid: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            kind: ComponentKind::VEvent,
            uid: uid.into(),
            dtstart: None,
            dtend: None,
            summary: summary.into(),
            description: None,
            location: None,
            status: None,
            priority: None,
            sequence: 0,
            rrule: None,
            last_modified: None,
        }
    }

    /// Create a minimal `VTODO` component.
    pub fn new_todo(uid: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            kind: ComponentKind::VTodo,
            uid: uid.into(),
            dtstart: None,
            dtend: None,
            summary: summary.into(),
            description: None,
            location: None,
            status: None,
            priority: None,
            sequence: 0,
            rrule: None,
            last_modified: None,
        }
    }
}

/// Errors produced when parsing RFC 5545 iCalendar streams.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IcsParseError {
    MissingVCalendar,
    UnterminatedComponent(ComponentKind),
    MissingUid,
    InvalidDateTime(String),
    InvalidInteger(String),
    InvalidPriority(u8),
}

// ---------------------------------------------------------------------------
// RFC 5545 Line Unfolding / Folding & Text Escaping
// ---------------------------------------------------------------------------

/// Unfold RFC 5545 content lines (`\r\n ` / `\r\n\t`, plus `\n ` / `\n\t`).
pub fn unfold_lines(input: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in input.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = lines.last_mut() {
                last.push_str(rest);
                continue;
            }
        }
        if !line.is_empty() {
            lines.push(String::from(line));
        }
    }
    lines
}

/// Fold a single RFC 5545 content line at `max_octets` (75 per RFC 5545 §3.1)
/// using `\r\n ` continuation lines without splitting UTF-8 codepoints.
pub fn fold_line(line: &str, max_octets: usize) -> String {
    let limit = max_octets.max(4);
    if line.len() <= limit {
        return String::from(line);
    }
    let mut out = String::with_capacity(line.len() + (line.len() / limit) * 3);
    let mut cur_bytes = 0usize;
    let mut first_line = true;

    for ch in line.chars() {
        let ch_len = ch.len_utf8();
        let line_limit = if first_line { limit } else { limit - 1 };
        if cur_bytes + ch_len > line_limit && cur_bytes > 0 {
            out.push_str("\r\n ");
            cur_bytes = 0;
            first_line = false;
        }
        out.push(ch);
        cur_bytes += ch_len;
    }
    out
}

/// Escape RFC 5545 `TEXT` values (`\`, `;`, `,`, newline).
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            _ => out.push(ch),
        }
    }
    out
}

/// Unescape RFC 5545 `TEXT` values (`\\`, `\;`, `\,`, `\n`, `\N`).
pub fn unescape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(';') => out.push(';'),
                Some(',') => out.push(','),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Date/Time Parsing & Civil Calendar Math
// ---------------------------------------------------------------------------

/// Parse an RFC 5545 `DATE` or `DATE-TIME` value with optional `TZID` / `VALUE` params.
pub fn parse_ics_datetime(
    params: &[(String, String)],
    value: &str,
) -> Result<IcsDateTime, IcsParseError> {
    let v = value.trim();
    let tzid_param = params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("TZID"))
        .map(|(_, val)| val.trim_matches('"').to_string());
    let is_date_param = params
        .iter()
        .any(|(k, val)| k.eq_ignore_ascii_case("VALUE") && val.eq_ignore_ascii_case("DATE"));

    if v.len() == 8 && (is_date_param || !v.contains('T')) {
        let year = parse_i32(&v[0..4])?;
        let month = parse_u8(&v[4..6])?;
        let day = parse_u8(&v[6..8])?;
        validate_ymd(year, month, day).ok_or_else(|| IcsParseError::InvalidDateTime(v.into()))?;
        return Ok(IcsDateTime::all_day(year, month, day));
    }

    // Expected: YYYYMMDDTHHMMSS[Z | +HHMM | -HHMM]
    if v.len() < 15 || v.as_bytes()[8] != b'T' {
        return Err(IcsParseError::InvalidDateTime(v.into()));
    }
    let year = parse_i32(&v[0..4])?;
    let month = parse_u8(&v[4..6])?;
    let day = parse_u8(&v[6..8])?;
    let hour = parse_u8(&v[9..11])?;
    let minute = parse_u8(&v[11..13])?;
    let second = parse_u8(&v[13..15])?;

    validate_ymd(year, month, day).ok_or_else(|| IcsParseError::InvalidDateTime(v.into()))?;
    if hour > 23 || minute > 59 || second > 60 {
        return Err(IcsParseError::InvalidDateTime(v.into()));
    }

    let suffix = &v[15..];
    let tz = if suffix == "Z" || suffix == "z" {
        IcsTimezone::Utc
    } else if suffix.is_empty() {
        match tzid_param {
            Some(tzid) if !tzid.is_empty() => IcsTimezone::Tzid(tzid),
            _ => IcsTimezone::Floating,
        }
    } else if let Some(offset) = parse_utc_offset(suffix) {
        IcsTimezone::FixedOffsetMinutes(offset)
    } else {
        return Err(IcsParseError::InvalidDateTime(v.into()));
    };

    Ok(IcsDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        all_day: false,
        tz,
    })
}

fn parse_utc_offset(s: &str) -> Option<i32> {
    let b = s.as_bytes();
    let sign = match *b.first()? {
        b'+' => 1i32,
        b'-' => -1i32,
        _ => return None,
    };
    let rest = &s[1..];
    let (hh, mm) = if rest.len() == 4 {
        (rest[0..2].parse::<i32>().ok()?, rest[2..4].parse::<i32>().ok()?)
    } else if rest.len() == 5 && rest.as_bytes()[2] == b':' {
        (rest[0..2].parse::<i32>().ok()?, rest[3..5].parse::<i32>().ok()?)
    } else {
        return None;
    };
    if hh > 23 || mm > 59 {
        return None;
    }
    Some(sign * (hh * 60 + mm))
}

fn parse_i32(s: &str) -> Result<i32, IcsParseError> {
    s.parse::<i32>()
        .map_err(|_| IcsParseError::InvalidDateTime(s.into()))
}

fn parse_u8(s: &str) -> Result<u8, IcsParseError> {
    s.parse::<u8>()
        .map_err(|_| IcsParseError::InvalidDateTime(s.into()))
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u8) -> u8 {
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

fn validate_ymd(year: i32, month: u8, day: u8) -> Option<()> {
    if !(1..=12).contains(&month) {
        return None;
    }
    let dim = days_in_month(year, month);
    if day < 1 || day > dim {
        return None;
    }
    Some(())
}

/// Howard Hinnant's civil-to-days algorithm (1970-01-01 = 0).
fn civil_to_days(year: i32, month: u8, day: u8) -> i64 {
    let y = year as i64 - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let d = day as i64;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `civil_to_days` + time-of-day extraction from Unix epoch seconds.
fn epoch_secs_to_civil(secs: i64) -> (i32, u8, u8, u8, u8, u8) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hh = (rem / 3600) as u8;
    let mm = ((rem % 3600) / 60) as u8;
    let ss = (rem % 60) as u8;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = (mp + if mp < 10 { 3 } else { -9 }) as u8;
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m, d, hh, mm, ss)
}

// ---------------------------------------------------------------------------
// RFC 5545 Parser & Serializer
// ---------------------------------------------------------------------------

/// Split a content line into `(PROPERTY_NAME, params, value)`.
fn split_content_line(line: &str) -> Option<(String, Vec<(String, String)>, &str)> {
    // Find first ':' outside of double quotes.
    let mut in_quotes = false;
    let mut colon_idx = None;
    for (idx, b) in line.bytes().enumerate() {
        match b {
            b'"' => in_quotes = !in_quotes,
            b':' if !in_quotes => {
                colon_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let idx = colon_idx?;
    let head = &line[..idx];
    let value = &line[idx + 1..];

    let mut parts = head.split(';');
    let name = parts.next()?.trim().to_ascii_uppercase();
    let mut params = Vec::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            params.push((k.trim().to_ascii_uppercase(), v.trim().to_string()));
        }
    }
    Some((name, params, value))
}

/// Parse all `VEVENT` and `VTODO` components from an RFC 5545 iCalendar string.
pub fn parse_icalendar(input: &str) -> Result<Vec<CalendarComponent>, IcsParseError> {
    let lines = unfold_lines(input);
    let mut in_vcal = false;
    let mut saw_vcal = false;
    let mut current: Option<CalendarComponent> = None;
    let mut nested_depth: usize = 0;
    let mut out: Vec<CalendarComponent> = Vec::new();

    for line in &lines {
        let Some((name, params, value)) = split_content_line(line) else {
            continue;
        };
        let val_upper = value.trim().to_ascii_uppercase();

        if name == "BEGIN" {
            if val_upper == "VCALENDAR" {
                in_vcal = true;
                saw_vcal = true;
                continue;
            }
            if !in_vcal {
                continue;
            }
            if current.is_some() {
                // Nested sub-component such as VALARM: ignore its properties.
                nested_depth += 1;
                continue;
            }
            match val_upper.as_str() {
                "VEVENT" => current = Some(CalendarComponent::new_event("", "")),
                "VTODO" => current = Some(CalendarComponent::new_todo("", "")),
                _ => {}
            }
            continue;
        }

        if name == "END" {
            if val_upper == "VCALENDAR" {
                if let Some(comp) = current.take() {
                    return Err(IcsParseError::UnterminatedComponent(comp.kind));
                }
                in_vcal = false;
                continue;
            }
            if nested_depth > 0 {
                nested_depth -= 1;
                continue;
            }
            if let Some(comp) = current.as_ref() {
                if val_upper == comp.kind.as_ics() {
                    let finished = current.take().unwrap();
                    if finished.uid.is_empty() {
                        return Err(IcsParseError::MissingUid);
                    }
                    out.push(finished);
                }
            }
            continue;
        }

        if !in_vcal || nested_depth > 0 {
            continue;
        }

        let Some(comp) = current.as_mut() else {
            continue;
        };

        match name.as_str() {
            "UID" => comp.uid = value.trim().to_string(),
            "DTSTART" => comp.dtstart = Some(parse_ics_datetime(&params, value)?),
            "DTEND" | "DUE" => comp.dtend = Some(parse_ics_datetime(&params, value)?),
            "SUMMARY" => comp.summary = unescape_text(value),
            "DESCRIPTION" => comp.description = Some(unescape_text(value)),
            "LOCATION" => comp.location = Some(unescape_text(value)),
            "STATUS" => comp.status = Some(value.trim().to_ascii_uppercase()),
            "PRIORITY" => {
                let p = value
                    .trim()
                    .parse::<u8>()
                    .map_err(|_| IcsParseError::InvalidInteger(value.into()))?;
                if p > 9 {
                    return Err(IcsParseError::InvalidPriority(p));
                }
                comp.priority = Some(p);
            }
            "SEQUENCE" => {
                comp.sequence = value
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| IcsParseError::InvalidInteger(value.into()))?;
            }
            "RRULE" => comp.rrule = Some(value.trim().to_string()),
            "LAST-MODIFIED" => comp.last_modified = Some(parse_ics_datetime(&params, value)?),
            _ => {}
        }
    }

    if !saw_vcal {
        return Err(IcsParseError::MissingVCalendar);
    }
    if let Some(comp) = current {
        return Err(IcsParseError::UnterminatedComponent(comp.kind));
    }

    Ok(out)
}

/// Serialize `CalendarComponent` items into a valid RFC 5545 `VCALENDAR` payload
/// with `\r\n` CRLF line endings and 75-octet RFC 5545 line folding.
pub fn serialize_icalendar(components: &[CalendarComponent]) -> String {
    let mut out = String::new();
    let mut push_folded = |line: &str| {
        out.push_str(&fold_line(line, 75));
        out.push_str("\r\n");
    };

    push_folded("BEGIN:VCALENDAR");
    push_folded("VERSION:2.0");
    push_folded("PRODID:-//SexOS//Dreamroot Calendar//EN");

    for comp in components {
        push_folded(&format!("BEGIN:{}", comp.kind.as_ics()));
        push_folded(&format!("UID:{}", comp.uid));
        if let Some(dt) = &comp.dtstart {
            push_folded(&dt.format_property_line("DTSTART"));
        }
        if let Some(dt) = &comp.dtend {
            let end_prop = match comp.kind {
                ComponentKind::VEvent => "DTEND",
                ComponentKind::VTodo => "DUE",
            };
            push_folded(&dt.format_property_line(end_prop));
        }
        push_folded(&format!("SUMMARY:{}", escape_text(&comp.summary)));
        if let Some(desc) = &comp.description {
            push_folded(&format!("DESCRIPTION:{}", escape_text(desc)));
        }
        if let Some(loc) = &comp.location {
            push_folded(&format!("LOCATION:{}", escape_text(loc)));
        }
        if let Some(status) = &comp.status {
            push_folded(&format!("STATUS:{}", status));
        }
        if let Some(priority) = comp.priority {
            push_folded(&format!("PRIORITY:{}", priority));
        }
        if comp.sequence > 0 {
            push_folded(&format!("SEQUENCE:{}", comp.sequence));
        }
        if let Some(rrule) = &comp.rrule {
            push_folded(&format!("RRULE:{}", rrule));
        }
        if let Some(lm) = &comp.last_modified {
            push_folded(&lm.format_property_line("LAST-MODIFIED"));
        }
        push_folded(&format!("END:{}", comp.kind.as_ics()));
    }

    push_folded("END:VCALENDAR");
    out
}

// ---------------------------------------------------------------------------
// ETag-Based 3-Way CalDAV Sync Engine
// ---------------------------------------------------------------------------

/// A versioned calendar record stored locally or fetched from a CalDAV server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncRecord {
    pub uid: String,
    pub etag: String,
    /// Last modification timestamp (Unix epoch seconds).
    pub modified_at: i64,
    /// Set to `true` on local records that were edited offline since last sync.
    pub dirty: bool,
    pub component: CalendarComponent,
}

impl SyncRecord {
    pub fn new(
        uid: impl Into<String>,
        etag: impl Into<String>,
        modified_at: i64,
        dirty: bool,
        component: CalendarComponent,
    ) -> Self {
        Self {
            uid: uid.into(),
            etag: etag.into(),
            modified_at,
            dirty,
            component,
        }
    }
}

/// 3-way sync delta classification for a single UID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyncDeltaKind {
    /// Exists only locally (not on remote).
    LocalOnly,
    /// Exists only on remote (not locally).
    RemoteOnly,
    /// Modified locally since baseline; remote ETag matches baseline.
    ModifiedLocal,
    /// Modified on remote since baseline; local is unmodified.
    ModifiedRemote,
    /// Both local and remote diverged from baseline (or collided without baseline).
    Conflict,
}

/// Deterministic conflict resolution policy when `SyncDeltaKind::Conflict` occurs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConflictPolicy {
    /// Keep the record with the newer `(modified_at, sequence)`; ties break to remote.
    KeepNewest,
    /// Local copy always wins and overwrites remote.
    KeepLocal,
    /// Remote copy always wins and overwrites local.
    KeepRemote,
    /// Keep remote under the original UID and fork local under `<uid>-conflict-local`.
    DuplicateBoth,
}

/// Concrete sync action emitted by `CalDavSyncEngine::plan_sync`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncAction {
    /// Upload local record to the CalDAV server.
    PushLocal { uid: String, record: SyncRecord },
    /// Apply remote record to the local store.
    PullRemote { uid: String, record: SyncRecord },
    /// Resolve a conflict by keeping remote under `original_uid` and pushing
    /// a forked copy of local under `duplicate_uid`.
    DuplicateBoth {
        original_uid: String,
        remote: SyncRecord,
        duplicate_uid: String,
        local_copy: SyncRecord,
    },
}

/// Per-UID delta entry produced by the 3-way diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncDelta {
    pub uid: String,
    pub kind: SyncDeltaKind,
    pub base_etag: Option<String>,
    pub local_etag: Option<String>,
    pub remote_etag: Option<String>,
}

/// Complete output of a 3-way CalDAV sync computation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlan {
    pub deltas: Vec<SyncDelta>,
    pub actions: Vec<SyncAction>,
    pub unchanged_count: usize,
    pub conflict_count: usize,
}

/// Stateless ETag-based 3-way CalDAV sync engine.
#[derive(Clone, Debug)]
pub struct CalDavSyncEngine {
    pub policy: ConflictPolicy,
}

impl CalDavSyncEngine {
    pub const fn new(policy: ConflictPolicy) -> Self {
        Self { policy }
    }

    /// Compute 3-way sync deltas and deterministic resolution actions.
    ///
    /// - `baseline`: map of `uid -> last_synced_etag` from the previous sync.
    /// - `local`: current local records.
    /// - `remote`: current remote records from the CalDAV collection.
    pub fn plan_sync(
        &self,
        baseline: &BTreeMap<String, String>,
        local: &[SyncRecord],
        remote: &[SyncRecord],
    ) -> SyncPlan {
        let mut local_map: BTreeMap<&str, &SyncRecord> = BTreeMap::new();
        for rec in local {
            local_map.insert(rec.uid.as_str(), rec);
        }
        let mut remote_map: BTreeMap<&str, &SyncRecord> = BTreeMap::new();
        for rec in remote {
            remote_map.insert(rec.uid.as_str(), rec);
        }

        // Collect all UIDs in deterministic sorted order via BTreeMap keys.
        let mut all_uids: BTreeMap<&str, ()> = BTreeMap::new();
        for uid in local_map.keys() {
            all_uids.insert(*uid, ());
        }
        for uid in remote_map.keys() {
            all_uids.insert(*uid, ());
        }

        let mut deltas = Vec::new();
        let mut actions = Vec::new();
        let mut unchanged_count = 0usize;
        let mut conflict_count = 0usize;

        for uid in all_uids.keys() {
            let base = baseline.get(*uid);
            let loc = local_map.get(*uid).copied();
            let rem = remote_map.get(*uid).copied();

            match (loc, rem) {
                (Some(l), None) => {
                    deltas.push(SyncDelta {
                        uid: (*uid).to_string(),
                        kind: SyncDeltaKind::LocalOnly,
                        base_etag: base.cloned(),
                        local_etag: Some(l.etag.clone()),
                        remote_etag: None,
                    });
                    actions.push(SyncAction::PushLocal {
                        uid: l.uid.clone(),
                        record: l.clone(),
                    });
                }
                (None, Some(r)) => {
                    deltas.push(SyncDelta {
                        uid: (*uid).to_string(),
                        kind: SyncDeltaKind::RemoteOnly,
                        base_etag: base.cloned(),
                        local_etag: None,
                        remote_etag: Some(r.etag.clone()),
                    });
                    actions.push(SyncAction::PullRemote {
                        uid: r.uid.clone(),
                        record: r.clone(),
                    });
                }
                (Some(l), Some(r)) => {
                    let local_changed = match base {
                        Some(b) => l.dirty || l.etag != *b,
                        None => l.dirty || l.etag != r.etag || l.component != r.component,
                    };
                    let remote_changed = match base {
                        Some(b) => r.etag != *b,
                        None => l.etag != r.etag || l.component != r.component,
                    };

                    match (local_changed, remote_changed) {
                        (false, false) => {
                            unchanged_count += 1;
                        }
                        (true, false) => {
                            deltas.push(SyncDelta {
                                uid: (*uid).to_string(),
                                kind: SyncDeltaKind::ModifiedLocal,
                                base_etag: base.cloned(),
                                local_etag: Some(l.etag.clone()),
                                remote_etag: Some(r.etag.clone()),
                            });
                            actions.push(SyncAction::PushLocal {
                                uid: l.uid.clone(),
                                record: l.clone(),
                            });
                        }
                        (false, true) => {
                            deltas.push(SyncDelta {
                                uid: (*uid).to_string(),
                                kind: SyncDeltaKind::ModifiedRemote,
                                base_etag: base.cloned(),
                                local_etag: Some(l.etag.clone()),
                                remote_etag: Some(r.etag.clone()),
                            });
                            actions.push(SyncAction::PullRemote {
                                uid: r.uid.clone(),
                                record: r.clone(),
                            });
                        }
                        (true, true) => {
                            // If ETags match and component content is identical despite dirty flag,
                            // treat as unchanged rather than false conflict.
                            if l.etag == r.etag && l.component == r.component {
                                unchanged_count += 1;
                                continue;
                            }
                            conflict_count += 1;
                            deltas.push(SyncDelta {
                                uid: (*uid).to_string(),
                                kind: SyncDeltaKind::Conflict,
                                base_etag: base.cloned(),
                                local_etag: Some(l.etag.clone()),
                                remote_etag: Some(r.etag.clone()),
                            });
                            actions.push(self.resolve_conflict(l, r));
                        }
                    }
                }
                (None, None) => {}
            }
        }

        SyncPlan {
            deltas,
            actions,
            unchanged_count,
            conflict_count,
        }
    }

    /// Deterministically resolve a conflict between `local` and `remote`.
    pub fn resolve_conflict(&self, local: &SyncRecord, remote: &SyncRecord) -> SyncAction {
        match self.policy {
            ConflictPolicy::KeepLocal => SyncAction::PushLocal {
                uid: local.uid.clone(),
                record: local.clone(),
            },
            ConflictPolicy::KeepRemote => SyncAction::PullRemote {
                uid: remote.uid.clone(),
                record: remote.clone(),
            },
            ConflictPolicy::KeepNewest => {
                let local_key = (local.modified_at, local.component.sequence);
                let remote_key = (remote.modified_at, remote.component.sequence);
                if local_key > remote_key {
                    SyncAction::PushLocal {
                        uid: local.uid.clone(),
                        record: local.clone(),
                    }
                } else {
                    SyncAction::PullRemote {
                        uid: remote.uid.clone(),
                        record: remote.clone(),
                    }
                }
            }
            ConflictPolicy::DuplicateBoth => {
                let dup_uid = format!("{}-conflict-local", local.uid);
                let mut local_copy = local.clone();
                local_copy.uid = dup_uid.clone();
                local_copy.etag = String::new();
                local_copy.dirty = true;
                local_copy.component.uid = dup_uid.clone();
                local_copy.component.summary = format!("{} (Conflict)", local.component.summary);
                SyncAction::DuplicateBoth {
                    original_uid: remote.uid.clone(),
                    remote: remote.clone(),
                    duplicate_uid: dup_uid,
                    local_copy,
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn unfold_and_fold_lines_rfc5545_roundtrip() {
        let long_desc = "Quarterly architecture review covering CalDAV 3-way sync, focus-time scheduling, and UTF-8 café naïve résumé notes across teams.";
        let mut ev = CalendarComponent::new_event("ev-fold-1@dreamroot", "Architecture, Review; Q4\\Notes");
        ev.dtstart = Some(IcsDateTime::with_tzid(2026, 12, 3, 14, 30, 0, "America/Chicago"));
        ev.dtend = Some(IcsDateTime::with_tzid(2026, 12, 3, 15, 30, 0, "America/Chicago"));
        ev.description = Some(format!("{}\nSecond line", long_desc));
        ev.location = Some(String::from("Room 4B, Floor 2; HQ"));
        ev.status = Some(String::from("CONFIRMED"));
        ev.priority = Some(2);
        ev.sequence = 3;
        ev.rrule = Some(String::from("FREQ=WEEKLY;INTERVAL=2;BYDAY=TH"));

        let mut todo = CalendarComponent::new_todo("todo-1@dreamroot", "Ship CalDAV sync");
        todo.dtstart = Some(IcsDateTime::utc(2026, 12, 3, 9, 0, 0));
        todo.dtend = Some(IcsDateTime::utc(2026, 12, 5, 17, 0, 0));
        todo.status = Some(String::from("IN-PROCESS"));
        todo.priority = Some(1);
        todo.sequence = 1;

        let serialized = serialize_icalendar(&[ev.clone(), todo.clone()]);

        // Every physical CRLF line must be <= 75 octets.
        for physical_line in serialized.split("\r\n") {
            assert!(
                physical_line.len() <= 75,
                "line exceeded 75 octets ({} bytes): {:?}",
                physical_line.len(),
                physical_line
            );
        }
        // Long description should have triggered at least one RFC 5545 fold.
        assert!(serialized.contains("\r\n "));

        let parsed = parse_icalendar(&serialized).expect("round-trip parse failed");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ev);
        assert_eq!(parsed[1], todo);
    }

    #[test]
    fn parse_folded_input_with_utc_offsets_and_nested_valarm() {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:nested-1@dreamroot\r\n",
            "DTSTART:20261203T100000-0600\r\n",
            "DTEND:20261203T110000Z\r\n",
            "SUMMARY:Design \r\n",
            " Sync\r\n",
            "\tMeeting\r\n",
            "BEGIN:VALARM\r\n",
            "ACTION:DISPLAY\r\n",
            "SUMMARY:Alarm Summary Should Not Overwrite Event\r\n",
            "END:VALARM\r\n",
            "PRIORITY:5\r\n",
            "SEQUENCE:2\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n"
        );

        let comps = parse_icalendar(ics).expect("parse failed");
        assert_eq!(comps.len(), 1);
        let c = &comps[0];
        assert_eq!(c.uid, "nested-1@dreamroot");
        assert_eq!(c.summary, "Design SyncMeeting");
        assert_eq!(c.priority, Some(5));
        assert_eq!(c.sequence, 2);

        let dtstart = c.dtstart.as_ref().unwrap();
        assert_eq!(dtstart.tz, IcsTimezone::FixedOffsetMinutes(-360));
        // 10:00-06:00 == 16:00Z
        let expected_utc = IcsDateTime::utc(2026, 12, 3, 16, 0, 0).to_epoch_secs();
        assert_eq!(dtstart.to_epoch_secs(), expected_utc);

        // Fixed offset normalizes to UTC Z when re-serialized.
        let out = serialize_icalendar(&comps);
        assert!(out.contains("DTSTART:20261203T160000Z\r\n"));
    }

    #[test]
    fn parse_rejects_malformed_inputs() {
        assert_eq!(parse_icalendar("HELLO"), Err(IcsParseError::MissingVCalendar));

        let missing_uid = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:No UID\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert_eq!(parse_icalendar(missing_uid), Err(IcsParseError::MissingUid));

        let bad_prio = "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:t1\r\nPRIORITY:12\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
        assert_eq!(parse_icalendar(bad_prio), Err(IcsParseError::InvalidPriority(12)));

        let unterminated = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:u1\r\nEND:VCALENDAR\r\n";
        assert_eq!(
            parse_icalendar(unterminated),
            Err(IcsParseError::UnterminatedComponent(ComponentKind::VEvent))
        );
    }

    fn mk_rec(uid: &str, etag: &str, modified_at: i64, dirty: bool, summary: &str, seq: u32) -> SyncRecord {
        let mut comp = CalendarComponent::new_event(uid, summary);
        comp.sequence = seq;
        SyncRecord::new(uid, etag, modified_at, dirty, comp)
    }

    #[test]
    fn three_way_sync_classifies_all_delta_kinds() {
        let mut baseline = BTreeMap::new();
        baseline.insert(String::from("unchanged"), String::from("\"e1\""));
        baseline.insert(String::from("mod-local"), String::from("\"e2\""));
        baseline.insert(String::from("mod-remote"), String::from("\"e3\""));
        baseline.insert(String::from("conflict"), String::from("\"e4\""));

        let local = vec![
            mk_rec("unchanged", "\"e1\"", 100, false, "Same", 0),
            mk_rec("local-only", "", 200, true, "New Local", 0),
            mk_rec("mod-local", "\"e2\"", 250, true, "Edited Locally", 1),
            mk_rec("mod-remote", "\"e3\"", 100, false, "Old Remote", 0),
            mk_rec("conflict", "\"e4\"", 300, true, "Local Fork", 2),
        ];
        let remote = vec![
            mk_rec("unchanged", "\"e1\"", 100, false, "Same", 0),
            mk_rec("remote-only", "\"r1\"", 180, false, "New Remote", 0),
            mk_rec("mod-local", "\"e2\"", 100, false, "Original", 0),
            mk_rec("mod-remote", "\"e3-v2\"", 260, false, "Edited Remotely", 1),
            mk_rec("conflict", "\"e4-v2\"", 290, false, "Remote Fork", 2),
        ];

        let engine = CalDavSyncEngine::new(ConflictPolicy::KeepNewest);
        let plan = engine.plan_sync(&baseline, &local, &remote);

        assert_eq!(plan.unchanged_count, 1);
        assert_eq!(plan.conflict_count, 1);
        assert_eq!(plan.deltas.len(), 5);

        let kind_of = |uid: &str| {
            plan.deltas
                .iter()
                .find(|d| d.uid == uid)
                .map(|d| d.kind)
                .unwrap()
        };
        assert_eq!(kind_of("local-only"), SyncDeltaKind::LocalOnly);
        assert_eq!(kind_of("remote-only"), SyncDeltaKind::RemoteOnly);
        assert_eq!(kind_of("mod-local"), SyncDeltaKind::ModifiedLocal);
        assert_eq!(kind_of("mod-remote"), SyncDeltaKind::ModifiedRemote);
        assert_eq!(kind_of("conflict"), SyncDeltaKind::Conflict);

        // Under KeepNewest, local modified_at (300) > remote modified_at (290) => PushLocal.
        assert!(plan.actions.iter().any(|a| matches!(
            a,
            SyncAction::PushLocal { uid, .. } if uid == "conflict"
        )));
    }

    #[test]
    fn conflict_policies_are_deterministic() {
        let mut baseline = BTreeMap::new();
        baseline.insert(String::from("c1"), String::from("\"base\""));

        let local = vec![mk_rec("c1", "\"base\"", 100, true, "Local Title", 1)];
        let remote = vec![mk_rec("c1", "\"srv2\"", 200, false, "Remote Title", 2)];

        // KeepNewest -> remote (200 > 100)
        let p_newest = CalDavSyncEngine::new(ConflictPolicy::KeepNewest)
            .plan_sync(&baseline, &local, &remote);
        assert!(matches!(
            &p_newest.actions[0],
            SyncAction::PullRemote { uid, record } if uid == "c1" && record.component.summary == "Remote Title"
        ));

        // KeepLocal -> local
        let p_local = CalDavSyncEngine::new(ConflictPolicy::KeepLocal)
            .plan_sync(&baseline, &local, &remote);
        assert!(matches!(
            &p_local.actions[0],
            SyncAction::PushLocal { uid, record } if uid == "c1" && record.component.summary == "Local Title"
        ));

        // KeepRemote -> remote
        let p_remote = CalDavSyncEngine::new(ConflictPolicy::KeepRemote)
            .plan_sync(&baseline, &local, &remote);
        assert!(matches!(
            &p_remote.actions[0],
            SyncAction::PullRemote { uid, record } if uid == "c1" && record.component.summary == "Remote Title"
        ));

        // DuplicateBoth -> remote preserved, local forked with deterministic UID & suffix
        let p_dup = CalDavSyncEngine::new(ConflictPolicy::DuplicateBoth)
            .plan_sync(&baseline, &local, &remote);
        match &p_dup.actions[0] {
            SyncAction::DuplicateBoth {
                original_uid,
                remote: r,
                duplicate_uid,
                local_copy,
            } => {
                assert_eq!(original_uid, "c1");
                assert_eq!(r.component.summary, "Remote Title");
                assert_eq!(duplicate_uid, "c1-conflict-local");
                assert_eq!(local_copy.uid, "c1-conflict-local");
                assert_eq!(local_copy.component.summary, "Local Title (Conflict)");
            }
            other => panic!("expected DuplicateBoth, got {:?}", other),
        }
    }
}
