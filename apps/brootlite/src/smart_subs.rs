// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite Smart Subtitles Engine (SRT / WebVTT / ASS-SSA).
//!
//! Pure `#![no_std]` + `alloc` module: compiles into Brootlite (`x86_64-sex-app.json`)
//! and is directly host-testable via `rustc --test --edition 2021 apps/brootlite/src/smart_subs.rs`.
//!
//! Features:
//! - SRT, WebVTT, and basic ASS/SSA subtitle parsers with automatic format detection.
//! - HTML/WebVTT tag and ASS `{...}` override stripping + common HTML entity decoding.
//! - `O(log N)` binary-search millisecond cue lookup (including overlapping cue support via
//!   prefix-maximum end timestamps).
//! - Positive/negative time-offset shifting (`shift_offset_ms`).
//! - Exact rational FPS drift resync (`23.976 <-> 25.0` via `24000/1001` and `25/1`, plus
//!   general `src_fps -> dst_fps` scaling).

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Exact NTSC film frame rate numerator (`24000 / 1001 ≈ 23.976023976...`).
pub const FPS_23_976_NUM: u64 = 24_000;
/// Exact NTSC film frame rate denominator.
pub const FPS_23_976_DEN: u64 = 1_001;

/// Exact PAL frame rate numerator (`25 / 1`).
pub const FPS_25_NUM: u64 = 25;
/// Exact PAL frame rate denominator.
pub const FPS_25_DEN: u64 = 1;

/// Supported subtitle container/text formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleFormat {
    Srt,
    WebVtt,
    Ass,
}

/// A single parsed, style-stripped subtitle cue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleCue {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

/// A sorted, binary-searchable collection of subtitle cues.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleTrack {
    cues: Vec<SubtitleCue>,
    /// Prefix maximum of `end_ms` so overlapping cues can be queried in `O(log N + k)`.
    max_end_prefix: Vec<u64>,
}

impl SubtitleTrack {
    /// Creates an empty subtitle track.
    pub fn new() -> Self {
        Self {
            cues: Vec::new(),
            max_end_prefix: Vec::new(),
        }
    }

    /// Builds a sorted track from a list of cues, discarding empty/invalid cues (`end_ms <= start_ms`).
    pub fn from_cues(mut cues: Vec<SubtitleCue>) -> Self {
        cues.retain(|c| c.end_ms > c.start_ms && !c.text.is_empty());
        cues.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then_with(|| a.end_ms.cmp(&b.end_ms)));
        let mut track = Self {
            cues,
            max_end_prefix: Vec::new(),
        };
        track.rebuild_index();
        track
    }

    /// Auto-detects SRT, WebVTT, or ASS/SSA and parses the track.
    pub fn parse(input: &str) -> Self {
        match detect_format(input) {
            SubtitleFormat::WebVtt => parse_vtt(input),
            SubtitleFormat::Ass => parse_ass(input),
            SubtitleFormat::Srt => parse_srt(input),
        }
    }

    /// Number of cues in the track.
    pub fn len(&self) -> usize {
        self.cues.len()
    }

    /// Returns true if the track contains no cues.
    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// Returns the sorted slice of cues.
    pub fn cues(&self) -> &[SubtitleCue] {
        &self.cues
    }

    fn rebuild_index(&mut self) {
        self.max_end_prefix.clear();
        self.max_end_prefix.reserve(self.cues.len());
        let mut running_max = 0u64;
        for c in &self.cues {
            if c.end_ms > running_max {
                running_max = c.end_ms;
            }
            self.max_end_prefix.push(running_max);
        }
    }

    /// `O(log N)` binary-search lookup returning the primary active cue at `time_ms`
    /// (`start_ms <= time_ms < end_ms`). If multiple cues overlap, returns the most recently
    /// started active cue.
    pub fn cue_at(&self, time_ms: u64) -> Option<&SubtitleCue> {
        let hi = self.cues.partition_point(|c| c.start_ms <= time_ms);
        let mut i = hi;
        while i > 0 {
            i -= 1;
            if self.max_end_prefix[i] <= time_ms {
                break;
            }
            if self.cues[i].end_ms > time_ms {
                return Some(&self.cues[i]);
            }
        }
        None
    }

    /// `O(log N + k)` lookup returning all active cues overlapping `time_ms` in chronological order.
    pub fn active_cues_at(&self, time_ms: u64) -> Vec<&SubtitleCue> {
        let hi = self.cues.partition_point(|c| c.start_ms <= time_ms);
        let mut found = Vec::new();
        let mut i = hi;
        while i > 0 {
            i -= 1;
            if self.max_end_prefix[i] <= time_ms {
                break;
            }
            if self.cues[i].end_ms > time_ms {
                found.push(&self.cues[i]);
            }
        }
        found.reverse();
        found
    }

    /// `O(log N)` lookup returning the first cue starting strictly after `time_ms`.
    pub fn next_cue_after(&self, time_ms: u64) -> Option<&SubtitleCue> {
        let idx = self.cues.partition_point(|c| c.start_ms <= time_ms);
        self.cues.get(idx)
    }

    /// Shifts all cue timestamps by `delta_ms` (positive delays subtitles, negative advances them).
    ///
    /// Cues shifted completely before `0 ms` are dropped; cues straddling `0 ms` have their
    /// `start_ms` clamped to `0`.
    pub fn shift_offset_ms(&mut self, delta_ms: i64) {
        if delta_ms == 0 {
            return;
        }
        let mut shifted = Vec::with_capacity(self.cues.len());
        for mut c in self.cues.drain(..) {
            if delta_ms > 0 {
                let d = delta_ms as u64;
                c.start_ms = c.start_ms.saturating_add(d);
                c.end_ms = c.end_ms.saturating_add(d);
                shifted.push(c);
            } else {
                let d = delta_ms.unsigned_abs();
                if c.end_ms <= d {
                    continue;
                }
                c.start_ms = c.start_ms.saturating_sub(d);
                c.end_ms = c.end_ms.saturating_sub(d);
                if c.end_ms > c.start_ms {
                    shifted.push(c);
                }
            }
        }
        self.cues = shifted;
        self.rebuild_index();
    }

    /// Resyncs subtitle timestamps from `src_num/src_den` FPS to `dst_num/dst_den` FPS using
    /// exact rounded `u128` rational arithmetic (`new_ms = round(old_ms * src_fps / dst_fps)`).
    pub fn resync_fps_rational(&mut self, src_num: u64, src_den: u64, dst_num: u64, dst_den: u64) {
        if src_num == 0 || src_den == 0 || dst_num == 0 || dst_den == 0 {
            return;
        }
        let scale_num = (src_num as u128) * (dst_den as u128);
        let scale_den = (src_den as u128) * (dst_num as u128);
        if scale_num == scale_den {
            return;
        }
        let half = scale_den / 2;
        for c in &mut self.cues {
            let new_start = ((c.start_ms as u128) * scale_num + half) / scale_den;
            let mut new_end = ((c.end_ms as u128) * scale_num + half) / scale_den;
            if new_end <= new_start {
                new_end = new_start + 1;
            }
            c.start_ms = new_start as u64;
            c.end_ms = new_end as u64;
        }
        self.rebuild_index();
    }

    /// Resyncs subtitle timestamps using milli-FPS values (e.g. `23_976` -> `25_000`).
    pub fn resync_fps_milli(&mut self, src_fps_milli: u64, dst_fps_milli: u64) {
        self.resync_fps_rational(src_fps_milli, 1_000, dst_fps_milli, 1_000);
    }

    /// Resyncs subtitles authored for `23.976` fps (`24000/1001`) to `25.0` fps PAL playback.
    pub fn resync_23976_to_25(&mut self) {
        self.resync_fps_rational(FPS_23_976_NUM, FPS_23_976_DEN, FPS_25_NUM, FPS_25_DEN);
    }

    /// Resyncs subtitles authored for `25.0` fps PAL to `23.976` fps (`24000/1001`) NTSC playback.
    pub fn resync_25_to_23976(&mut self) {
        self.resync_fps_rational(FPS_25_NUM, FPS_25_DEN, FPS_23_976_NUM, FPS_23_976_DEN);
    }
}

/// Auto-detects subtitle format from file header/content.
pub fn detect_format(input: &str) -> SubtitleFormat {
    let stripped = input.strip_prefix('\u{FEFF}').unwrap_or(input).trim_start();
    if stripped.starts_with("WEBVTT") {
        return SubtitleFormat::WebVtt;
    }
    for line in stripped.lines().take(24) {
        let t = line.trim();
        if t.eq_ignore_ascii_case("[Script Info]")
            || t.eq_ignore_ascii_case("[Events]")
            || t.starts_with("Dialogue:")
        {
            return SubtitleFormat::Ass;
        }
    }
    SubtitleFormat::Srt
}

/// Strips HTML/WebVTT tags (`<...>`) and ASS override blocks (`{...}`), decodes common
/// HTML entities, and normalizes line breaks.
pub fn strip_style_tags(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut in_angle = false;
    let mut in_brace = false;
    for ch in raw.chars() {
        match ch {
            '<' if !in_brace => in_angle = true,
            '>' if in_angle => in_angle = false,
            '{' if !in_angle => in_brace = true,
            '}' if in_brace => in_brace = false,
            _ if !in_angle && !in_brace => no_tags.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&no_tags)
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            let rest = &s[i..];
            if rest.starts_with("&amp;") {
                out.push('&');
                i += 5;
                continue;
            } else if rest.starts_with("&lt;") {
                out.push('<');
                i += 4;
                continue;
            } else if rest.starts_with("&gt;") {
                out.push('>');
                i += 4;
                continue;
            } else if rest.starts_with("&quot;") {
                out.push('"');
                i += 6;
                continue;
            } else if rest.starts_with("&#39;") {
                out.push('\'');
                i += 5;
                continue;
            } else if rest.starts_with("&apos;") {
                out.push('\'');
                i += 6;
                continue;
            } else if rest.starts_with("&nbsp;") {
                out.push(' ');
                i += 6;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parses an SRT or WebVTT timestamp (`HH:MM:SS,mmm`, `HH:MM:SS.mmm`, or `MM:SS.mmm`) into ms.
pub fn parse_timestamp_ms(token: &str) -> Option<u64> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    // Split fractional seconds (`,` or `.`).
    let (hms, frac_str) = match t.find(|c| c == ',' || c == '.') {
        Some(idx) => (&t[..idx], &t[idx + 1..]),
        None => (t, "0"),
    };
    let ms = parse_frac_ms(frac_str)?;

    let mut parts = hms.split(':');
    let p1 = parts.next()?.parse::<u64>().ok()?;
    let p2 = parts.next()?.parse::<u64>().ok()?;
    let (hours, mins, secs) = match parts.next() {
        Some(p3_str) => {
            if parts.next().is_some() {
                return None;
            }
            let p3 = p3_str.parse::<u64>().ok()?;
            (p1, p2, p3)
        }
        None => (0, p1, p2),
    };
    if mins >= 60 || secs >= 60 {
        return None;
    }
    Some(((hours * 3600 + mins * 60 + secs) * 1000) + ms)
}

/// Parses fractional second digits into milliseconds (`"5"` -> 500, `"25"` -> 250, `"042"` -> 42).
fn parse_frac_ms(frac: &str) -> Option<u64> {
    if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let bytes = frac.as_bytes();
    let d0 = (bytes[0] - b'0') as u64;
    let d1 = if bytes.len() > 1 { (bytes[1] - b'0') as u64 } else { 0 };
    let d2 = if bytes.len() > 2 { (bytes[2] - b'0') as u64 } else { 0 };
    Some(d0 * 100 + d1 * 10 + d2)
}

/// Parses a SubRip (`.srt`) subtitle document.
pub fn parse_srt(input: &str) -> SubtitleTrack {
    let cleaned = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let lines: Vec<&str> = cleaned.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut cues = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i].trim();
        if line.is_empty() {
            i += 1;
            continue;
        }
        // Optional numeric cue index line before timing line.
        let timing_idx = if line.contains("-->") {
            i
        } else if i + 1 < lines.len() && lines[i + 1].contains("-->") {
            i + 1
        } else {
            i += 1;
            continue;
        };

        let timing_line = lines[timing_idx];
        let Some((start_ms, end_ms)) = parse_arrow_timing(timing_line) else {
            i = timing_idx + 1;
            continue;
        };

        let mut text_lines = Vec::new();
        let mut j = timing_idx + 1;
        while j < lines.len() && !lines[j].trim().is_empty() {
            text_lines.push(lines[j]);
            j += 1;
        }

        let joined = text_lines.join("\n");
        let text = strip_style_tags(&joined).trim().to_string();
        if !text.is_empty() && end_ms > start_ms {
            cues.push(SubtitleCue {
                start_ms,
                end_ms,
                text,
            });
        }
        i = j + 1;
    }

    SubtitleTrack::from_cues(cues)
}

/// Parses a WebVTT (`.vtt`) subtitle document.
pub fn parse_vtt(input: &str) -> SubtitleTrack {
    let cleaned = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let lines: Vec<&str> = cleaned.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut cues = Vec::new();
    let mut i = 0usize;

    // Skip WEBVTT header line (and optional header metadata until blank line).
    if i < lines.len() && lines[i].trim_start().starts_with("WEBVTT") {
        i += 1;
        while i < lines.len() && !lines[i].trim().is_empty() {
            i += 1;
        }
    }

    while i < lines.len() {
        let line = lines[i].trim();
        if line.is_empty() {
            i += 1;
            continue;
        }
        // Skip NOTE / STYLE / REGION blocks until next blank line.
        if line.starts_with("NOTE") || line.starts_with("STYLE") || line.starts_with("REGION") {
            i += 1;
            while i < lines.len() && !lines[i].trim().is_empty() {
                i += 1;
            }
            continue;
        }

        let timing_idx = if line.contains("-->") {
            i
        } else if i + 1 < lines.len() && lines[i + 1].contains("-->") {
            i + 1
        } else {
            i += 1;
            continue;
        };

        let Some((start_ms, end_ms)) = parse_arrow_timing(lines[timing_idx]) else {
            i = timing_idx + 1;
            continue;
        };

        let mut text_lines = Vec::new();
        let mut j = timing_idx + 1;
        while j < lines.len() && !lines[j].trim().is_empty() {
            text_lines.push(lines[j]);
            j += 1;
        }

        let joined = text_lines.join("\n");
        let text = strip_style_tags(&joined).trim().to_string();
        if !text.is_empty() && end_ms > start_ms {
            cues.push(SubtitleCue {
                start_ms,
                end_ms,
                text,
            });
        }
        i = j + 1;
    }

    SubtitleTrack::from_cues(cues)
}

fn parse_arrow_timing(line: &str) -> Option<(u64, u64)> {
    let (left, right) = line.split_once("-->")?;
    let start_tok = left.split_whitespace().next()?;
    let end_tok = right.split_whitespace().next()?;
    let start_ms = parse_timestamp_ms(start_tok)?;
    let end_ms = parse_timestamp_ms(end_tok)?;
    Some((start_ms, end_ms))
}

/// Parses an ASS/SSA (`.ass` / `.ssa`) subtitle document.
///
/// Locates `[Events]`, inspects the `Format:` column list to find `Start`, `End`, and `Text`
/// (defaulting to standard ASS indices `1, 2, 9` if `Format:` is absent), converts `\N`/`\n`
/// escapes to newlines and `\h` to spaces, and strips `{...}` override blocks.
pub fn parse_ass(input: &str) -> SubtitleTrack {
    let cleaned = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut cues = Vec::new();
    let mut in_events = false;
    let mut start_col: usize = 1;
    let mut end_col: usize = 2;
    let mut text_col: usize = 9;
    let mut total_cols: usize = 10;

    for raw_line in cleaned.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events && !line.starts_with("Dialogue:") {
            continue;
        }
        if let Some(rest) = line.strip_prefix("Format:") {
            let cols: Vec<&str> = rest.split(',').map(|c| c.trim()).collect();
            total_cols = cols.len();
            for (idx, col) in cols.iter().enumerate() {
                if col.eq_ignore_ascii_case("Start") {
                    start_col = idx;
                } else if col.eq_ignore_ascii_case("End") {
                    end_col = idx;
                } else if col.eq_ignore_ascii_case("Text") {
                    text_col = idx;
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Dialogue:") {
            // Split into at most `total_cols` comma-separated fields so commas inside Text stay intact.
            let fields: Vec<&str> = rest.trim_start().splitn(total_cols.max(text_col + 1), ',').collect();
            if fields.len() <= text_col || fields.len() <= start_col || fields.len() <= end_col {
                continue;
            }
            let Some(start_ms) = parse_timestamp_ms(fields[start_col].trim()) else {
                continue;
            };
            let Some(end_ms) = parse_timestamp_ms(fields[end_col].trim()) else {
                continue;
            };
            let raw_text = fields[text_col];
            let expanded = expand_ass_escapes(raw_text);
            let text = strip_style_tags(&expanded).trim().to_string();
            if !text.is_empty() && end_ms > start_ms {
                cues.push(SubtitleCue {
                    start_ms,
                    end_ms,
                    text,
                });
            }
        }
    }

    SubtitleTrack::from_cues(cues)
}

fn expand_ass_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('N') | Some('n') => {
                    chars.next();
                    out.push('\n');
                    continue;
                }
                Some('h') => {
                    chars.next();
                    out.push(' ');
                    continue;
                }
                _ => {}
            }
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_srt_strips_html_and_decodes_entities() {
        let srt = "\u{FEFF}1\r\n00:00:01,500 --> 00:00:04,250\r\n<i>Hello</i> &amp; <b>Welcome</b>\r\nLine &lt;2&gt;\r\n\r\n2\r\n00:00:05,000 --> 00:00:08,000\r\n<font color=\"#ffff00\">Second cue</font>\r\n";
        assert_eq!(detect_format(srt), SubtitleFormat::Srt);
        let track = SubtitleTrack::parse(srt);
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues()[0].start_ms, 1_500);
        assert_eq!(track.cues()[0].end_ms, 4_250);
        assert_eq!(track.cues()[0].text, "Hello & Welcome\nLine <2>");
        assert_eq!(track.cues()[1].text, "Second cue");
    }

    #[test]
    fn parse_vtt_handles_notes_styles_short_timestamps_and_settings() {
        let vtt = "WEBVTT - Sample Track\n\nSTYLE\n::cue { color: white; }\n\nNOTE This is a comment\nacross two lines\n\ncue-1\n00:10.500 --> 00:13.000 align:start position:10%\n<v Narrator><c.yellow>First</c> line</v>\n\n01:02:03.050 --> 01:02:06.100\nSecond line\n";
        assert_eq!(detect_format(vtt), SubtitleFormat::WebVtt);
        let track = SubtitleTrack::parse(vtt);
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues()[0].start_ms, 10_500);
        assert_eq!(track.cues()[0].end_ms, 13_000);
        assert_eq!(track.cues()[0].text, "First line");
        assert_eq!(track.cues()[1].start_ms, 3_723_050);
        assert_eq!(track.cues()[1].end_ms, 3_726_100);
        assert_eq!(track.cues()[1].text, "Second line");
    }

    #[test]
    fn parse_ass_strips_override_blocks_and_preserves_commas() {
        let ass = "[Script Info]\nTitle: Demo\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:02.50,0:00:05.75,Default,,0,0,0,,{\\an8\\i1}Hello, world!{\\i0}\\NSecond\\hline\n";
        assert_eq!(detect_format(ass), SubtitleFormat::Ass);
        let track = SubtitleTrack::parse(ass);
        assert_eq!(track.len(), 1);
        assert_eq!(track.cues()[0].start_ms, 2_500);
        assert_eq!(track.cues()[0].end_ms, 5_750);
        assert_eq!(track.cues()[0].text, "Hello, world!\nSecond line");
    }

    #[test]
    fn binary_search_cue_lookup_with_overlaps() {
        let track = SubtitleTrack::from_cues(alloc::vec![
            SubtitleCue {
                start_ms: 1_000,
                end_ms: 5_000,
                text: "Outer".to_string(),
            },
            SubtitleCue {
                start_ms: 2_000,
                end_ms: 3_000,
                text: "Inner".to_string(),
            },
            SubtitleCue {
                start_ms: 6_000,
                end_ms: 8_000,
                text: "Later".to_string(),
            },
        ]);

        assert!(track.cue_at(999).is_none());
        assert_eq!(track.cue_at(1_000).unwrap().text, "Outer");
        assert_eq!(track.cue_at(2_500).unwrap().text, "Inner");

        // Overlapping lookup at 2500ms returns both Outer and Inner in order.
        let active: Vec<&str> = track
            .active_cues_at(2_500)
            .into_iter()
            .map(|c| c.text.as_str())
            .collect();
        assert_eq!(active, alloc::vec!["Outer", "Inner"]);

        // After Inner ends at 3000ms, Outer is still active at 4000ms.
        assert_eq!(track.cue_at(4_000).unwrap().text, "Outer");
        // Half-open [start, end): at 5000ms Outer has ended.
        assert!(track.cue_at(5_000).is_none());
        assert_eq!(track.next_cue_after(5_000).unwrap().text, "Later");
    }

    #[test]
    fn time_offset_shift_and_fps_drift_resync() {
        let mut track = SubtitleTrack::from_cues(alloc::vec![
            SubtitleCue {
                start_ms: 1_000,
                end_ms: 2_000,
                text: "Intro".to_string(),
            },
            SubtitleCue {
                start_ms: 1_000_000,
                end_ms: 1_002_500,
                text: "Mid".to_string(),
            },
        ]);

        // Negative shift of -1500ms clamps Intro to [0, 500] and shifts Mid to [998500, 1001000].
        track.shift_offset_ms(-1_500);
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues()[0].start_ms, 0);
        assert_eq!(track.cues()[0].end_ms, 500);

        // Shift by -600ms drops Intro completely.
        track.shift_offset_ms(-600);
        assert_eq!(track.len(), 1);
        assert_eq!(track.cues()[0].start_ms, 997_900);

        // Reset to exact 1_000_000 ms for clean FPS resync verification.
        let mut fps_track = SubtitleTrack::from_cues(alloc::vec![SubtitleCue {
            start_ms: 1_000_000,
            end_ms: 1_005_000,
            text: "Sync".to_string(),
        }]);

        // 23.976 (24000/1001) -> 25.0: timestamps shrink by (24000/1001)/25 ≈ 0.95904096
        fps_track.resync_23976_to_25();
        assert_eq!(fps_track.cues()[0].start_ms, 959_041);
        assert_eq!(fps_track.cues()[0].end_ms, 963_836);

        // Round-trip 25.0 -> 23.976 restores original timestamp within <= 1ms rounding.
        fps_track.resync_25_to_23976();
        assert!(fps_track.cues()[0].start_ms.abs_diff(1_000_000) <= 1);
        assert!(fps_track.cues()[0].end_ms.abs_diff(1_005_000) <= 1);
    }
}
