// SPDX-License-Identifier: GPL-3.0-only
//! Splicy subtitle engine: SubRip (`.srt`) and WebVTT (`.vtt`) parsers/exporters,
//! clamped timecode shifting, O(log N) binary-searched playhead lookup, and
//! reading-speed (CPS) + overlap QA checks.
//!
//! `no_std` + `alloc` compatible with `#![forbid(unsafe_code)]`.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Default maximum comfortable reading speed in characters per second (CPS).
pub const DEFAULT_MAX_CPS: u32 = 20;

/// A single timed subtitle cue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleCue {
    /// Optional WebVTT cue identifier (preserved on WebVTT export).
    pub id: Option<String>,
    /// Inclusive cue start time in milliseconds.
    pub start_ms: u64,
    /// Exclusive cue end time in milliseconds.
    pub end_ms: u64,
    /// Cue display text (lines separated by `\n`).
    pub text: String,
    /// Optional WebVTT cue settings (e.g. `align:start position:10%`).
    pub settings: Option<String>,
}

impl SubtitleCue {
    /// Creates a new subtitle cue without an identifier or WebVTT settings.
    pub fn new(start_ms: u64, end_ms: u64, text: impl Into<String>) -> Self {
        Self {
            id: None,
            start_ms,
            end_ms: end_ms.max(start_ms),
            text: text.into(),
            settings: None,
        }
    }

    /// Duration of this cue in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms)
    }

    /// Counts visible characters in the cue text, excluding line breaks (`\r`, `\n`)
    /// and inline markup tags (`<...>`).
    pub fn visible_char_count(&self) -> usize {
        let mut count = 0usize;
        let mut in_tag = false;
        for c in self.text.chars() {
            match c {
                '<' => in_tag = true,
                '>' if in_tag => in_tag = false,
                '\r' | '\n' => {}
                _ if !in_tag => count += 1,
                _ => {}
            }
        }
        count
    }

    /// Reading speed in hundredths of a character per second (CPS × 100), computed
    /// with integer arithmetic (`None` if duration is 0 ms).
    pub fn cps_x100(&self) -> Option<u64> {
        let dur = self.duration_ms();
        if dur == 0 {
            return None;
        }
        let chars = self.visible_char_count() as u128;
        // (chars / (dur / 1000)) * 100 = chars * 100_000 / dur (rounded to nearest).
        let scaled = (chars * 100_000 + (dur as u128) / 2) / (dur as u128);
        Some(scaled.min(u64::MAX as u128) as u64)
    }

    /// Returns `true` if this cue's reading speed strictly exceeds `max_cps`
    /// characters per second (exact integer comparison without float rounding drift).
    pub fn exceeds_cps(&self, max_cps: u32) -> bool {
        let dur = self.duration_ms();
        if dur == 0 {
            return self.visible_char_count() > 0;
        }
        let chars = self.visible_char_count() as u128;
        chars * 1000 > (max_cps as u128) * (dur as u128)
    }
}

/// Errors returned while parsing `.srt` or `.vtt` subtitle tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubtitleError {
    MissingWebVttHeader,
    MissingTimingArrow { block: usize },
    InvalidTimecode { block: usize },
    EndBeforeStart { block: usize, start_ms: u64, end_ms: u64 },
}

impl fmt::Display for SubtitleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SubtitleError::MissingWebVttHeader => write!(f, "missing WEBVTT header"),
            SubtitleError::MissingTimingArrow { block } => {
                write!(f, "block {block}: missing '-->' timing separator")
            }
            SubtitleError::InvalidTimecode { block } => {
                write!(f, "block {block}: invalid timecode")
            }
            SubtitleError::EndBeforeStart {
                block,
                start_ms,
                end_ms,
            } => write!(
                f,
                "block {block}: end time {end_ms}ms precedes start time {start_ms}ms"
            ),
        }
    }
}

/// Classification of a subtitle QA warning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QaIssueKind {
    /// Cue reading speed exceeds the configured CPS threshold.
    ReadingSpeedTooFast {
        cps_x100: u64,
        limit_cps: u32,
        char_count: usize,
        duration_ms: u64,
    },
    /// Cue overlaps a subsequent cue on the timeline.
    OverlappingCue {
        other_index: usize,
        overlap_ms: u64,
    },
    /// Cue has zero duration (`end_ms <= start_ms`).
    ZeroDuration,
}

/// A QA diagnostic tied to a specific cue index in [`SubtitleTrack::cues`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QaIssue {
    pub cue_index: usize,
    pub kind: QaIssueKind,
}

/// An ordered subtitle track with O(log N) playhead lookup and SRT/WebVTT codecs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleTrack {
    cues: Vec<SubtitleCue>,
    /// Monotonic prefix maximum of `end_ms` across `cues`, enabling O(log N) binary
    /// search bounds even when cues overlap.
    max_end_prefix: Vec<u64>,
}

impl SubtitleTrack {
    /// Creates an empty subtitle track.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a track from an arbitrary list of cues, sorting them by `(start_ms, end_ms)`.
    pub fn from_cues(mut cues: Vec<SubtitleCue>) -> Self {
        cues.sort_by_key(|c| (c.start_ms, c.end_ms));
        let mut track = Self {
            cues,
            max_end_prefix: Vec::new(),
        };
        track.rebuild_index();
        track
    }

    /// Returns all cues in start-time order.
    pub fn cues(&self) -> &[SubtitleCue] {
        &self.cues
    }

    /// Number of cues in the track.
    pub fn len(&self) -> usize {
        self.cues.len()
    }

    /// Returns `true` if the track contains no cues.
    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// Inserts a cue while preserving sorted order and the binary-search index.
    pub fn add_cue(&mut self, cue: SubtitleCue) {
        let pos = self
            .cues
            .partition_point(|c| (c.start_ms, c.end_ms) <= (cue.start_ms, cue.end_ms));
        self.cues.insert(pos, cue);
        self.rebuild_index();
    }

    fn rebuild_index(&mut self) {
        self.max_end_prefix.clear();
        self.max_end_prefix.reserve(self.cues.len());
        let mut running_max = 0u64;
        for cue in &self.cues {
            if cue.end_ms > running_max {
                running_max = cue.end_ms;
            }
            self.max_end_prefix.push(running_max);
        }
    }

    /// Shifts every cue's `start_ms` and `end_ms` by `delta_ms`, clamping at `0`.
    pub fn shift_all(&mut self, delta_ms: i64) {
        let delta = delta_ms as i128;
        for cue in &mut self.cues {
            cue.start_ms = shift_clamped(cue.start_ms, delta);
            cue.end_ms = shift_clamped(cue.end_ms, delta).max(cue.start_ms);
        }
        self.cues.sort_by_key(|c| (c.start_ms, c.end_ms));
        self.rebuild_index();
    }

    /// Binary-searched O(log N) playhead lookup returning all cues active at `time_ms`
    /// under half-open interval semantics `[start_ms, end_ms)`.
    pub fn active_cues_at(&self, time_ms: u64) -> Vec<&SubtitleCue> {
        if self.cues.is_empty() {
            return Vec::new();
        }
        // All cues with index >= hi have start_ms > time_ms and cannot be active.
        let hi = self.cues.partition_point(|c| c.start_ms <= time_ms);
        if hi == 0 {
            return Vec::new();
        }
        // All cues with index < lo have max_end_prefix <= time_ms, so end_ms <= time_ms.
        let lo = self.max_end_prefix[..hi].partition_point(|&m| m <= time_ms);
        let mut active = Vec::new();
        for cue in &self.cues[lo..hi] {
            if cue.start_ms <= time_ms && time_ms < cue.end_ms {
                active.push(cue);
            }
        }
        active
    }

    /// Runs the QA checker with the default reading-speed threshold ([`DEFAULT_MAX_CPS`] = 20 CPS),
    /// flagging cues exceeding 20 CPS, zero-duration cues, and overlapping cues.
    pub fn qa_check(&self) -> Vec<QaIssue> {
        self.qa_check_with_limit(DEFAULT_MAX_CPS)
    }

    /// Runs the QA checker with a custom maximum reading speed `max_cps`.
    pub fn qa_check_with_limit(&self, max_cps: u32) -> Vec<QaIssue> {
        let mut issues = Vec::new();
        for (i, cue) in self.cues.iter().enumerate() {
            let dur = cue.duration_ms();
            if dur == 0 {
                issues.push(QaIssue {
                    cue_index: i,
                    kind: QaIssueKind::ZeroDuration,
                });
            } else if cue.exceeds_cps(max_cps) {
                issues.push(QaIssue {
                    cue_index: i,
                    kind: QaIssueKind::ReadingSpeedTooFast {
                        cps_x100: cue.cps_x100().unwrap_or(0),
                        limit_cps: max_cps,
                        char_count: cue.visible_char_count(),
                        duration_ms: dur,
                    },
                });
            }

            // Because cues are sorted by start_ms, only subsequent cues starting before
            // cue.end_ms can overlap with cue i.
            for j in (i + 1)..self.cues.len() {
                let other = &self.cues[j];
                if other.start_ms >= cue.end_ms {
                    break;
                }
                let overlap_end = cue.end_ms.min(other.end_ms);
                let overlap_ms = overlap_end.saturating_sub(other.start_ms);
                if overlap_ms > 0 {
                    issues.push(QaIssue {
                        cue_index: i,
                        kind: QaIssueKind::OverlappingCue {
                            other_index: j,
                            overlap_ms,
                        },
                    });
                }
            }
        }
        issues
    }

    /// Parses a SubRip (`.srt`) document into a [`SubtitleTrack`].
    pub fn parse_srt(input: &str) -> Result<Self, SubtitleError> {
        let normalized = normalize_newlines(input.strip_prefix('\u{FEFF}').unwrap_or(input));
        let mut cues = Vec::new();
        let mut block_idx = 0usize;

        for block in split_blocks(&normalized) {
            block_idx += 1;
            let lines: Vec<&str> = block.lines().collect();
            if lines.is_empty() {
                continue;
            }
            // Optional sequence number on the first line.
            let timing_idx = if lines[0].contains("-->") {
                0
            } else if lines.len() >= 2 && lines[1].contains("-->") {
                1
            } else {
                return Err(SubtitleError::MissingTimingArrow { block: block_idx });
            };

            let (start_ms, end_ms, _settings) = parse_timing_line(lines[timing_idx], block_idx)?;
            let text = lines[timing_idx + 1..].join("\n");
            cues.push(SubtitleCue {
                id: None,
                start_ms,
                end_ms,
                text,
                settings: None,
            });
        }

        Ok(Self::from_cues(cues))
    }

    /// Exports this track in SubRip (`.srt`) format (`HH:MM:SS,mmm`).
    pub fn to_srt(&self) -> String {
        let mut out = String::new();
        for (i, cue) in self.cues.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&format!(
                "{}\n{} --> {}\n{}\n",
                i + 1,
                format_srt_timecode(cue.start_ms),
                format_srt_timecode(cue.end_ms),
                cue.text
            ));
        }
        out
    }

    /// Parses a WebVTT (`.vtt`) document into a [`SubtitleTrack`].
    pub fn parse_vtt(input: &str) -> Result<Self, SubtitleError> {
        let normalized = normalize_newlines(input.strip_prefix('\u{FEFF}').unwrap_or(input));
        let mut blocks = split_blocks(&normalized);
        let Some(header) = blocks.next() else {
            return Err(SubtitleError::MissingWebVttHeader);
        };
        let first_line = header.lines().next().unwrap_or("");
        let valid_header = first_line == "WEBVTT"
            || first_line.starts_with("WEBVTT ")
            || first_line.starts_with("WEBVTT\t");
        if !valid_header {
            return Err(SubtitleError::MissingWebVttHeader);
        }

        let mut cues = Vec::new();
        let mut block_idx = 0usize;

        for block in blocks {
            block_idx += 1;
            let lines: Vec<&str> = block.lines().collect();
            if lines.is_empty() {
                continue;
            }
            let head = lines[0].trim();
            if head == "NOTE"
                || head.starts_with("NOTE ")
                || head.starts_with("NOTE\t")
                || head == "STYLE"
                || head.starts_with("STYLE ")
                || head == "REGION"
                || head.starts_with("REGION ")
            {
                continue;
            }

            let (id, timing_idx) = if lines[0].contains("-->") {
                (None, 0)
            } else if lines.len() >= 2 && lines[1].contains("-->") {
                (Some(lines[0].trim().to_string()), 1)
            } else {
                return Err(SubtitleError::MissingTimingArrow { block: block_idx });
            };

            let (start_ms, end_ms, settings) = parse_timing_line(lines[timing_idx], block_idx)?;
            let text = lines[timing_idx + 1..].join("\n");
            cues.push(SubtitleCue {
                id,
                start_ms,
                end_ms,
                text,
                settings,
            });
        }

        Ok(Self::from_cues(cues))
    }

    /// Exports this track in WebVTT (`.vtt`) format (`HH:MM:SS.mmm`).
    pub fn to_vtt(&self) -> String {
        let mut out = String::from("WEBVTT\n");
        for cue in &self.cues {
            out.push('\n');
            if let Some(ref id) = cue.id {
                out.push_str(id);
                out.push('\n');
            }
            out.push_str(&format!(
                "{} --> {}",
                format_vtt_timecode(cue.start_ms),
                format_vtt_timecode(cue.end_ms)
            ));
            if let Some(ref settings) = cue.settings {
                if !settings.is_empty() {
                    out.push(' ');
                    out.push_str(settings);
                }
            }
            out.push('\n');
            out.push_str(&cue.text);
            out.push('\n');
        }
        out
    }
}

/// Formats milliseconds as a SubRip timecode (`HH:MM:SS,mmm`).
pub fn format_srt_timecode(ms: u64) -> String {
    format_timecode_with_sep(ms, ',')
}

/// Formats milliseconds as a WebVTT timecode (`HH:MM:SS.mmm`).
pub fn format_vtt_timecode(ms: u64) -> String {
    format_timecode_with_sep(ms, '.')
}

fn format_timecode_with_sep(ms: u64, sep: char) -> String {
    let millis = ms % 1000;
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    format!("{hours:02}:{mins:02}:{secs:02}{sep}{millis:03}")
}

/// Parses an SRT (`HH:MM:SS,mmm`) or WebVTT (`HH:MM:SS.mmm` / `MM:SS.mmm`) timecode
/// into milliseconds.
pub fn parse_timecode(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (hms, ms_str) = match s.rsplit_once(',') {
        Some(pair) => pair,
        None => s.rsplit_once('.')?,
    };
    if ms_str.len() != 3 || !ms_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let millis = ms_str.parse::<u64>().ok()?;
    let parts: Vec<&str> = hms.split(':').collect();
    let (hours, mins, secs) = match parts.as_slice() {
        [m, s] => (0u64, parse_two_or_more(m)?, parse_exact_two(s)?),
        [h, m, s] => (parse_two_or_more(h)?, parse_exact_two(m)?, parse_exact_two(s)?),
        _ => return None,
    };
    if mins >= 60 || secs >= 60 {
        return None;
    }
    let total_secs = hours
        .checked_mul(3600)?
        .checked_add(mins.checked_mul(60)?)?
        .checked_add(secs)?;
    total_secs.checked_mul(1000)?.checked_add(millis)
}

fn parse_exact_two(s: &str) -> Option<u64> {
    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn parse_two_or_more(s: &str) -> Option<u64> {
    if s.len() < 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok()
}

fn parse_timing_line(
    line: &str,
    block: usize,
) -> Result<(u64, u64, Option<String>), SubtitleError> {
    let (left, right) = line
        .split_once("-->")
        .ok_or(SubtitleError::MissingTimingArrow { block })?;
    let start_ms =
        parse_timecode(left.trim()).ok_or(SubtitleError::InvalidTimecode { block })?;
    let right_trimmed = right.trim();
    let (end_token, rest) = match right_trimmed.find(|c: char| c == ' ' || c == '\t') {
        Some(idx) => (&right_trimmed[..idx], Some(right_trimmed[idx..].trim())),
        None => (right_trimmed, None),
    };
    let end_ms = parse_timecode(end_token).ok_or(SubtitleError::InvalidTimecode { block })?;
    if end_ms < start_ms {
        return Err(SubtitleError::EndBeforeStart {
            block,
            start_ms,
            end_ms,
        });
    }
    let settings = rest.filter(|s| !s.is_empty()).map(ToString::to_string);
    Ok((start_ms, end_ms, settings))
}

fn shift_clamped(ms: u64, delta: i128) -> u64 {
    let shifted = (ms as i128) + delta;
    if shifted <= 0 {
        0
    } else if shifted > u64::MAX as i128 {
        u64::MAX
    } else {
        shifted as u64
    }
}

fn normalize_newlines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

fn split_blocks(normalized: &str) -> impl Iterator<Item = &str> {
    normalized
        .split("\n\n")
        .map(|b| b.trim_matches('\n'))
        .filter(|b| !b.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_parse_and_export_round_trip() {
        let srt = "\u{FEFF}1\r\n00:00:01,250 --> 00:00:03,500\r\nHello, Splicy!\r\nSecond line.\r\n\r\n2\r\n01:02:03,004 --> 01:02:05,999\r\nThird line.\r\n";
        let track = SubtitleTrack::parse_srt(srt).unwrap();
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues()[0].start_ms, 1_250);
        assert_eq!(track.cues()[0].end_ms, 3_500);
        assert_eq!(track.cues()[0].text, "Hello, Splicy!\nSecond line.");
        assert_eq!(track.cues()[1].start_ms, 3_723_004);
        assert_eq!(track.cues()[1].end_ms, 3_725_999);

        let exported = track.to_srt();
        assert_eq!(
            exported,
            "1\n00:00:01,250 --> 00:00:03,500\nHello, Splicy!\nSecond line.\n\n2\n01:02:03,004 --> 01:02:05,999\nThird line.\n"
        );
        let reparsed = SubtitleTrack::parse_srt(&exported).unwrap();
        assert_eq!(reparsed, track);
    }

    #[test]
    fn vtt_parse_and_export_with_short_timecodes_notes_and_settings() {
        let vtt = "WEBVTT - Demo Track\n\nNOTE\nIgnored comment block\n\nintro\n00:01.500 --> 00:04.000 align:start position:10%\nWelcome to <i>Splicy</i>.\n\n00:00:05.000 --> 00:00:08.250\nSecond cue.\n";
        let track = SubtitleTrack::parse_vtt(vtt).unwrap();
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues()[0].id.as_deref(), Some("intro"));
        assert_eq!(track.cues()[0].start_ms, 1_500);
        assert_eq!(track.cues()[0].end_ms, 4_000);
        assert_eq!(
            track.cues()[0].settings.as_deref(),
            Some("align:start position:10%")
        );
        assert_eq!(track.cues()[0].visible_char_count(), 18); // "Welcome to Splicy."

        let exported = track.to_vtt();
        let reparsed = SubtitleTrack::parse_vtt(&exported).unwrap();
        assert_eq!(reparsed, track);
    }

    #[test]
    fn vtt_rejects_missing_header_and_inverted_range() {
        assert_eq!(
            SubtitleTrack::parse_vtt("00:00:01.000 --> 00:00:02.000\nHi\n"),
            Err(SubtitleError::MissingWebVttHeader)
        );
        assert_eq!(
            SubtitleTrack::parse_srt("1\n00:00:05,000 --> 00:00:02,000\nBackwards\n"),
            Err(SubtitleError::EndBeforeStart {
                block: 1,
                start_ms: 5_000,
                end_ms: 2_000,
            })
        );
    }

    #[test]
    fn shift_all_positive_and_negative_clamped_at_zero() {
        let mut track = SubtitleTrack::from_cues(alloc::vec![
            SubtitleCue::new(1_000, 3_000, "First"),
            SubtitleCue::new(5_000, 8_000, "Second"),
        ]);

        track.shift_all(500);
        assert_eq!((track.cues()[0].start_ms, track.cues()[0].end_ms), (1_500, 3_500));
        assert_eq!((track.cues()[1].start_ms, track.cues()[1].end_ms), (5_500, 8_500));

        // Negative shift clamps cue 0 at 0..1500 and cue 1 at 3500..6500.
        track.shift_all(-2_000);
        assert_eq!((track.cues()[0].start_ms, track.cues()[0].end_ms), (0, 1_500));
        assert_eq!((track.cues()[1].start_ms, track.cues()[1].end_ms), (3_500, 6_500));

        // Huge negative shift clamps both endpoints cleanly to 0 without underflow.
        track.shift_all(i64::MIN);
        assert_eq!((track.cues()[0].start_ms, track.cues()[0].end_ms), (0, 0));
        assert_eq!((track.cues()[1].start_ms, track.cues()[1].end_ms), (0, 0));
    }

    #[test]
    fn active_cues_at_binary_search_and_overlaps() {
        let mut cues = Vec::new();
        // 500 non-overlapping cues: [i*1000, i*1000 + 800)
        for i in 0u64..500 {
            cues.push(SubtitleCue::new(i * 1_000, i * 1_000 + 800, format!("Cue {i}")));
        }
        // Plus a long overlapping narrator cue spanning [10_000, 25_000).
        cues.push(SubtitleCue::new(10_000, 25_000, "Narrator"));
        let track = SubtitleTrack::from_cues(cues);

        // Before start and in gap: empty.
        assert!(track.active_cues_at(900).is_empty());
        // Half-open boundary: inclusive at start, exclusive at end.
        assert_eq!(track.active_cues_at(2_000).len(), 1);
        assert_eq!(track.active_cues_at(2_000)[0].text, "Cue 2");
        assert!(track.active_cues_at(2_800).is_empty());

        // Inside the long narrator cue + Cue 20: both returned.
        let at_20500 = track.active_cues_at(20_500);
        assert_eq!(at_20500.len(), 2);
        let texts: Vec<&str> = at_20500.iter().map(|c| c.text.as_str()).collect();
        assert!(texts.contains(&"Narrator"));
        assert!(texts.contains(&"Cue 20"));

        // Inside the long narrator cue during a gap between Cue 20 and Cue 21: only Narrator.
        let at_20900 = track.active_cues_at(20_900);
        assert_eq!(at_20900.len(), 1);
        assert_eq!(at_20900[0].text, "Narrator");
    }

    #[test]
    fn qa_checker_flags_over_20_cps_and_overlaps() {
        let track = SubtitleTrack::from_cues(alloc::vec![
            // Exactly 20 CPS (20 chars in 1000ms) -> OK.
            SubtitleCue::new(0, 1_000, "12345678901234567890"),
            // 21 chars in 1000ms = 21 CPS -> flagged!
            SubtitleCue::new(1_000, 2_000, "123456789012345678901"),
            // Overlaps cue 1 by 250ms (1750..2000) -> cue 1 flagged for overlapping cue 2.
            SubtitleCue::new(1_750, 4_000, "Normal pace"),
        ]);

        let issues = track.qa_check();
        assert_eq!(issues.len(), 2);
        assert_eq!(
            issues[0],
            QaIssue {
                cue_index: 1,
                kind: QaIssueKind::ReadingSpeedTooFast {
                    cps_x100: 2_100,
                    limit_cps: 20,
                    char_count: 21,
                    duration_ms: 1_000,
                },
            }
        );
        assert_eq!(
            issues[1],
            QaIssue {
                cue_index: 1,
                kind: QaIssueKind::OverlappingCue {
                    other_index: 2,
                    overlap_ms: 250,
                },
            }
        );
    }
}
