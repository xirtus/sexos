// SPDX-License-Identifier: GPL-3.0-only
//! Compact `#![no_std]` JSONL diary codec and human-readable formatter for
//! Tatami's Collar Diary viewer.
//!
//! Encodes `sex_collar::DiaryRecord` values as single-line JSON objects
//! (`{"at":...,"effect":"...","right":"...","target":"...","run":...,"until":...,"actor":"..."}`)
//! and parses them back losslessly without external JSON crate dependencies.

use alloc::{string::String, vec::Vec};
use core::str::FromStr;
use sex_collar::{DiaryRecord, Effect, Right};

/// Error returned when decoding a JSONL Collar diary line fails.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiaryCodecError {
    MalformedJson,
    InvalidEscape,
    UnexpectedToken,
    MissingField(&'static str),
    InvalidNumber(&'static str),
    InvalidEffect,
    InvalidRight,
    EmptyField(&'static str),
}

fn push_json_escaped(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let code = c as u32;
                out.push_str("\\u00");
                let hi = (code >> 4) & 0xF;
                let lo = code & 0xF;
                out.push(hex_digit(hi as u8));
                out.push(hex_digit(lo as u8));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[inline]
fn hex_digit(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'a' + (n - 10)) as char,
        _ => '0',
    }
}

/// Encode a single `DiaryRecord` into a compact JSONL line (no trailing newline).
pub fn encode_jsonl(record: &DiaryRecord) -> String {
    let mut out = String::with_capacity(128);
    out.push_str("{\"at\":");
    out.push_str(&alloc::format!("{}", record.at));
    out.push_str(",\"effect\":");
    push_json_escaped(&mut out, record.effect.as_str());
    out.push_str(",\"right\":");
    push_json_escaped(&mut out, record.right.as_str());
    out.push_str(",\"target\":");
    push_json_escaped(&mut out, &record.target);
    out.push_str(",\"run\":");
    out.push_str(&alloc::format!("{}", record.run));
    out.push_str(",\"until\":");
    out.push_str(&alloc::format!("{}", record.expires_at));
    out.push_str(",\"actor\":");
    push_json_escaped(&mut out, &record.actor);
    out.push('}');
    out
}

/// Encode a slice of `DiaryRecord`s as newline-delimited JSONL text.
pub fn encode_jsonl_batch(records: &[DiaryRecord]) -> String {
    let mut out = String::new();
    for (idx, r) in records.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&encode_jsonl(r));
    }
    out
}

/// Render a human-readable single-line audit summary for Tatami's Collar Diary viewer.
pub fn format_human_line(record: &DiaryRecord) -> String {
    let verdict = match record.effect {
        Effect::Permit => "PERMIT",
        Effect::Deny => "DENY",
    };
    alloc::format!(
        "[t={}] {} {} on {} (run {}, until {}) by {}",
        record.at,
        verdict,
        record.right.label(),
        record.target,
        record.run,
        record.expires_at,
        record.actor
    )
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), DiaryCodecError> {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(DiaryCodecError::UnexpectedToken)
        }
    }

    fn parse_string(&mut self) -> Result<String, DiaryCodecError> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(DiaryCodecError::InvalidEscape);
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err(DiaryCodecError::InvalidEscape);
                            }
                            let hex = core::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| DiaryCodecError::InvalidEscape)?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| DiaryCodecError::InvalidEscape)?;
                            let ch =
                                char::from_u32(code).ok_or(DiaryCodecError::InvalidEscape)?;
                            self.pos += 4;
                            out.push(ch);
                        }
                        _ => return Err(DiaryCodecError::InvalidEscape),
                    }
                }
                c if c < 0x20 => return Err(DiaryCodecError::MalformedJson),
                _ => {
                    // Decode UTF-8 scalar starting at `self.pos - 1`.
                    let start = self.pos - 1;
                    let rest = core::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| DiaryCodecError::MalformedJson)?;
                    let ch = rest.chars().next().ok_or(DiaryCodecError::MalformedJson)?;
                    self.pos = start + ch.len_utf8();
                    out.push(ch);
                }
            }
        }
        Err(DiaryCodecError::MalformedJson)
    }

    fn parse_u64(&mut self, field: &'static str) -> Result<u64, DiaryCodecError> {
        self.skip_ws();
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(DiaryCodecError::InvalidNumber(field));
        }
        let s = core::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| DiaryCodecError::InvalidNumber(field))?;
        s.parse::<u64>()
            .map_err(|_| DiaryCodecError::InvalidNumber(field))
    }

    fn skip_unknown_value(&mut self) -> Result<(), DiaryCodecError> {
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'0'..=b'9') => {
                let _ = self.parse_u64("unknown")?;
                Ok(())
            }
            _ => Err(DiaryCodecError::MalformedJson),
        }
    }
}

/// Decode a single JSONL line back into a `sex_collar::DiaryRecord`.
pub fn decode_jsonl(line: &str) -> Result<DiaryRecord, DiaryCodecError> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err(DiaryCodecError::MalformedJson);
    }
    let mut cur = Cursor::new(trimmed);
    cur.expect_byte(b'{')?;

    let mut at: Option<u64> = None;
    let mut effect: Option<Effect> = None;
    let mut right: Option<Right> = None;
    let mut target: Option<String> = None;
    let mut run: Option<u64> = None;
    let mut expires_at: Option<u64> = None;
    let mut actor: Option<String> = None;

    let mut first = true;
    loop {
        match cur.peek() {
            Some(b'}') => {
                cur.pos += 1;
                break;
            }
            Some(b',') if !first => {
                cur.pos += 1;
            }
            Some(b'"') if first => {}
            _ => return Err(DiaryCodecError::MalformedJson),
        }
        first = false;

        let key = cur.parse_string()?;
        cur.expect_byte(b':')?;
        match key.as_str() {
            "at" => at = Some(cur.parse_u64("at")?),
            "effect" => {
                let s = cur.parse_string()?;
                effect = Some(match s.as_str() {
                    "permit" => Effect::Permit,
                    "deny" => Effect::Deny,
                    _ => return Err(DiaryCodecError::InvalidEffect),
                });
            }
            "right" => {
                let s = cur.parse_string()?;
                right = Some(Right::from_str(&s).map_err(|_| DiaryCodecError::InvalidRight)?);
            }
            "target" => target = Some(cur.parse_string()?),
            "run" => run = Some(cur.parse_u64("run")?),
            "until" => expires_at = Some(cur.parse_u64("until")?),
            "actor" => actor = Some(cur.parse_string()?),
            _ => cur.skip_unknown_value()?,
        }
    }

    cur.skip_ws();
    if cur.pos != cur.bytes.len() {
        return Err(DiaryCodecError::UnexpectedToken);
    }

    let target = target.ok_or(DiaryCodecError::MissingField("target"))?;
    if target.is_empty() {
        return Err(DiaryCodecError::EmptyField("target"));
    }
    let actor = actor.ok_or(DiaryCodecError::MissingField("actor"))?;
    if actor.is_empty() {
        return Err(DiaryCodecError::EmptyField("actor"));
    }

    Ok(DiaryRecord {
        at: at.ok_or(DiaryCodecError::MissingField("at"))?,
        effect: effect.ok_or(DiaryCodecError::MissingField("effect"))?,
        right: right.ok_or(DiaryCodecError::MissingField("right"))?,
        target,
        run: run.ok_or(DiaryCodecError::MissingField("run"))?,
        expires_at: expires_at.ok_or(DiaryCodecError::MissingField("until"))?,
        actor,
    })
}

/// Decode newline-delimited JSONL diary text, ignoring blank lines.
pub fn decode_jsonl_batch(text: &str) -> Result<Vec<DiaryRecord>, (usize, DiaryCodecError)> {
    let mut out = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let rec = decode_jsonl(line).map_err(|e| (idx + 1, e))?;
        out.push(rec);
    }
    Ok(out)
}
