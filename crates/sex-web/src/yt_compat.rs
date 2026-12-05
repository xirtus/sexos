// SPDX-License-Identifier: GPL-3.0-only
//! YouTube & modern SPA compatibility engine (`#![no_std]` + `alloc`).
//!
//! Extracts player metadata from heavy JS video sites (such as YouTube) without
//! executing their page scripts:
//!
//! - [`extract_yt_player_metadata`] locates and parses `ytInitialPlayerResponse`
//!   directly from raw HTML using a zero-panic `#![no_std]` JSON parser, extracting
//!   video metadata, adaptive and muxed stream formats, chapters, and caption tracks.
//! - [`SiteCompatRules`] provides declarative per-host compatibility rules: clean
//!   `User-Agent` negotiation, consent-wall bypass hints, SPA `pushState` URL routing,
//!   tracking query-parameter stripping, and direct Qupid native media-handoff
//!   detection.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

/// Maximum JSON nesting depth allowed while scanning untrusted HTML/JSON.
const MAX_JSON_DEPTH: usize = 64;

/// Extracted YouTube player metadata from `ytInitialPlayerResponse`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtVideoInfo {
    pub video_id: String,
    pub title: String,
    pub author: String,
    pub duration_secs: u64,
    pub is_live: bool,
    pub formats: Vec<YtFormat>,
    pub chapters: Vec<YtChapter>,
    pub captions: Vec<YtCaptionTrack>,
}

impl YtVideoInfo {
    /// Iterates over all video-carrying formats (both adaptive and muxed).
    pub fn video_formats(&self) -> impl Iterator<Item = &YtFormat> {
        self.formats.iter().filter(|f| f.is_video())
    }

    /// Iterates over all audio-only formats.
    pub fn audio_formats(&self) -> impl Iterator<Item = &YtFormat> {
        self.formats.iter().filter(|f| f.is_audio())
    }

    /// Picks the highest-resolution (then highest-bitrate) video format whose
    /// height does not exceed `max_height`. Prefers adaptive streams when tied.
    pub fn best_video_format(&self, max_height: u32) -> Option<&YtFormat> {
        self.video_formats()
            .filter(|f| f.height.unwrap_or(0) <= max_height)
            .max_by_key(|f| (f.height.unwrap_or(0), f.is_adaptive as u8, f.bitrate))
    }

    /// Picks the highest-bitrate audio-only format.
    pub fn best_audio_format(&self) -> Option<&YtFormat> {
        self.audio_formats().max_by_key(|f| f.bitrate)
    }

    /// Looks up a caption track by ISO language code (case-insensitive, e.g. `"en"`).
    /// Prefers human-authored captions over auto-generated (`asr`) tracks.
    pub fn caption_for_lang(&self, lang_code: &str) -> Option<&YtCaptionTrack> {
        let mut fallback: Option<&YtCaptionTrack> = None;
        for track in &self.captions {
            if track.language_code.eq_ignore_ascii_case(lang_code) {
                if !track.is_auto_generated {
                    return Some(track);
                }
                if fallback.is_none() {
                    fallback = Some(track);
                }
            }
        }
        fallback
    }
}

/// A single media stream descriptor from `streamingData.formats` or `adaptiveFormats`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtFormat {
    pub itag: u32,
    pub mime_type: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bitrate: u32,
    pub fps: Option<u32>,
    pub content_length: Option<u64>,
    pub url: String,
    pub is_adaptive: bool,
}

impl YtFormat {
    /// Returns `true` if this format carries video frames.
    pub fn is_video(&self) -> bool {
        starts_with_ignore_ascii_case(&self.mime_type, "video/")
            || (self.width.is_some() && self.height.is_some())
    }

    /// Returns `true` if this format is an audio-only stream.
    pub fn is_audio(&self) -> bool {
        starts_with_ignore_ascii_case(&self.mime_type, "audio/")
    }

    /// Extracts the `codecs="..."` parameter from `mime_type`, if present.
    pub fn codecs(&self) -> Option<&str> {
        for part in self.mime_type.split(';').skip(1) {
            let trimmed = part.trim();
            if let Some(rest) = strip_prefix_ignore_ascii_case(trimmed, "codecs=") {
                return Some(rest.trim().trim_matches('"'));
            }
        }
        None
    }
}

/// A video chapter marker with its start timestamp in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtChapter {
    pub title: String,
    pub start_ms: u64,
}

/// A subtitle / closed-caption track descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YtCaptionTrack {
    pub language_code: String,
    pub name: String,
    pub base_url: String,
    pub is_auto_generated: bool,
}

/// Extracts [`YtVideoInfo`] from a YouTube watch page's HTML (or raw
/// `ytInitialPlayerResponse` JSON payload) without executing JavaScript.
///
/// Recognizes `var ytInitialPlayerResponse = {...}`,
/// `window["ytInitialPlayerResponse"] = {...}`, `ytInitialPlayerResponse = {...}`,
/// and direct JSON objects containing `videoDetails`.
pub fn extract_yt_player_metadata(html: &str) -> Option<YtVideoInfo> {
    let json_slice = locate_player_response_json(html)?;
    let root = parse_json(json_slice)?;
    let obj = root.as_object()?;

    let details = obj.get("videoDetails").and_then(JsonValue::as_object);
    let video_id = details
        .and_then(|d| d.get("videoId"))
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let title = details
        .and_then(|d| d.get("title"))
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let author = details
        .and_then(|d| d.get("author"))
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let duration_secs = details
        .and_then(|d| d.get("lengthSeconds"))
        .and_then(JsonValue::as_u64_flexible)
        .unwrap_or(0);
    let is_live = details
        .and_then(|d| d.get("isLiveContent"))
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);

    if video_id.is_empty() && title.is_empty() {
        return None;
    }

    let mut formats = Vec::new();
    if let Some(streaming) = obj.get("streamingData").and_then(JsonValue::as_object) {
        if let Some(arr) = streaming.get("formats").and_then(JsonValue::as_array) {
            for item in arr {
                if let Some(fmt) = parse_yt_format(item, false) {
                    formats.push(fmt);
                }
            }
        }
        if let Some(arr) = streaming
            .get("adaptiveFormats")
            .and_then(JsonValue::as_array)
        {
            for item in arr {
                if let Some(fmt) = parse_yt_format(item, true) {
                    formats.push(fmt);
                }
            }
        }
    }

    let captions = extract_captions(obj);
    let mut chapters = extract_structured_chapters(obj);
    if chapters.is_empty() {
        if let Some(desc) = details
            .and_then(|d| d.get("shortDescription"))
            .and_then(JsonValue::as_str)
        {
            chapters = parse_description_chapters(desc);
        }
    }

    Some(YtVideoInfo {
        video_id,
        title,
        author,
        duration_secs,
        is_live,
        formats,
        chapters,
        captions,
    })
}

fn parse_yt_format(val: &JsonValue, is_adaptive: bool) -> Option<YtFormat> {
    let obj = val.as_object()?;
    let itag = obj.get("itag").and_then(JsonValue::as_u64_flexible)? as u32;
    let mime_type = obj
        .get("mimeType")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    let url = obj
        .get("url")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();
    if url.is_empty() {
        return None;
    }
    let width = obj
        .get("width")
        .and_then(JsonValue::as_u64_flexible)
        .map(|v| v as u32);
    let height = obj
        .get("height")
        .and_then(JsonValue::as_u64_flexible)
        .map(|v| v as u32);
    let bitrate = obj
        .get("bitrate")
        .or_else(|| obj.get("averageBitrate"))
        .and_then(JsonValue::as_u64_flexible)
        .unwrap_or(0) as u32;
    let fps = obj
        .get("fps")
        .and_then(JsonValue::as_u64_flexible)
        .map(|v| v as u32);
    let content_length = obj
        .get("contentLength")
        .and_then(JsonValue::as_u64_flexible);

    Some(YtFormat {
        itag,
        mime_type,
        width,
        height,
        bitrate,
        fps,
        content_length,
        url,
        is_adaptive,
    })
}

fn extract_captions(root: &JsonObject) -> Vec<YtCaptionTrack> {
    let mut tracks = Vec::new();
    let Some(list) = root
        .get("captions")
        .and_then(JsonValue::as_object)
        .and_then(|c| c.get("playerCaptionsTracklistRenderer"))
        .and_then(JsonValue::as_object)
        .and_then(|r| r.get("captionTracks"))
        .and_then(JsonValue::as_array)
    else {
        return tracks;
    };

    for item in list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(base_url) = obj.get("baseUrl").and_then(JsonValue::as_str) else {
            continue;
        };
        if base_url.is_empty() {
            continue;
        }
        let language_code = obj
            .get("languageCode")
            .and_then(JsonValue::as_str)
            .unwrap_or("und")
            .to_string();
        let name = obj
            .get("name")
            .and_then(extract_yt_text)
            .unwrap_or_else(|| language_code.clone());
        let is_auto_generated = obj
            .get("kind")
            .and_then(JsonValue::as_str)
            .is_some_and(|k| k.eq_ignore_ascii_case("asr"));

        tracks.push(YtCaptionTrack {
            language_code,
            name,
            base_url: base_url.to_string(),
            is_auto_generated,
        });
    }
    tracks
}

fn extract_structured_chapters(root: &JsonObject) -> Vec<YtChapter> {
    let mut chapters = Vec::new();
    // Support both direct `chapters` arrays (e.g. player response extensions)
    // and nested `chapterRenderer` items.
    if let Some(arr) = root.get("chapters").and_then(JsonValue::as_array) {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let renderer = obj
                .get("chapterRenderer")
                .and_then(JsonValue::as_object)
                .unwrap_or(obj);
            let Some(start_ms) = renderer
                .get("timeRangeStartMillis")
                .or_else(|| renderer.get("startMs"))
                .and_then(JsonValue::as_u64_flexible)
            else {
                continue;
            };
            let Some(title) = renderer.get("title").and_then(extract_yt_text) else {
                continue;
            };
            if !title.is_empty() {
                chapters.push(YtChapter { title, start_ms });
            }
        }
    }
    chapters.sort_by_key(|c| c.start_ms);
    chapters.dedup_by_key(|c| c.start_ms);
    chapters
}

/// Extracts YouTube-style `"simpleText"` or `"runs": [{"text": ...}]` labels.
fn extract_yt_text(val: &JsonValue) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_string());
    }
    let obj = val.as_object()?;
    if let Some(simple) = obj.get("simpleText").and_then(JsonValue::as_str) {
        return Some(simple.to_string());
    }
    if let Some(runs) = obj.get("runs").and_then(JsonValue::as_array) {
        let mut out = String::new();
        for run in runs {
            if let Some(text) = run
                .as_object()
                .and_then(|o| o.get("text"))
                .and_then(JsonValue::as_str)
            {
                out.push_str(text);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Parses chapter timestamps from a video's `shortDescription`
/// (e.g. `"0:00 Intro\n2:15 Architecture\n1:02:30 Q&A"`).
pub fn parse_description_chapters(description: &str) -> Vec<YtChapter> {
    let mut chapters = Vec::new();
    for raw_line in description.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((start_ms, rest)) = parse_leading_timestamp(line) {
            let title = rest
                .trim_start_matches(|c: char| {
                    c.is_whitespace() || c == '-' || c == '–' || c == '—' || c == ':' || c == '|'
                })
                .trim();
            if !title.is_empty() {
                chapters.push(YtChapter {
                    title: title.to_string(),
                    start_ms,
                });
            }
        }
    }
    chapters.sort_by_key(|c| c.start_ms);
    chapters.dedup_by_key(|c| c.start_ms);
    chapters
}

/// Parses a leading `M:SS`, `MM:SS`, or `H:MM:SS` timestamp, returning `(ms, remainder)`.
fn parse_leading_timestamp(line: &str) -> Option<(u64, &str)> {
    // Allow optional leading '[' or '(' around timestamp, e.g. "(01:23) Intro".
    let (inner, closing) = if let Some(s) = line.strip_prefix('[') {
        (s, Some(']'))
    } else if let Some(s) = line.strip_prefix('(') {
        (s, Some(')'))
    } else {
        (line, None)
    };

    let bytes = inner.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() && (bytes[idx].is_ascii_digit() || bytes[idx] == b':') {
        idx += 1;
    }
    // Trim any trailing ':' (e.g. "05:45: Benchmarks") so it remains part of the separator.
    while idx > 0 && bytes[idx - 1] == b':' {
        idx -= 1;
    }
    if idx == 0 {
        return None;
    }
    let token = &inner[..idx];
    let mut rest = &inner[idx..];
    if let Some(close) = closing {
        rest = rest.strip_prefix(close)?;
    } else if !rest.is_empty()
        && !rest.starts_with(char::is_whitespace)
        && !rest.starts_with('-')
        && !rest.starts_with(':')
    {
        return None;
    }

    let mut parts = [0u64; 3];
    let mut count = 0usize;
    for seg in token.split(':') {
        if seg.is_empty() || count >= 3 {
            return None;
        }
        // Seconds and minutes (after first component) must be 2 digits.
        if count > 0 && seg.len() != 2 {
            return None;
        }
        let val = seg.parse::<u64>().ok()?;
        parts[count] = val;
        count += 1;
    }

    let secs = match count {
        2 => {
            if parts[1] >= 60 {
                return None;
            }
            parts[0].checked_mul(60)?.checked_add(parts[1])?
        }
        3 => {
            if parts[1] >= 60 || parts[2] >= 60 {
                return None;
            }
            parts[0]
                .checked_mul(3600)?
                .checked_add(parts[1].checked_mul(60)?)?
                .checked_add(parts[2])?
        }
        _ => return None,
    };
    Some((secs.checked_mul(1000)?, rest))
}

/// Locates the balanced `{ ... }` JSON slice for `ytInitialPlayerResponse` inside `html`.
fn locate_player_response_json(html: &str) -> Option<&str> {
    let trimmed = html.trim();
    if trimmed.starts_with('{') {
        return slice_balanced_object(trimmed, 0);
    }

    let mut search_from = 0usize;
    const NEEDLE: &str = "ytInitialPlayerResponse";
    while let Some(rel) = html[search_from..].find(NEEDLE) {
        let after = search_from + rel + NEEDLE.len();
        let tail = &html[after..];
        // Skip optional `"]` or `']`, whitespace, and `=`.
        let mut cursor = 0usize;
        let bytes = tail.as_bytes();
        while cursor < bytes.len()
            && matches!(
                bytes[cursor],
                b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b']'
            )
        {
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor] == b'=' {
            cursor += 1;
            while cursor < bytes.len()
                && matches!(bytes[cursor], b' ' | b'\t' | b'\r' | b'\n')
            {
                cursor += 1;
            }
            if cursor < bytes.len() && bytes[cursor] == b'{' {
                if let Some(obj_slice) = slice_balanced_object(html, after + cursor) {
                    return Some(obj_slice);
                }
            }
        }
        search_from = after;
    }
    None
}

/// Slices a balanced `{ ... }` JSON object starting at `start` in `src`,
/// properly skipping string literals and escaped characters.
fn slice_balanced_object(src: &str, start: usize) -> Option<&str> {
    let bytes = src.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'{' => {
                    depth += 1;
                    if depth > MAX_JSON_DEPTH {
                        return None;
                    }
                }
                b'}' => {
                    depth = depth.checked_sub(1)?;
                    if depth == 0 {
                        return Some(&src[start..=i]);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Minimal `#![no_std]` + `alloc` JSON parser (zero external dependencies)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(JsonObject),
}

#[derive(Clone, Debug)]
struct JsonObject {
    entries: Vec<(String, JsonValue)>,
}

impl JsonObject {
    fn get(&self, key: &str) -> Option<&JsonValue> {
        self.entries
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }
}

impl JsonValue {
    fn as_object(&self) -> Option<&JsonObject> {
        match self {
            JsonValue::Object(o) => Some(o),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            JsonValue::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Parses either a JSON integer or a quoted decimal string (YouTube encodes
    /// `lengthSeconds`, `contentLength`, and `timeRangeStartMillis` as strings).
    fn as_u64_flexible(&self) -> Option<u64> {
        match self {
            JsonValue::Uint(v) => Some(*v),
            JsonValue::Int(v) if *v >= 0 => Some(*v as u64),
            JsonValue::Float(v) if *v >= 0.0 => Some(*v as u64),
            JsonValue::Str(s) => s.trim().parse::<u64>().ok(),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

fn parse_json(input: &str) -> Option<JsonValue> {
    let mut p = JsonParser {
        src: input.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let val = p.parse_value()?;
    p.skip_ws();
    if p.pos == p.src.len() {
        Some(val)
    } else {
        None
    }
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.src.len() {
            match self.src[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Option<JsonValue> {
        self.skip_ws();
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonValue::Str),
            b't' => self.consume_literal(b"true").map(|()| JsonValue::Bool(true)),
            b'f' => self
                .consume_literal(b"false")
                .map(|()| JsonValue::Bool(false)),
            b'n' => self.consume_literal(b"null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> Option<()> {
        if self.src[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Some(())
        } else {
            None
        }
    }

    fn parse_object(&mut self) -> Option<JsonValue> {
        if self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonValue::Object(JsonObject { entries }));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(JsonValue::Object(JsonObject { entries }));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self) -> Option<JsonValue> {
        if self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.src.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            // High surrogate: expect `\uXXXX` low surrogate.
                            if self.src.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&low) {
                                    let combined = 0x10000
                                        + (((code as u32 - 0xD800) << 10)
                                            | (low as u32 - 0xDC00));
                                    out.push(char::from_u32(combined).unwrap_or('\u{FFFD}'));
                                } else {
                                    out.push('\u{FFFD}');
                                }
                            } else {
                                out.push('\u{FFFD}');
                            }
                        } else {
                            out.push(char::from_u32(code as u32).unwrap_or('\u{FFFD}'));
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                // Decode valid UTF-8 chunk directly.
                let start = self.pos;
                while self.pos < self.src.len()
                    && self.src[self.pos] >= 0x20
                    && self.src[self.pos] != b'"'
                    && self.src[self.pos] != b'\\'
                {
                    self.pos += 1;
                }
                let s = core::str::from_utf8(&self.src[start..self.pos]).ok()?;
                out.push_str(s);
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.src.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        let s = core::str::from_utf8(slice).ok()?;
        u16::from_str_radix(s, 16).ok()
    }

    fn parse_number(&mut self) -> Option<JsonValue> {
        let start = self.pos;
        let negative = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
            return None;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return None;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let token = core::str::from_utf8(&self.src[start..self.pos]).ok()?;
        if is_float {
            token.parse::<f64>().ok().map(JsonValue::Float)
        } else if negative {
            token.parse::<i64>().ok().map(JsonValue::Int)
        } else {
            token.parse::<u64>().ok().map(JsonValue::Uint)
        }
    }
}

// ---------------------------------------------------------------------------
// Declarative Per-Host Site Compatibility Rules
// ---------------------------------------------------------------------------

/// Negotiated `User-Agent` profile for a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserAgentProfile {
    /// Native Kaleidoscope desktop UA.
    Default,
    /// Modern desktop Chromium-compatible UA for strict SPA/video gates.
    DesktopCompat,
    /// Lightweight mobile UA for reduced JS bundle payloads.
    MobileLite,
    /// Direct media-player UA for adaptive manifest extraction.
    MediaPlayer,
}

impl UserAgentProfile {
    /// Returns the HTTP `User-Agent` header value for this profile.
    pub const fn header_value(self) -> &'static str {
        match self {
            UserAgentProfile::Default => "Mozilla/5.0 (X11; SexOS x86_64) Kaleidoscope/1.0",
            UserAgentProfile::DesktopCompat => {
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            }
            UserAgentProfile::MobileLite => {
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36"
            }
            UserAgentProfile::MediaPlayer => "Kaleidoscope-Qupid-MSE/1.0",
        }
    }
}

/// How client-side SPA History API transitions (`pushState`/`replaceState`) are handled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaRoutingMode {
    /// Full document fetch on navigation.
    Standard,
    /// Intercept `pushState` URL changes and re-run native metadata/media extraction.
    PushStateNative,
}

/// Target pipeline for playable media detected on a matched host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaHandoffTarget {
    /// Render inside the page layout.
    Inline,
    /// Hand off direct adaptive streams to Qupid's native media engine.
    QupidNative,
}

/// Declarative hint for bypassing cookie/consent interstitial walls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentBypassHint {
    pub cookie_name: String,
    pub cookie_value: String,
    pub dismiss_selector: Option<String>,
}

/// Declarative per-host compatibility rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteCompatRule {
    /// Host pattern such as `"youtube.com"`, `"*.youtube.com"`, or `"youtu.be"`.
    pub host_pattern: String,
    pub user_agent: UserAgentProfile,
    pub consent_bypass: Option<ConsentBypassHint>,
    pub spa_routing: SpaRoutingMode,
    pub media_handoff: MediaHandoffTarget,
    /// When `true`, skip executing heavy page bundles in favor of native extractors.
    pub skip_heavy_scripts: bool,
    /// Tracking query parameters to strip during URL normalization.
    pub strip_query_params: Vec<String>,
}

/// Result of resolving a URL against [`SiteCompatRules`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedSiteCompat {
    pub matched_pattern: String,
    pub user_agent_header: &'static str,
    pub consent_bypass: Option<ConsentBypassHint>,
    pub spa_routing: SpaRoutingMode,
    pub media_handoff: MediaHandoffTarget,
    pub skip_heavy_scripts: bool,
    pub rewritten_url: String,
    /// `true` when the resolved URL is a concrete playable media route suitable
    /// for immediate handoff to Qupid.
    pub qupid_handoff_ready: bool,
}

/// Registry of declarative per-host compatibility rules.
#[derive(Clone, Debug, Default)]
pub struct SiteCompatRules {
    rules: Vec<SiteCompatRule>,
}

impl SiteCompatRules {
    /// Creates an empty rule set.
    pub fn new() -> Self {
        Self { rules: Vec::new() }
    }

    /// Creates a rule set pre-populated with built-in rules for YouTube,
    /// YouTube Music, short links (`youtu.be`), Vimeo, Twitch, and modern SPAs.
    pub fn with_defaults() -> Self {
        let yt_consent = ConsentBypassHint {
            cookie_name: String::from("SOCS"),
            cookie_value: String::from("CAI"),
            dismiss_selector: Some(String::from("button[aria-label*='Reject all']")),
        };
        let yt_strip = vec![
            String::from("si"),
            String::from("pp"),
            String::from("feature"),
            String::from("utm_source"),
            String::from("utm_medium"),
        ];

        Self {
            rules: vec![
                SiteCompatRule {
                    host_pattern: String::from("youtu.be"),
                    user_agent: UserAgentProfile::DesktopCompat,
                    consent_bypass: Some(yt_consent.clone()),
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: yt_strip.clone(),
                },
                SiteCompatRule {
                    host_pattern: String::from("music.youtube.com"),
                    user_agent: UserAgentProfile::DesktopCompat,
                    consent_bypass: Some(yt_consent.clone()),
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: yt_strip.clone(),
                },
                SiteCompatRule {
                    host_pattern: String::from("m.youtube.com"),
                    user_agent: UserAgentProfile::MobileLite,
                    consent_bypass: Some(yt_consent.clone()),
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: yt_strip.clone(),
                },
                SiteCompatRule {
                    host_pattern: String::from("*.youtube.com"),
                    user_agent: UserAgentProfile::DesktopCompat,
                    consent_bypass: Some(yt_consent),
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: yt_strip,
                },
                SiteCompatRule {
                    host_pattern: String::from("*.vimeo.com"),
                    user_agent: UserAgentProfile::DesktopCompat,
                    consent_bypass: None,
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: vec![String::from("h")],
                },
                SiteCompatRule {
                    host_pattern: String::from("*.twitch.tv"),
                    user_agent: UserAgentProfile::DesktopCompat,
                    consent_bypass: None,
                    spa_routing: SpaRoutingMode::PushStateNative,
                    media_handoff: MediaHandoffTarget::QupidNative,
                    skip_heavy_scripts: true,
                    strip_query_params: vec![String::from("tt_content"), String::from("tt_medium")],
                },
            ],
        }
    }

    /// Adds a custom compatibility rule (checked after earlier rules unless matched more specifically).
    pub fn add_rule(&mut self, rule: SiteCompatRule) {
        self.rules.push(rule);
    }

    /// Returns all registered rules.
    pub fn rules(&self) -> &[SiteCompatRule] {
        &self.rules
    }

    /// Matches a hostname (case-insensitive) against registered rules.
    ///
    /// Exact matches take precedence over wildcard (`*.example.com`) matches.
    pub fn match_host(&self, host: &str) -> Option<&SiteCompatRule> {
        let clean_host = host.trim().trim_end_matches('.');
        if clean_host.is_empty() {
            return None;
        }
        // Pass 1: exact match.
        if let Some(exact) = self
            .rules
            .iter()
            .find(|r| r.host_pattern.eq_ignore_ascii_case(clean_host))
        {
            return Some(exact);
        }
        // Pass 2: wildcard or suffix match (longest pattern wins).
        self.rules
            .iter()
            .filter(|r| host_matches_pattern(clean_host, &r.host_pattern))
            .max_by_key(|r| r.host_pattern.len())
    }

    /// Resolves compatibility policy, rewritten URL, and Qupid handoff eligibility for `url`.
    pub fn resolve_url(&self, url: &str) -> Option<ResolvedSiteCompat> {
        let host = extract_url_host(url)?;
        let rule = self.match_host(host)?;

        let mut rewritten = rewrite_short_youtube_url(url).unwrap_or_else(|| url.to_string());
        if !rule.strip_query_params.is_empty() {
            rewritten = strip_query_parameters(&rewritten, &rule.strip_query_params);
        }

        let qupid_handoff_ready = rule.media_handoff == MediaHandoffTarget::QupidNative
            && is_playable_media_url(&rewritten);

        Some(ResolvedSiteCompat {
            matched_pattern: rule.host_pattern.clone(),
            user_agent_header: rule.user_agent.header_value(),
            consent_bypass: rule.consent_bypass.clone(),
            spa_routing: rule.spa_routing,
            media_handoff: rule.media_handoff,
            skip_heavy_scripts: rule.skip_heavy_scripts,
            rewritten_url: rewritten,
            qupid_handoff_ready,
        })
    }

    /// Resolves an SPA `history.pushState` / `replaceState` target (relative path or
    /// absolute URL) against `current_url` and returns the updated compatibility decision.
    pub fn resolve_spa_push_state(
        &self,
        current_url: &str,
        next_path_or_url: &str,
    ) -> Option<ResolvedSiteCompat> {
        let combined = join_spa_url(current_url, next_path_or_url)?;
        let resolved = self.resolve_url(&combined)?;
        if resolved.spa_routing == SpaRoutingMode::PushStateNative {
            Some(resolved)
        } else {
            None
        }
    }

    /// Convenience check: returns `true` if `url` should be handed off to Qupid.
    pub fn should_handoff_to_qupid(&self, url: &str) -> bool {
        self.resolve_url(url)
            .is_some_and(|r| r.qupid_handoff_ready)
    }
}

/// Checks if `host` matches `pattern` (`"example.com"` or `"*.example.com"`).
fn host_matches_pattern(host: &str, pattern: &str) -> bool {
    if host.eq_ignore_ascii_case(pattern) {
        return true;
    }
    if let Some(base) = pattern.strip_prefix("*.") {
        if host.eq_ignore_ascii_case(base) {
            return true;
        }
        if host.len() > base.len() + 1 {
            let split = host.len() - base.len();
            return host.as_bytes()[split - 1] == b'.'
                && host[split..].eq_ignore_ascii_case(base);
        }
    }
    false
}

/// Extracts the hostname (without port) from an HTTP(S) URL.
fn extract_url_host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = host_port.split(':').next()?;
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Rewrites `https://youtu.be/<video_id>?...` into `https://www.youtube.com/watch?v=<video_id>&...`.
fn rewrite_short_youtube_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    if !host.eq_ignore_ascii_case("youtu.be") {
        return None;
    }
    let after_host = &rest[slash + 1..];
    let (path_part, query_and_frag) = match after_host.find(['?', '#']) {
        Some(idx) => (&after_host[..idx], &after_host[idx..]),
        None => (after_host, ""),
    };
    let video_id = path_part.trim_matches('/');
    if video_id.is_empty() || video_id.contains('/') {
        return None;
    }
    let mut out = String::from("https://www.youtube.com/watch?v=");
    out.push_str(video_id);
    if let Some(q) = query_and_frag.strip_prefix('?') {
        if !q.is_empty() {
            out.push('&');
            out.push_str(q);
        }
    } else if !query_and_frag.is_empty() {
        out.push_str(query_and_frag);
    }
    Some(out)
}

/// Removes matching query parameters while preserving order and any `#fragment`.
fn strip_query_parameters(url: &str, blocked: &[String]) -> String {
    let (without_frag, frag) = match url.find('#') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    };
    let Some(q_idx) = without_frag.find('?') else {
        return url.to_string();
    };
    let base = &without_frag[..q_idx];
    let query = &without_frag[q_idx + 1..];

    let mut kept = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if !blocked.iter().any(|b| b.eq_ignore_ascii_case(key)) {
            kept.push(pair);
        }
    }
    let mut out = String::from(base);
    if !kept.is_empty() {
        out.push('?');
        for (i, pair) in kept.iter().enumerate() {
            if i > 0 {
                out.push('&');
            }
            out.push_str(pair);
        }
    }
    out.push_str(frag);
    out
}

/// Joins an SPA `pushState` target (absolute URL, root-relative path, or query)
/// with the current page's scheme+authority.
fn join_spa_url(current_url: &str, next: &str) -> Option<String> {
    let next = next.trim();
    if next.starts_with("https://") || next.starts_with("http://") {
        return Some(next.to_string());
    }
    let scheme_end = current_url.find("://")? + 3;
    let origin_end = current_url[scheme_end..]
        .find(['/', '?', '#'])
        .map(|i| scheme_end + i)
        .unwrap_or(current_url.len());
    let origin = &current_url[..origin_end];

    let mut out = String::from(origin);
    if next.starts_with('/') {
        out.push_str(next);
    } else if next.starts_with('?') {
        let path_end = current_url[origin_end..]
            .find(['?', '#'])
            .map(|i| origin_end + i)
            .unwrap_or(current_url.len());
        out.push_str(&current_url[origin_end..path_end]);
        out.push_str(next);
    } else {
        out.push('/');
        out.push_str(next);
    }
    Some(out)
}

/// Detects whether `url` points to a concrete playable media item (rather than a
/// homepage or search page) eligible for Qupid handoff.
fn is_playable_media_url(url: &str) -> bool {
    let Some(host) = extract_url_host(url) else {
        return false;
    };
    let scheme_end = match url.find("://") {
        Some(i) => i + 3,
        None => return false,
    };
    let rest = &url[scheme_end..];
    let path_and_query = match rest.find('/') {
        Some(i) => &rest[i..],
        None => "/",
    };

    if host_matches_pattern(host, "*.youtube.com") {
        return path_and_query.starts_with("/watch") && path_and_query.contains("v=")
            || path_and_query.starts_with("/shorts/")
            || path_and_query.starts_with("/live/")
            || path_and_query.starts_with("/embed/");
    }
    if host_matches_pattern(host, "*.vimeo.com") {
        let first_seg = path_and_query
            .trim_start_matches('/')
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        return !first_seg.is_empty() && first_seg.bytes().all(|b| b.is_ascii_digit());
    }
    if host_matches_pattern(host, "*.twitch.tv") {
        return path_and_query.starts_with("/videos/");
    }
    false
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.as_bytes().get(..prefix.len()).is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if starts_with_ignore_ascii_case(s, prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_YT_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>SexOS Kernel Demo - YouTube</title></head>
<body>
<script>var ytcfg = {"foo": "{not_player}"};</script>
<script>
var ytInitialPlayerResponse = {
  "videoDetails": {
    "videoId": "dQw4w9WgXcQ",
    "title": "SexOS 4K Native MSE \"Demo\" \u2014 Live",
    "author": "SexOS Engineering",
    "lengthSeconds": "372",
    "isLiveContent": false,
    "shortDescription": "Building a native browser!\n0:00 Intro\n1:30 - Architecture Deep Dive\n05:45: Benchmarks & Wrap-up"
  },
  "streamingData": {
    "formats": [
      {
        "itag": 18,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=18",
        "mimeType": "video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
        "bitrate": 520000,
        "width": 640,
        "height": 360,
        "fps": 30,
        "contentLength": "24000000"
      }
    ],
    "adaptiveFormats": [
      {
        "itag": 313,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=313",
        "mimeType": "video/webm; codecs=\"vp9\"",
        "bitrate": 18500000,
        "width": 3840,
        "height": 2160,
        "fps": 60,
        "contentLength": "850000000"
      },
      {
        "itag": 248,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=248",
        "mimeType": "video/webm; codecs=\"vp9\"",
        "bitrate": 3200000,
        "width": 1920,
        "height": 1080,
        "fps": 60,
        "contentLength": "148000000"
      },
      {
        "itag": 251,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=251",
        "mimeType": "audio/webm; codecs=\"opus\"",
        "bitrate": 160000,
        "contentLength": "7400000"
      },
      {
        "itag": 140,
        "url": "https://rr1.googlevideo.com/videoplayback?itag=140",
        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
        "bitrate": 128000
      }
    ]
  },
  "captions": {
    "playerCaptionsTracklistRenderer": {
      "captionTracks": [
        {
          "baseUrl": "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&lang=en&kind=asr",
          "name": { "simpleText": "English (auto-generated)" },
          "languageCode": "en",
          "kind": "asr"
        },
        {
          "baseUrl": "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&lang=en",
          "name": { "runs": [{ "text": "English" }] },
          "languageCode": "en"
        },
        {
          "baseUrl": "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&lang=es",
          "name": { "simpleText": "Spanish" },
          "languageCode": "es"
        }
      ]
    }
  }
};
</script>
</body>
</html>"#;

    #[test]
    fn extract_full_youtube_player_metadata() {
        let info = extract_yt_player_metadata(SAMPLE_YT_HTML).expect("should parse player response");
        assert_eq!(info.video_id, "dQw4w9WgXcQ");
        assert_eq!(info.title, "SexOS 4K Native MSE \"Demo\" \u{2014} Live");
        assert_eq!(info.author, "SexOS Engineering");
        assert_eq!(info.duration_secs, 372);
        assert!(!info.is_live);

        // 1 muxed + 4 adaptive = 5 formats
        assert_eq!(info.formats.len(), 5);

        let best_4k = info.best_video_format(2160).expect("4K format");
        assert_eq!(best_4k.itag, 313);
        assert_eq!(best_4k.width, Some(3840));
        assert_eq!(best_4k.height, Some(2160));
        assert_eq!(best_4k.fps, Some(60));
        assert_eq!(best_4k.codecs(), Some("vp9"));
        assert!(best_4k.is_adaptive);

        let best_1080 = info.best_video_format(1080).expect("1080p format");
        assert_eq!(best_1080.itag, 248);

        let best_audio = info.best_audio_format().expect("audio format");
        assert_eq!(best_audio.itag, 251);
        assert_eq!(best_audio.codecs(), Some("opus"));

        // Chapters parsed from shortDescription
        assert_eq!(info.chapters.len(), 3);
        assert_eq!(info.chapters[0], YtChapter { title: String::from("Intro"), start_ms: 0 });
        assert_eq!(
            info.chapters[1],
            YtChapter { title: String::from("Architecture Deep Dive"), start_ms: 90_000 }
        );
        assert_eq!(
            info.chapters[2],
            YtChapter { title: String::from("Benchmarks & Wrap-up"), start_ms: 345_000 }
        );

        // Captions: prefers human-authored English over ASR
        assert_eq!(info.captions.len(), 3);
        let en = info.caption_for_lang("EN").expect("en caption");
        assert!(!en.is_auto_generated);
        assert_eq!(en.name, "English");
        assert_eq!(en.base_url, "https://www.youtube.com/api/timedtext?v=dQw4w9WgXcQ&lang=en");
    }

    #[test]
    fn extract_handles_window_bracket_assignment_and_structured_chapters() {
        let html = r#"<script>
window["ytInitialPlayerResponse"] = {
  "videoDetails": {
    "videoId": "abc123XYZ00",
    "title": "Structured Chapters {with braces}",
    "author": "Channel",
    "lengthSeconds": 120,
    "isLiveContent": true
  },
  "chapters": [
    { "chapterRenderer": { "title": { "simpleText": "Part 2" }, "timeRangeStartMillis": "60000" } },
    { "chapterRenderer": { "title": { "runs": [{"text": "Part "}, {"text": "1"}] }, "timeRangeStartMillis": 0 } }
  ]
};
</script>"#;
        let info = extract_yt_player_metadata(html).expect("window bracket assignment");
        assert_eq!(info.video_id, "abc123XYZ00");
        assert_eq!(info.title, "Structured Chapters {with braces}");
        assert!(info.is_live);
        assert_eq!(info.duration_secs, 120);
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.chapters[0].title, "Part 1");
        assert_eq!(info.chapters[0].start_ms, 0);
        assert_eq!(info.chapters[1].title, "Part 2");
        assert_eq!(info.chapters[1].start_ms, 60_000);
    }

    #[test]
    fn extract_handles_surrogate_pairs_and_malformed_html_gracefully() {
        let raw_json = r#"{"videoDetails":{"videoId":"emoji1","title":"Rocket \uD83D\uDE80 Launch","author":"A","lengthSeconds":"10"}}"#;
        let info = extract_yt_player_metadata(raw_json).expect("direct json");
        assert_eq!(info.title, "Rocket \u{1F680} Launch");

        // Malformed / truncated / missing inputs never panic and return None.
        assert!(extract_yt_player_metadata("").is_none());
        assert!(extract_yt_player_metadata("<html>no player here</html>").is_none());
        assert!(extract_yt_player_metadata("var ytInitialPlayerResponse = { broken").is_none());
        assert!(extract_yt_player_metadata("var ytInitialPlayerResponse = {};").is_none());
    }

    #[test]
    fn description_chapters_parse_hours_and_brackets() {
        let desc = "[0:00] Opening\n(1:02:03) Finale\nNot a timestamp 99:99 Bad";
        let chapters = parse_description_chapters(desc);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].start_ms, 0);
        assert_eq!(chapters[0].title, "Opening");
        assert_eq!(chapters[1].start_ms, (3600 + 120 + 3) * 1000);
        assert_eq!(chapters[1].title, "Finale");
    }

    #[test]
    fn site_compat_rules_youtube_rewrite_strip_and_qupid_handoff() {
        let rules = SiteCompatRules::with_defaults();

        // Short URL rewrite + tracking strip + Qupid handoff
        let short = rules
            .resolve_url("https://youtu.be/dQw4w9WgXcQ?si=track123&t=42")
            .expect("youtu.be rule");
        assert_eq!(
            short.rewritten_url,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42"
        );
        assert!(short.qupid_handoff_ready);
        assert!(short.skip_heavy_scripts);
        assert_eq!(short.spa_routing, SpaRoutingMode::PushStateNative);
        assert_eq!(
            short.consent_bypass.as_ref().map(|c| c.cookie_name.as_str()),
            Some("SOCS")
        );

        // Homepage should match rule but NOT trigger Qupid handoff yet
        let home = rules
            .resolve_url("https://www.youtube.com/")
            .expect("www.youtube.com rule");
        assert!(!home.qupid_handoff_ready);
        assert_eq!(
            home.user_agent_header,
            UserAgentProfile::DesktopCompat.header_value()
        );

        // Mobile subdomain gets MobileLite UA
        let mobile = rules
            .resolve_url("https://m.youtube.com/watch?v=abc123&pp=ygU")
            .expect("m.youtube.com rule");
        assert_eq!(
            mobile.user_agent_header,
            UserAgentProfile::MobileLite.header_value()
        );
        assert_eq!(mobile.rewritten_url, "https://m.youtube.com/watch?v=abc123");
        assert!(mobile.qupid_handoff_ready);
    }

    #[test]
    fn site_compat_spa_push_state_navigation_and_custom_rules() {
        let mut rules = SiteCompatRules::with_defaults();

        // Navigating from YouTube home -> /watch?v=xyz via pushState activates Qupid handoff
        let next = rules
            .resolve_spa_push_state(
                "https://www.youtube.com/",
                "/watch?v=xyz987&si=badtracker&t=10",
            )
            .expect("SPA pushState resolved");
        assert_eq!(
            next.rewritten_url,
            "https://www.youtube.com/watch?v=xyz987&t=10"
        );
        assert!(next.qupid_handoff_ready);

        // Vimeo numeric video URL hands off; channel page does not
        assert!(rules.should_handoff_to_qupid("https://vimeo.com/123456789"));
        assert!(!rules.should_handoff_to_qupid("https://vimeo.com/channels"));

        // Custom rule addition
        rules.add_rule(SiteCompatRule {
            host_pattern: String::from("video.example.org"),
            user_agent: UserAgentProfile::MediaPlayer,
            consent_bypass: None,
            spa_routing: SpaRoutingMode::Standard,
            media_handoff: MediaHandoffTarget::Inline,
            skip_heavy_scripts: false,
            strip_query_params: vec![String::from("ref")],
        });
        let custom = rules
            .resolve_url("https://video.example.org/clip?ref=home&id=7")
            .expect("custom rule");
        assert_eq!(custom.rewritten_url, "https://video.example.org/clip?id=7");
        assert_eq!(
            custom.user_agent_header,
            UserAgentProfile::MediaPlayer.header_value()
        );
        assert!(!custom.qupid_handoff_ready);
    }
}
