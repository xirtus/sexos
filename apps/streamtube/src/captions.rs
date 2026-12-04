// SPDX-License-Identifier: GPL-3.0-only
//! A bounded SubRip track for the inline player.
use alloc::{string::String, vec::Vec};

const MAX_TRACK_BYTES: usize = 2 * 1024 * 1024;
const MAX_CUES: usize = 16_384;
const MAX_CUE_BYTES: usize = 1024;

pub struct Captions {
    cues: Vec<Cue>,
}

struct Cue {
    start: u64,
    end: u64,
    latest_end: u64,
    text: String,
}

impl Captions {
    /// Parses a UTF-8 SRT track. Malformed blocks are skipped.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_TRACK_BYTES {
            return None;
        }
        let text = core::str::from_utf8(bytes)
            .ok()?
            .trim_start_matches('\u{feff}');
        let mut cues = Vec::new();
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            let Some((start, end)) = timing(line) else {
                continue;
            };
            let mut body = String::new();
            for line in lines
                .by_ref()
                .map(str::trim)
                .take_while(|line| !line.is_empty())
            {
                if body.len().saturating_add(line.len()) >= MAX_CUE_BYTES {
                    continue;
                }
                let previous = body.len();
                if previous != 0 {
                    body.push('\n');
                }
                append_line(&mut body, line);
                if body[previous..].trim().is_empty() {
                    body.truncate(previous);
                }
            }
            if !body.is_empty() {
                cues.push(Cue {
                    start,
                    end,
                    latest_end: 0,
                    text: body,
                });
                if cues.len() == MAX_CUES {
                    break;
                }
            }
        }
        if cues.is_empty() {
            return None;
        }
        cues.sort_by_key(|cue| cue.start);
        let mut latest_end = 0;
        for cue in &mut cues {
            latest_end = latest_end.max(cue.end);
            cue.latest_end = latest_end;
        }
        Some(Self { cues })
    }

    /// Returns the most recently started cue that still covers this position.
    pub fn active(&self, ms: u64) -> Option<&str> {
        let count = self.cues.partition_point(|cue| cue.start <= ms);
        self.cues[..count]
            .iter()
            .rev()
            .take_while(|cue| cue.latest_end > ms)
            .find(|cue| cue.end > ms)
            .map(|cue| cue.text.as_str())
    }
}

fn timing(line: &str) -> Option<(u64, u64)> {
    let (start, end) = line.split_once("-->")?;
    let start = timestamp(start.trim())?;
    let end = timestamp(end.split_ascii_whitespace().next()?)?;
    (start < end).then_some((start, end))
}

fn timestamp(text: &str) -> Option<u64> {
    let (clock, frac) = text.split_once([',', '.'])?;
    let (hours, remainder) = clock.split_once(':')?;
    let (minutes, seconds) = remainder.split_once(':')?;
    if hours.is_empty() || hours.len() > 6 || minutes.len() != 2 || seconds.len() != 2 {
        return None;
    }
    if frac.len() != 3 {
        return None;
    }
    let hours = decimal(hours)?;
    let minutes = decimal(minutes)?;
    let seconds = decimal(seconds)?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    Some((hours * 3600 + minutes * 60 + seconds) * 1000 + decimal(frac)?)
}

fn decimal(text: &str) -> Option<u64> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())?
}

fn append_line(out: &mut String, mut line: &str) {
    while let Some(ch) = line.chars().next() {
        line = &line[ch.len_utf8()..];
        if ch == '<' {
            if let Some((tag, rest)) = line.split_once('>') {
                let name = tag.trim_start_matches('/').split_ascii_whitespace().next();
                if matches!(name, Some("b" | "i" | "u" | "s" | "font")) {
                    line = rest;
                    continue;
                }
            }
        }
        if ch == '&' {
            if let Some((entity, rest)) = line.split_once(';') {
                if let Some(decoded) = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                } {
                    out.push(decoded);
                    line = rest;
                    continue;
                }
            }
        }
        if !ch.is_control() {
            out.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_bom_crlf_and_formatting() {
        let track = Captions::parse(b"\xef\xbb\xbf1\r\n00:00:01,001 --> 00:00:02,500 X1:10\r\nHi <i>there</i>\r\n2 &lt; 3\r\n\r\n").unwrap();
        assert_eq!(track.active(1000), None);
        assert_eq!(track.active(1001), Some("Hi there\n2 < 3"));
        assert_eq!(track.active(2499), Some("Hi there\n2 < 3"));
        assert_eq!(track.active(2500), None);
    }

    #[test]
    fn sorts_and_restores_long_cue_after_overlap() {
        let track = Captions::parse(
            b"00:00:02.000 --> 00:00:03.000\nshort\n\n00:00:01,000 --> 00:00:04,000\nlong",
        )
        .unwrap();
        assert_eq!(track.active(1999), Some("long"));
        assert_eq!(track.active(2000), Some("short"));
        assert_eq!(track.active(3000), Some("long"));
        assert_eq!(track.active(4000), None);
    }

    #[test]
    fn rejects_invalid_tracks_and_skips_bad_blocks() {
        assert!(Captions::parse(&[0xff]).is_none());
        assert!(Captions::parse(&alloc::vec![0; MAX_TRACK_BYTES + 1]).is_none());
        let track = Captions::parse(
            b"999999999999999:99:99,999 --> 00:01:02,000\nbad\n\n00:00:01,300 --> 00:00:01,400\nvalid",
        ).unwrap();
        assert_eq!(track.active(1350), Some("valid"));
    }
}
