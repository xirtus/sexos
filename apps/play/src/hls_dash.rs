// SPDX-License-Identifier: GPL-3.0-only
//! Qupid HLS (.m3u8) & DASH (.mpd) manifest parser and Adaptive Bitrate (ABR) selector.
//!
//! Designed as a pure `#![no_std]` + `alloc` module so it compiles cleanly into
//! Qupid (`x86_64-sex-app.json`) and is directly host-testable via `rustc --test`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Maximum accepted manifest size (2 MiB) to bound allocations on untrusted input.
pub const MAX_MANIFEST_BYTES: usize = 2 * 1024 * 1024;
/// Maximum number of stream variants / representations retained per manifest.
pub const MAX_VARIANTS: usize = 64;
/// Maximum number of media segments parsed per playlist or timeline expansion.
pub const MAX_SEGMENTS: usize = 16_384;
/// Maximum URI length accepted from a manifest.
pub const MAX_URI_LEN: usize = 2048;

/// Errors returned by HLS and DASH manifest parsers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManifestError {
    TooLarge,
    EmptyManifest,
    MissingHeader,
    InvalidSyntax(&'static str),
    InvalidNumber,
    LimitExceeded,
}

/// Video frame dimensions in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolution {
    pub width: u32,
    pub height: u32,
}

/// Byte sub-range (`length@offset`) from `#EXT-X-BYTERANGE` or `#EXT-X-MAP`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub length: u64,
    pub offset: Option<u64>,
}

/// Media initialization section from `#EXT-X-MAP`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitSegment {
    pub uri: String,
    pub byte_range: Option<ByteRange>,
}

/// A variant stream declared by `#EXT-X-STREAM-INF` in an HLS master playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsVariant {
    pub bandwidth: u64,
    pub average_bandwidth: Option<u64>,
    pub codecs: Option<String>,
    pub resolution: Option<Resolution>,
    /// Frame rate in millihertz (e.g. `29.970` -> `29_970`, `60` -> `60_000`).
    pub frame_rate_millihz: Option<u32>,
    pub audio_group: Option<String>,
    pub uri: String,
}

/// A single media segment in an HLS media playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsSegment {
    pub media_sequence: u64,
    pub duration_ms: u64,
    pub title: Option<String>,
    pub uri: String,
    pub byte_range: Option<ByteRange>,
    pub init_map: Option<InitSegment>,
    pub discontinuity: bool,
}

/// Parsed HLS master (multivariant) playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsMasterPlaylist {
    pub variants: Vec<HlsVariant>,
    pub independent_segments: bool,
}

/// Parsed HLS media playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HlsMediaPlaylist {
    pub target_duration_ms: u64,
    pub media_sequence: u64,
    pub end_list: bool,
    pub version: Option<u32>,
    pub init_map: Option<InitSegment>,
    pub segments: Vec<HlsSegment>,
}

impl HlsMediaPlaylist {
    /// Total duration of all segments in milliseconds.
    pub fn total_duration_ms(&self) -> u64 {
        let mut total = 0u64;
        for seg in &self.segments {
            total = total.saturating_add(seg.duration_ms);
        }
        total
    }

    /// True if the playlist has no `#EXT-X-ENDLIST` tag (live / sliding window).
    pub fn is_live(&self) -> bool {
        !self.end_list
    }
}

/// Result of parsing an HLS `.m3u8` document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HlsPlaylist {
    Master(HlsMasterPlaylist),
    Media(HlsMediaPlaylist),
}

// ============================================================================
// HLS (.m3u8) Parser
// ============================================================================

/// Parse an HLS `.m3u8` master or media playlist.
pub fn parse_hls(input: &str) -> Result<HlsPlaylist, ManifestError> {
    if input.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);

    let mut lines = text
        .lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty());

    let first = lines.next().ok_or(ManifestError::EmptyManifest)?;
    if first != "#EXTM3U" {
        return Err(ManifestError::MissingHeader);
    }

    let mut variants: Vec<HlsVariant> = Vec::new();
    let mut segments: Vec<HlsSegment> = Vec::new();
    let mut independent_segments = false;
    let mut target_duration_ms: Option<u64> = None;
    let mut media_sequence: u64 = 0;
    let mut end_list = false;
    let mut version: Option<u32> = None;
    let mut current_map: Option<InitSegment> = None;

    // Pending state for the next URI line.
    let mut pending_variant: Option<PendingVariant> = None;
    let mut pending_extinf: Option<(u64, Option<String>)> = None;
    let mut pending_byterange: Option<ByteRange> = None;
    let mut pending_discontinuity = false;

    // Previous segment's byte-range end for implicit offset resolution (RFC 8216 §4.3.2.2).
    let mut prev_byterange_uri: Option<String> = None;
    let mut prev_byterange_end: Option<u64> = None;

    for line in lines {
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let attrs = parse_attr_list(rest)?;
            let bw_str = attrs
                .iter()
                .find(|(k, _)| *k == "BANDWIDTH")
                .map(|(_, v)| *v)
                .ok_or(ManifestError::InvalidSyntax("missing BANDWIDTH"))?;
            let bandwidth = parse_u64(bw_str)?;
            let average_bandwidth = match attrs.iter().find(|(k, _)| *k == "AVERAGE-BANDWIDTH") {
                Some((_, v)) => Some(parse_u64(v)?),
                None => None,
            };
            let codecs = attrs
                .iter()
                .find(|(k, _)| *k == "CODECS")
                .map(|(_, v)| String::from(unquote(v)));
            let resolution = match attrs.iter().find(|(k, _)| *k == "RESOLUTION") {
                Some((_, v)) => Some(parse_resolution(v)?),
                None => None,
            };
            let frame_rate_millihz = match attrs.iter().find(|(k, _)| *k == "FRAME-RATE") {
                Some((_, v)) => Some(parse_decimal_scaled(v, 1000)? as u32),
                None => None,
            };
            let audio_group = attrs
                .iter()
                .find(|(k, _)| *k == "AUDIO")
                .map(|(_, v)| String::from(unquote(v)));

            pending_variant = Some(PendingVariant {
                bandwidth,
                average_bandwidth,
                codecs,
                resolution,
                frame_rate_millihz,
                audio_group,
            });
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let (dur_part, title_part) = match rest.find(',') {
                Some(idx) => (&rest[..idx], Some(rest[idx + 1..].trim())),
                None => (rest, None),
            };
            let duration_ms = parse_decimal_scaled(dur_part.trim(), 1000)?;
            let title = title_part
                .filter(|t| !t.is_empty())
                .map(String::from);
            pending_extinf = Some((duration_ms, title));
        } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            let secs = parse_u64(rest.trim())?;
            target_duration_ms = Some(secs.saturating_mul(1000));
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_sequence = parse_u64(rest.trim())?;
        } else if line == "#EXT-X-ENDLIST" {
            end_list = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
            version = Some(parse_u64(rest.trim())? as u32);
        } else if line == "#EXT-X-INDEPENDENT-SEGMENTS" {
            independent_segments = true;
        } else if line == "#EXT-X-DISCONTINUITY" {
            pending_discontinuity = true;
        } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            pending_byterange = Some(parse_byte_range(rest.trim())?);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            let attrs = parse_attr_list(rest)?;
            let uri_raw = attrs
                .iter()
                .find(|(k, _)| *k == "URI")
                .map(|(_, v)| unquote(v))
                .ok_or(ManifestError::InvalidSyntax("EXT-X-MAP missing URI"))?;
            if uri_raw.is_empty() || uri_raw.len() > MAX_URI_LEN {
                return Err(ManifestError::InvalidSyntax("invalid EXT-X-MAP URI"));
            }
            let byte_range = match attrs.iter().find(|(k, _)| *k == "BYTERANGE") {
                Some((_, v)) => Some(parse_byte_range(unquote(v))?),
                None => None,
            };
            current_map = Some(InitSegment {
                uri: String::from(uri_raw),
                byte_range,
            });
        } else if line.starts_with('#') {
            // Unknown or informational tag / comment — ignore per RFC 8216 §6.3.1.
            continue;
        } else {
            // URI line.
            if line.len() > MAX_URI_LEN {
                return Err(ManifestError::LimitExceeded);
            }
            if let Some(pv) = pending_variant.take() {
                if variants.len() >= MAX_VARIANTS {
                    return Err(ManifestError::LimitExceeded);
                }
                variants.push(HlsVariant {
                    bandwidth: pv.bandwidth,
                    average_bandwidth: pv.average_bandwidth,
                    codecs: pv.codecs,
                    resolution: pv.resolution,
                    frame_rate_millihz: pv.frame_rate_millihz,
                    audio_group: pv.audio_group,
                    uri: String::from(line),
                });
            } else if let Some((duration_ms, title)) = pending_extinf.take() {
                if segments.len() >= MAX_SEGMENTS {
                    return Err(ManifestError::LimitExceeded);
                }
                let seq = media_sequence.saturating_add(segments.len() as u64);
                let resolved_br = match pending_byterange.take() {
                    Some(mut br) => {
                        if br.offset.is_none() {
                            if prev_byterange_uri.as_deref() == Some(line) {
                                br.offset = prev_byterange_end;
                            } else {
                                return Err(ManifestError::InvalidSyntax(
                                    "BYTERANGE missing offset for new URI",
                                ));
                            }
                        }
                        if let Some(off) = br.offset {
                            prev_byterange_end = Some(off.saturating_add(br.length));
                            prev_byterange_uri = Some(String::from(line));
                        }
                        Some(br)
                    }
                    None => {
                        prev_byterange_uri = None;
                        prev_byterange_end = None;
                        None
                    }
                };
                segments.push(HlsSegment {
                    media_sequence: seq,
                    duration_ms,
                    title,
                    uri: String::from(line),
                    byte_range: resolved_br,
                    init_map: current_map.clone(),
                    discontinuity: pending_discontinuity,
                });
                pending_discontinuity = false;
            }
        }
    }

    if !variants.is_empty() && !segments.is_empty() {
        return Err(ManifestError::InvalidSyntax(
            "playlist mixes master variants and media segments",
        ));
    }

    if !variants.is_empty() {
        Ok(HlsPlaylist::Master(HlsMasterPlaylist {
            variants,
            independent_segments,
        }))
    } else if !segments.is_empty() || target_duration_ms.is_some() {
        let td = target_duration_ms.unwrap_or_else(|| {
            let max_seg = segments.iter().map(|s| s.duration_ms).max().unwrap_or(0);
            ((max_seg + 999) / 1000) * 1000
        });
        Ok(HlsPlaylist::Media(HlsMediaPlaylist {
            target_duration_ms: td,
            media_sequence,
            end_list,
            version,
            init_map: current_map,
            segments,
        }))
    } else {
        Err(ManifestError::EmptyManifest)
    }
}

struct PendingVariant {
    bandwidth: u64,
    average_bandwidth: Option<u64>,
    codecs: Option<String>,
    resolution: Option<Resolution>,
    frame_rate_millihz: Option<u32>,
    audio_group: Option<String>,
}

/// Resolve a relative URI against a manifest base URL.
pub fn resolve_uri(base: &str, relative: &str) -> String {
    if relative.starts_with("http://") || relative.starts_with("https://") {
        return String::from(relative);
    }
    let clean_base = base.split(['?', '#']).next().unwrap_or(base);
    let scheme_end = clean_base.find("://");
    if let Some(rest) = relative.strip_prefix("//") {
        // Scheme-relative: keep the base's scheme.
        return match scheme_end {
            Some(i) => {
                let mut out = String::from(&clean_base[..i + 1]);
                out.push_str("//");
                out.push_str(rest);
                out
            }
            None => String::from(relative),
        };
    }
    if relative.starts_with('/') {
        // Root-relative: keep the base's scheme and authority.
        return match scheme_end {
            Some(i) => {
                let authority_end = clean_base[i + 3..]
                    .find('/')
                    .map_or(clean_base.len(), |j| i + 3 + j);
                let mut out = String::from(&clean_base[..authority_end]);
                out.push_str(relative);
                out
            }
            None => String::from(relative),
        };
    }
    match clean_base.rfind('/') {
        Some(idx) => {
            let mut out = String::with_capacity(idx + 1 + relative.len());
            out.push_str(&clean_base[..=idx]);
            out.push_str(relative);
            out
        }
        None => String::from(relative),
    }
}

fn parse_attr_list(input: &str) -> Result<Vec<(&str, &str)>, ManifestError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < len {
        while i < len && (bytes[i] == b' ' || bytes[i] == b',' || bytes[i] == b'\t') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let k_start = i;
        while i < len && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            return Err(ManifestError::InvalidSyntax("expected '=' in attribute list"));
        }
        let key = input[k_start..i].trim();
        i += 1; // skip '='
        if i >= len {
            return Err(ManifestError::InvalidSyntax("missing attribute value"));
        }
        let v_start = i;
        if bytes[i] == b'"' {
            i += 1;
            while i < len && bytes[i] != b'"' {
                i += 1;
            }
            if i >= len {
                return Err(ManifestError::InvalidSyntax("unterminated quoted string"));
            }
            i += 1; // include closing quote
            let val = &input[v_start..i];
            out.push((key, val));
        } else {
            while i < len && bytes[i] != b',' {
                i += 1;
            }
            let val = input[v_start..i].trim();
            out.push((key, val));
        }
    }
    Ok(out)
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn parse_u64(s: &str) -> Result<u64, ManifestError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(ManifestError::InvalidNumber);
    }
    let mut acc = 0u64;
    for b in s.bytes() {
        if !b.is_ascii_digit() {
            return Err(ManifestError::InvalidNumber);
        }
        acc = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add((b - b'0') as u64))
            .ok_or(ManifestError::InvalidNumber)?;
    }
    Ok(acc)
}

fn parse_i64(s: &str) -> Result<i64, ManifestError> {
    let s = s.trim();
    if let Some(rest) = s.strip_prefix('-') {
        let mag = parse_u64(rest)?;
        if mag > (i64::MAX as u64) + 1 {
            return Err(ManifestError::InvalidNumber);
        }
        Ok(mag.wrapping_neg() as i64)
    } else {
        let mag = parse_u64(s)?;
        if mag > i64::MAX as u64 {
            return Err(ManifestError::InvalidNumber);
        }
        Ok(mag as i64)
    }
}

/// Parse a non-negative decimal string (e.g. `6.006`) multiplied by `scale` (e.g. `1000` for ms).
fn parse_decimal_scaled(s: &str, scale: u64) -> Result<u64, ManifestError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(ManifestError::InvalidNumber);
    }
    let (whole_s, frac_s) = match s.find('.') {
        Some(idx) => (&s[..idx], Some(&s[idx + 1..])),
        None => (s, None),
    };
    let whole = if whole_s.is_empty() {
        0u64
    } else {
        parse_u64(whole_s)?
    };
    let mut result = whole
        .checked_mul(scale)
        .ok_or(ManifestError::InvalidNumber)?;

    if let Some(frac) = frac_s {
        let mut div = scale;
        for b in frac.bytes() {
            if !b.is_ascii_digit() {
                return Err(ManifestError::InvalidNumber);
            }
            if div >= 10 {
                div /= 10;
                let digit = (b - b'0') as u64;
                result = result
                    .checked_add(digit.saturating_mul(div))
                    .ok_or(ManifestError::InvalidNumber)?;
            }
        }
    }
    Ok(result)
}

fn parse_resolution(s: &str) -> Result<Resolution, ManifestError> {
    let s = s.trim();
    let idx = s
        .find('x')
        .or_else(|| s.find('X'))
        .ok_or(ManifestError::InvalidSyntax("invalid RESOLUTION"))?;
    let w = parse_u64(&s[..idx])?;
    let h = parse_u64(&s[idx + 1..])?;
    if w == 0 || h == 0 || w > u32::MAX as u64 || h > u32::MAX as u64 {
        return Err(ManifestError::InvalidNumber);
    }
    Ok(Resolution {
        width: w as u32,
        height: h as u32,
    })
}

fn parse_byte_range(s: &str) -> Result<ByteRange, ManifestError> {
    let s = s.trim();
    match s.find('@') {
        Some(idx) => {
            let length = parse_u64(&s[..idx])?;
            let offset = parse_u64(&s[idx + 1..])?;
            Ok(ByteRange {
                length,
                offset: Some(offset),
            })
        }
        None => {
            let length = parse_u64(s)?;
            Ok(ByteRange {
                length,
                offset: None,
            })
        }
    }
}

// ============================================================================
// DASH (.mpd) Manifest Parser
// ============================================================================

/// A single `<S t="..." d="..." r="..."/>` entry inside `<SegmentTimeline>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SegmentTimelineEntry {
    pub t: Option<u64>,
    pub d: u64,
    /// Number of additional repeats after the initial segment (`0` means 1 segment total).
    pub r: i64,
}

/// `<SegmentTemplate>` element for DASH segment addressing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SegmentTemplate {
    pub timescale: u64,
    pub duration: Option<u64>,
    pub start_number: u64,
    pub media: Option<String>,
    pub initialization: Option<String>,
    pub timeline: Vec<SegmentTimelineEntry>,
}

impl SegmentTemplate {
    /// Expand `<SegmentTimeline>` into `(start_time, duration)` pairs in timescale units.
    pub fn expand_timeline(&self, max_segments: usize) -> Vec<(u64, u64)> {
        let cap = max_segments.min(MAX_SEGMENTS);
        let mut out = Vec::new();
        let mut cur_t = 0u64;
        for entry in &self.timeline {
            if let Some(t) = entry.t {
                cur_t = t;
            }
            // Negative `r` means "repeat until end of period" — emit 1 segment safely here.
            let count = if entry.r < 0 {
                1usize
            } else {
                (entry.r as u64).saturating_add(1).min(cap as u64) as usize
            };
            for _ in 0..count {
                if out.len() >= cap {
                    return out;
                }
                out.push((cur_t, entry.d));
                cur_t = cur_t.saturating_add(entry.d);
            }
        }
        out
    }

    /// Resolve a DASH URL template (`$RepresentationID$`, `$Number$`, `$Number%0Nd$`,
    /// `$Time$`, `$Bandwidth$`, `$$`).
    pub fn resolve_template(
        template: &str,
        rep_id: &str,
        number: u64,
        time: u64,
        bandwidth: u64,
    ) -> String {
        let bytes = template.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut out = String::with_capacity(len + 16);

        while i < len {
            if bytes[i] == b'$' {
                if i + 1 < len && bytes[i + 1] == b'$' {
                    out.push('$');
                    i += 2;
                    continue;
                }
                if let Some(rel_end) = template[i + 1..].find('$') {
                    let token = &template[i + 1..i + 1 + rel_end];
                    if token == "RepresentationID" {
                        out.push_str(rep_id);
                    } else if let Some(rest) = token.strip_prefix("Number") {
                        format_dash_number(&mut out, number, rest);
                    } else if let Some(rest) = token.strip_prefix("Time") {
                        format_dash_number(&mut out, time, rest);
                    } else if let Some(rest) = token.strip_prefix("Bandwidth") {
                        format_dash_number(&mut out, bandwidth, rest);
                    } else {
                        // Unknown identifier: keep verbatim.
                        out.push('$');
                        out.push_str(token);
                        out.push('$');
                    }
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
            out.push(bytes[i] as char);
            i += 1;
        }
        out
    }
}

fn format_dash_number(out: &mut String, val: u64, fmt_suffix: &str) {
    if let Some(spec) = fmt_suffix.strip_prefix('%') {
        // Support `%0Nd` zero-padded width.
        let width_str = spec.trim_start_matches('0').trim_end_matches('d');
        if let Ok(w) = parse_u64(width_str) {
            let width = (w as usize).min(20);
            let s = format!("{:0width$}", val, width = width);
            out.push_str(&s);
            return;
        }
    }
    out.push_str(&format!("{}", val));
}

/// A single `<Representation>` inside a DASH `<AdaptationSet>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashRepresentation {
    pub id: String,
    pub bandwidth: u64,
    pub codecs: Option<String>,
    pub mime_type: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub frame_rate: Option<String>,
    pub audio_sampling_rate: Option<u32>,
    pub segment_template: Option<SegmentTemplate>,
}

/// A DASH `<AdaptationSet>` grouping representations of one media type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashAdaptationSet {
    pub id: Option<String>,
    pub mime_type: Option<String>,
    pub content_type: Option<String>,
    pub codecs: Option<String>,
    pub lang: Option<String>,
    pub segment_template: Option<SegmentTemplate>,
    pub representations: Vec<DashRepresentation>,
}

/// A DASH `<Period>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashPeriod {
    pub id: Option<String>,
    pub start_ms: u64,
    pub duration_ms: Option<u64>,
    pub adaptation_sets: Vec<DashAdaptationSet>,
}

/// Parsed DASH `.mpd` manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashManifest {
    pub is_dynamic: bool,
    pub media_presentation_duration_ms: Option<u64>,
    pub min_buffer_time_ms: Option<u64>,
    pub periods: Vec<DashPeriod>,
}

impl DashManifest {
    /// Return all video representations from the first period.
    pub fn video_representations(&self) -> Vec<&DashRepresentation> {
        let mut reps = Vec::new();
        if let Some(period) = self.periods.first() {
            for aset in &period.adaptation_sets {
                let is_video = aset.content_type.as_deref() == Some("video")
                    || aset
                        .mime_type
                        .as_deref()
                        .map(|m| m.starts_with("video/"))
                        .unwrap_or(false)
                    || aset.representations.iter().any(|r| {
                        r.mime_type
                            .as_deref()
                            .map(|m| m.starts_with("video/"))
                            .unwrap_or(false)
                            || (r.width.is_some() && r.height.is_some())
                    });
                if is_video {
                    for rep in &aset.representations {
                        reps.push(rep);
                    }
                }
            }
        }
        reps
    }
}

/// Parse an ISO-8601 duration string (e.g. `PT1H2M3.5S`, `PT10.0S`, `PT0S`) into milliseconds.
pub fn parse_iso8601_duration_ms(s: &str) -> Option<u64> {
    let rest = s.trim().strip_prefix('P')?;
    let time_part = match rest.find('T') {
        Some(idx) => &rest[idx + 1..],
        None => return Some(0),
    };
    if time_part.is_empty() {
        return None;
    }
    let mut total_ms = 0u64;
    let mut num_start = 0usize;
    let bytes = time_part.as_bytes();
    let mut parsed_any = false;

    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'H' | b'M' | b'S' => {
                let slice = &time_part[num_start..i];
                let scale = match b {
                    b'H' => 3_600_000u64,
                    b'M' => 60_000u64,
                    b'S' => 1_000u64,
                    _ => unreachable!(),
                };
                let val = parse_decimal_scaled(slice, scale).ok()?;
                total_ms = total_ms.saturating_add(val);
                num_start = i + 1;
                parsed_any = true;
            }
            b'0'..=b'9' | b'.' => {}
            _ => return None,
        }
    }
    if !parsed_any || num_start != bytes.len() {
        return None;
    }
    Some(total_ms)
}

/// Parse a DASH `.mpd` XML manifest.
pub fn parse_mpd(input: &str) -> Result<DashManifest, ManifestError> {
    if input.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge);
    }
    let text = input.strip_prefix('\u{feff}').unwrap_or(input).trim();
    if text.is_empty() {
        return Err(ManifestError::EmptyManifest);
    }

    let mut manifest = DashManifest {
        is_dynamic: false,
        media_presentation_duration_ms: None,
        min_buffer_time_ms: None,
        periods: Vec::new(),
    };
    let mut saw_mpd = false;
    let mut cur_period: Option<DashPeriod> = None;
    let mut cur_aset: Option<DashAdaptationSet> = None;
    let mut cur_rep: Option<DashRepresentation> = None;
    let mut cur_template: Option<(SegmentTemplate, TemplateOwner)> = None;
    let mut total_reps = 0usize;

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;

    while pos < len {
        let Some(rel_lt) = text[pos..].find('<') else {
            break;
        };
        pos += rel_lt;

        // Skip comments `<!-- ... -->`, processing instructions `<? ... ?>`, CDATA `<![CDATA[ ... ]]>`.
        if text[pos..].starts_with("<!--") {
            let end = text[pos + 4..]
                .find("-->")
                .ok_or(ManifestError::InvalidSyntax("unterminated XML comment"))?;
            pos += 4 + end + 3;
            continue;
        }
        if text[pos..].starts_with("<?") {
            let end = text[pos + 2..]
                .find("?>")
                .ok_or(ManifestError::InvalidSyntax("unterminated XML PI"))?;
            pos += 2 + end + 2;
            continue;
        }
        if text[pos..].starts_with("<![CDATA[") {
            let end = text[pos + 9..]
                .find("]]>")
                .ok_or(ManifestError::InvalidSyntax("unterminated CDATA"))?;
            pos += 9 + end + 3;
            continue;
        }

        // Find tag end `>` respecting quoted attribute values.
        let tag_end = find_xml_tag_end(text, pos)
            .ok_or(ManifestError::InvalidSyntax("unterminated XML tag"))?;
        let raw_tag = text[pos + 1..tag_end].trim();
        pos = tag_end + 1;

        if raw_tag.is_empty() {
            continue;
        }

        if let Some(close_name_raw) = raw_tag.strip_prefix('/') {
            let close_name = xml_local_name(close_name_raw.trim());
            match close_name {
                "SegmentTemplate" => {
                    if let Some((tpl, owner)) = cur_template.take() {
                        attach_template(owner, tpl, &mut cur_aset, &mut cur_rep);
                    }
                }
                "Representation" => {
                    if let Some(mut rep) = cur_rep.take() {
                        if let Some(ref mut aset) = cur_aset {
                            if rep.segment_template.is_none() {
                                rep.segment_template = aset.segment_template.clone();
                            }
                            if rep.mime_type.is_none() {
                                rep.mime_type = aset.mime_type.clone();
                            }
                            if rep.codecs.is_none() {
                                rep.codecs = aset.codecs.clone();
                            }
                            aset.representations.push(rep);
                        }
                    }
                }
                "AdaptationSet" => {
                    if let Some(aset) = cur_aset.take() {
                        if let Some(ref mut period) = cur_period {
                            period.adaptation_sets.push(aset);
                        }
                    }
                }
                "Period" => {
                    if let Some(period) = cur_period.take() {
                        manifest.periods.push(period);
                    }
                }
                _ => {}
            }
            continue;
        }

        let self_closing = raw_tag.ends_with('/');
        let inner = if self_closing {
            raw_tag[..raw_tag.len() - 1].trim()
        } else {
            raw_tag
        };

        let (name_raw, attr_str) = match inner.find(|c: char| c.is_ascii_whitespace()) {
            Some(idx) => (&inner[..idx], &inner[idx..]),
            None => (inner, ""),
        };
        let name = xml_local_name(name_raw);
        let attrs = parse_xml_attrs(attr_str)?;

        match name {
            "MPD" => {
                saw_mpd = true;
                if let Some(t) = find_attr(&attrs, "type") {
                    manifest.is_dynamic = t == "dynamic";
                }
                if let Some(d) = find_attr(&attrs, "mediaPresentationDuration") {
                    manifest.media_presentation_duration_ms = parse_iso8601_duration_ms(d);
                }
                if let Some(b) = find_attr(&attrs, "minBufferTime") {
                    manifest.min_buffer_time_ms = parse_iso8601_duration_ms(b);
                }
            }
            "Period" => {
                let p = DashPeriod {
                    id: find_attr(&attrs, "id").map(String::from),
                    start_ms: find_attr(&attrs, "start")
                        .and_then(parse_iso8601_duration_ms)
                        .unwrap_or(0),
                    duration_ms: find_attr(&attrs, "duration").and_then(parse_iso8601_duration_ms),
                    adaptation_sets: Vec::new(),
                };
                if self_closing {
                    manifest.periods.push(p);
                } else {
                    cur_period = Some(p);
                }
            }
            "AdaptationSet" => {
                let aset = DashAdaptationSet {
                    id: find_attr(&attrs, "id").map(String::from),
                    mime_type: find_attr(&attrs, "mimeType").map(String::from),
                    content_type: find_attr(&attrs, "contentType").map(String::from),
                    codecs: find_attr(&attrs, "codecs").map(String::from),
                    lang: find_attr(&attrs, "lang").map(String::from),
                    segment_template: None,
                    representations: Vec::new(),
                };
                if self_closing {
                    if let Some(ref mut period) = cur_period {
                        period.adaptation_sets.push(aset);
                    }
                } else {
                    cur_aset = Some(aset);
                }
            }
            "Representation" => {
                if total_reps >= MAX_VARIANTS {
                    return Err(ManifestError::LimitExceeded);
                }
                total_reps += 1;
                let id = find_attr(&attrs, "id")
                    .ok_or(ManifestError::InvalidSyntax("Representation missing id"))?;
                let bw_str = find_attr(&attrs, "bandwidth")
                    .ok_or(ManifestError::InvalidSyntax("Representation missing bandwidth"))?;
                let bandwidth = parse_u64(bw_str)?;
                let width = match find_attr(&attrs, "width") {
                    Some(v) => Some(parse_u64(v)? as u32),
                    None => None,
                };
                let height = match find_attr(&attrs, "height") {
                    Some(v) => Some(parse_u64(v)? as u32),
                    None => None,
                };
                let audio_sampling_rate = match find_attr(&attrs, "audioSamplingRate") {
                    Some(v) => Some(parse_u64(v)? as u32),
                    None => None,
                };
                let mut rep = DashRepresentation {
                    id: String::from(id),
                    bandwidth,
                    codecs: find_attr(&attrs, "codecs").map(String::from),
                    mime_type: find_attr(&attrs, "mimeType").map(String::from),
                    width,
                    height,
                    frame_rate: find_attr(&attrs, "frameRate").map(String::from),
                    audio_sampling_rate,
                    segment_template: None,
                };
                if self_closing {
                    if let Some(ref mut aset) = cur_aset {
                        if rep.segment_template.is_none() {
                            rep.segment_template = aset.segment_template.clone();
                        }
                        if rep.mime_type.is_none() {
                            rep.mime_type = aset.mime_type.clone();
                        }
                        if rep.codecs.is_none() {
                            rep.codecs = aset.codecs.clone();
                        }
                        aset.representations.push(rep);
                    }
                } else {
                    cur_rep = Some(rep);
                }
            }
            "SegmentTemplate" => {
                let timescale = match find_attr(&attrs, "timescale") {
                    Some(v) => parse_u64(v)?.max(1),
                    None => 1,
                };
                let duration = match find_attr(&attrs, "duration") {
                    Some(v) => Some(parse_u64(v)?),
                    None => None,
                };
                let start_number = match find_attr(&attrs, "startNumber") {
                    Some(v) => parse_u64(v)?,
                    None => 1,
                };
                let tpl = SegmentTemplate {
                    timescale,
                    duration,
                    start_number,
                    media: find_attr(&attrs, "media").map(String::from),
                    initialization: find_attr(&attrs, "initialization").map(String::from),
                    timeline: Vec::new(),
                };
                let owner = if cur_rep.is_some() {
                    TemplateOwner::Representation
                } else {
                    TemplateOwner::AdaptationSet
                };
                if self_closing {
                    attach_template(owner, tpl, &mut cur_aset, &mut cur_rep);
                } else {
                    cur_template = Some((tpl, owner));
                }
            }
            "S" => {
                if let Some((ref mut tpl, _)) = cur_template {
                    if tpl.timeline.len() >= MAX_SEGMENTS {
                        return Err(ManifestError::LimitExceeded);
                    }
                    let d_str = find_attr(&attrs, "d")
                        .ok_or(ManifestError::InvalidSyntax("SegmentTimeline <S> missing d"))?;
                    let d = parse_u64(d_str)?;
                    let t = match find_attr(&attrs, "t") {
                        Some(v) => Some(parse_u64(v)?),
                        None => None,
                    };
                    let r = match find_attr(&attrs, "r") {
                        Some(v) => parse_i64(v)?,
                        None => 0,
                    };
                    tpl.timeline.push(SegmentTimelineEntry { t, d, r });
                }
            }
            _ => {}
        }
    }

    if !saw_mpd {
        return Err(ManifestError::MissingHeader);
    }
    if manifest.periods.is_empty() {
        return Err(ManifestError::EmptyManifest);
    }
    Ok(manifest)
}

#[derive(Clone, Copy)]
enum TemplateOwner {
    AdaptationSet,
    Representation,
}

fn attach_template(
    owner: TemplateOwner,
    tpl: SegmentTemplate,
    cur_aset: &mut Option<DashAdaptationSet>,
    cur_rep: &mut Option<DashRepresentation>,
) {
    match owner {
        TemplateOwner::Representation => {
            if let Some(ref mut rep) = cur_rep {
                rep.segment_template = Some(tpl);
            }
        }
        TemplateOwner::AdaptationSet => {
            if let Some(ref mut aset) = cur_aset {
                aset.segment_template = Some(tpl);
            }
        }
    }
}

fn xml_local_name(name: &str) -> &str {
    match name.rfind(':') {
        Some(idx) => &name[idx + 1..],
        None => name,
    }
}

fn find_xml_tag_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn parse_xml_attrs(input: &str) -> Result<Vec<(&str, &str)>, ManifestError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = Vec::new();

    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let k_start = i;
        while i < len && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key = &input[k_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || bytes[i] != b'=' {
            return Err(ManifestError::InvalidSyntax("expected '=' in XML attribute"));
        }
        i += 1; // skip '='
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || (bytes[i] != b'"' && bytes[i] != b'\'') {
            return Err(ManifestError::InvalidSyntax("expected quote in XML attribute"));
        }
        let q = bytes[i];
        i += 1;
        let v_start = i;
        while i < len && bytes[i] != q {
            i += 1;
        }
        if i >= len {
            return Err(ManifestError::InvalidSyntax("unterminated XML attribute quote"));
        }
        let val = &input[v_start..i];
        i += 1;
        out.push((key, val));
    }
    Ok(out)
}

fn find_attr<'a>(attrs: &[(&'a str, &'a str)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

// ============================================================================
// Adaptive Bitrate (ABR) Variant Selector
// ============================================================================

/// A candidate bitrate ladder rung for ABR selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbrVariant {
    /// Original index in the manifest's variant/representation list.
    pub original_index: usize,
    /// Required bitrate in bits per second.
    pub bandwidth_bps: u64,
    pub width: u32,
    pub height: u32,
}

/// Configuration for [`AbrController`].
#[derive(Clone, Copy, Debug)]
pub struct AbrConfig {
    /// EWMA smoothing factor in `(0.0, 1.0]` (higher reacts faster to new samples).
    pub ewma_alpha: f32,
    /// Safety headroom multiplier applied to estimated throughput (e.g. `0.80`).
    pub safety_factor: f32,
    /// Critical buffer floor (ms): forces immediate drop to lowest bitrate rung.
    pub panic_buffer_ms: u64,
    /// Safety buffer floor (ms): blocks upswitching and forces conservative step-down.
    pub min_buffer_ms: u64,
    /// Minimum buffer level (ms) required before upswitching is allowed.
    pub target_buffer_ms: u64,
    /// Hysteresis ratio (>= 1.0): effective throughput must exceed `upswitch_hysteresis * next_bps`.
    pub upswitch_hysteresis: f32,
    /// Consecutive qualifying decisions required before stepping up a rung.
    pub upswitch_cooldown_samples: u32,
    /// Consecutive under-bandwidth decisions required before stepping down.
    pub downswitch_cooldown_samples: u32,
    /// Optional maximum viewport width/height cap.
    pub max_width: Option<u32>,
    pub max_height: Option<u32>,
}

impl Default for AbrConfig {
    fn default() -> Self {
        Self {
            ewma_alpha: 0.30,
            safety_factor: 0.80,
            panic_buffer_ms: 1_500,
            min_buffer_ms: 4_000,
            target_buffer_ms: 10_000,
            upswitch_hysteresis: 1.20,
            upswitch_cooldown_samples: 3,
            downswitch_cooldown_samples: 1,
            max_width: None,
            max_height: None,
        }
    }
}

/// Reason for the most recent ABR selection decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbrReason {
    Initial,
    Steady,
    Upswitch,
    DownswitchBandwidth,
    BufferLow,
    BufferPanic,
}

/// Output of [`AbrController::select`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbrSelection {
    pub variant: AbrVariant,
    pub changed: bool,
    pub reason: AbrReason,
}

/// EWMA-based Adaptive Bitrate controller with buffer-level safety floor and hysteresis.
#[derive(Clone, Debug)]
pub struct AbrController {
    /// Variants sorted by `bandwidth_bps` ascending (filtered by optional viewport cap).
    ladder: Vec<AbrVariant>,
    current: usize,
    config: AbrConfig,
    ewma_bps: Option<f64>,
    upswitch_streak: u32,
    downswitch_streak: u32,
}

impl AbrController {
    /// Construct an ABR controller from candidate variants. Returns `None` if `variants` is empty.
    pub fn new(variants: &[AbrVariant], config: AbrConfig) -> Option<Self> {
        if variants.is_empty() {
            return None;
        }
        let mut ladder: Vec<AbrVariant> = variants
            .iter()
            .copied()
            .filter(|v| {
                let w_ok = config.max_width.map(|mw| v.width == 0 || v.width <= mw).unwrap_or(true);
                let h_ok = config.max_height.map(|mh| v.height == 0 || v.height <= mh).unwrap_or(true);
                w_ok && h_ok
            })
            .collect();
        if ladder.is_empty() {
            // Fall back to unfiltered list if viewport cap excluded everything.
            ladder.extend_from_slice(variants);
        }
        ladder.sort_by_key(|v| v.bandwidth_bps);

        Some(Self {
            ladder,
            current: 0,
            config,
            ewma_bps: None,
            upswitch_streak: 0,
            downswitch_streak: 0,
        })
    }

    /// Build an ABR controller directly from an [`HlsMasterPlaylist`].
    pub fn from_hls_master(master: &HlsMasterPlaylist, config: AbrConfig) -> Option<Self> {
        let variants: Vec<AbrVariant> = master
            .variants
            .iter()
            .enumerate()
            .map(|(i, v)| AbrVariant {
                original_index: i,
                bandwidth_bps: v.average_bandwidth.unwrap_or(v.bandwidth),
                width: v.resolution.map(|r| r.width).unwrap_or(0),
                height: v.resolution.map(|r| r.height).unwrap_or(0),
            })
            .collect();
        Self::new(&variants, config)
    }

    /// Build an ABR controller from the video representations of a [`DashManifest`].
    pub fn from_dash_manifest(mpd: &DashManifest, config: AbrConfig) -> Option<Self> {
        let reps = mpd.video_representations();
        let variants: Vec<AbrVariant> = reps
            .iter()
            .enumerate()
            .map(|(i, r)| AbrVariant {
                original_index: i,
                bandwidth_bps: r.bandwidth,
                width: r.width.unwrap_or(0),
                height: r.height.unwrap_or(0),
            })
            .collect();
        Self::new(&variants, config)
    }

    /// Record a completed segment download (`bytes` downloaded in `duration_ms`).
    pub fn record_sample(&mut self, bytes: u64, duration_ms: u64) {
        if bytes == 0 || duration_ms == 0 {
            return;
        }
        let instant_bps = (bytes as f64 * 8_000.0) / (duration_ms as f64);
        let alpha = (self.config.ewma_alpha as f64).clamp(0.01, 1.0);
        self.ewma_bps = Some(match self.ewma_bps {
            Some(prev) => alpha * instant_bps + (1.0 - alpha) * prev,
            None => instant_bps,
        });
    }

    /// Current EWMA throughput estimate in bits per second (0.0 if no samples yet).
    pub fn estimated_bandwidth_bps(&self) -> f64 {
        self.ewma_bps.unwrap_or(0.0)
    }

    /// Currently active ladder variant.
    pub fn current_variant(&self) -> AbrVariant {
        self.ladder[self.current]
    }

    /// Number of rungs in the active ABR ladder.
    pub fn rung_count(&self) -> usize {
        self.ladder.len()
    }

    /// Select the next variant given the current playback buffer depth in milliseconds.
    pub fn select(&mut self, buffer_level_ms: u64) -> AbrSelection {
        let prev = self.current;

        // 1. Critical buffer panic: drop immediately to lowest rung.
        if buffer_level_ms <= self.config.panic_buffer_ms {
            self.current = 0;
            self.upswitch_streak = 0;
            self.downswitch_streak = 0;
            return AbrSelection {
                variant: self.ladder[self.current],
                changed: self.current != prev,
                reason: AbrReason::BufferPanic,
            };
        }

        let Some(ewma) = self.ewma_bps else {
            return AbrSelection {
                variant: self.ladder[self.current],
                changed: false,
                reason: AbrReason::Initial,
            };
        };

        let effective_bps = ewma * (self.config.safety_factor as f64).clamp(0.1, 1.0);

        // 2. Buffer below safety floor: block upswitch and step down conservatively.
        if buffer_level_ms < self.config.min_buffer_ms {
            self.upswitch_streak = 0;
            let conservative_bps = effective_bps * 0.75;
            let mut target = self.highest_fitting(conservative_bps);
            if target >= self.current && self.current > 0 {
                target = self.current - 1;
            }
            self.current = target;
            self.downswitch_streak = 0;
            return AbrSelection {
                variant: self.ladder[self.current],
                changed: self.current != prev,
                reason: AbrReason::BufferLow,
            };
        }

        let cur_bps = self.ladder[self.current].bandwidth_bps as f64;

        // 3. Bandwidth drop below current rung -> downswitch with cooldown.
        if effective_bps < cur_bps && self.current > 0 {
            self.upswitch_streak = 0;
            self.downswitch_streak = self.downswitch_streak.saturating_add(1);
            if self.downswitch_streak >= self.config.downswitch_cooldown_samples.max(1) {
                self.current = self.highest_fitting(effective_bps);
                self.downswitch_streak = 0;
                return AbrSelection {
                    variant: self.ladder[self.current],
                    changed: self.current != prev,
                    reason: AbrReason::DownswitchBandwidth,
                };
            }
            return AbrSelection {
                variant: self.ladder[self.current],
                changed: false,
                reason: AbrReason::Steady,
            };
        }

        self.downswitch_streak = 0;

        // 4. Upswitch candidate: requires healthy buffer + hysteresis margin + cooldown streak.
        if buffer_level_ms >= self.config.target_buffer_ms && self.current + 1 < self.ladder.len() {
            let next_bps = self.ladder[self.current + 1].bandwidth_bps as f64;
            let hyst = (self.config.upswitch_hysteresis as f64).max(1.0);
            if effective_bps >= next_bps * hyst {
                self.upswitch_streak = self.upswitch_streak.saturating_add(1);
                if self.upswitch_streak >= self.config.upswitch_cooldown_samples.max(1) {
                    // Step up by one rung per cooldown window to avoid overshoot oscillation.
                    self.current += 1;
                    self.upswitch_streak = 0;
                    return AbrSelection {
                        variant: self.ladder[self.current],
                        changed: true,
                        reason: AbrReason::Upswitch,
                    };
                }
            } else {
                self.upswitch_streak = 0;
            }
        } else {
            self.upswitch_streak = 0;
        }

        AbrSelection {
            variant: self.ladder[self.current],
            changed: false,
            reason: AbrReason::Steady,
        }
    }

    fn highest_fitting(&self, budget_bps: f64) -> usize {
        let mut best = 0usize;
        for (i, v) in self.ladder.iter().enumerate() {
            if (v.bandwidth_bps as f64) <= budget_bps {
                best = i;
            } else {
                break;
            }
        }
        best
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_HLS_MASTER: &str = "\
#EXTM3U
#EXT-X-VERSION:6
#EXT-X-INDEPENDENT-SEGMENTS
#EXT-X-STREAM-INF:BANDWIDTH=800000,AVERAGE-BANDWIDTH=750000,RESOLUTION=640x360,FRAME-RATE=29.970,CODECS=\"avc1.4d401e,mp4a.40.2\",AUDIO=\"aac\"
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720,FRAME-RATE=60.000,CODECS=\"avc1.640020,mp4a.40.2\"
mid/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6500000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\"
high/index.m3u8
";

    const SAMPLE_HLS_MEDIA: &str = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-TARGETDURATION:6
#EXT-X-MEDIA-SEQUENCE:42
#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"720@0\"
#EXTINF:5.984,Opening
#EXT-X-BYTERANGE:102400@720
seg0.m4s
#EXTINF:6.000,
#EXT-X-BYTERANGE:98304
seg0.m4s
#EXT-X-DISCONTINUITY
#EXTINF:4.500,Ad Break
seg1.m4s
#EXT-X-ENDLIST
";

    const SAMPLE_DASH_MPD: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT1M30.5S\" minBufferTime=\"PT2.0S\">
  <Period id=\"p0\" start=\"PT0S\">
    <AdaptationSet id=\"0\" contentType=\"video\" mimeType=\"video/mp4\">
      <SegmentTemplate timescale=\"90000\" startNumber=\"1\" initialization=\"init-$RepresentationID$.mp4\" media=\"chunk-$RepresentationID$-$Number%04d$.m4s\">
        <SegmentTimeline>
          <S t=\"0\" d=\"180000\" r=\"2\"/>
          <S d=\"90000\"/>
        </SegmentTimeline>
      </SegmentTemplate>
      <Representation id=\"v360\" bandwidth=\"850000\" codecs=\"avc1.4d401e\" width=\"640\" height=\"360\" frameRate=\"30\"/>
      <Representation id=\"v720\" bandwidth=\"2500000\" codecs=\"avc1.64001f\" width=\"1280\" height=\"720\" frameRate=\"60\"/>
      <Representation id=\"v1080\" bandwidth=\"5800000\" codecs=\"avc1.640028\" width=\"1920\" height=\"1080\" frameRate=\"60\"/>
    </AdaptationSet>
    <AdaptationSet id=\"1\" contentType=\"audio\" mimeType=\"audio/mp4\" lang=\"en\">
      <Representation id=\"a128\" bandwidth=\"128000\" codecs=\"mp4a.40.2\" audioSamplingRate=\"48000\"/>
    </AdaptationSet>
  </Period>
</MPD>
";

    #[test]
    fn resolve_uri_handles_root_and_scheme_relative_references() {
        let base = "https://cdn.example/live/master.m3u8?token=1";
        assert_eq!(resolve_uri(base, "seg.ts"), "https://cdn.example/live/seg.ts");
        assert_eq!(resolve_uri(base, "/video/seg.ts"), "https://cdn.example/video/seg.ts");
        assert_eq!(resolve_uri(base, "//other.example/seg.ts"), "https://other.example/seg.ts");
        assert_eq!(resolve_uri(base, "http://x.example/a.ts"), "http://x.example/a.ts");
        assert_eq!(resolve_uri("https://cdn.example", "/a.ts"), "https://cdn.example/a.ts");
    }

    #[test]
    fn test_hls_master_parsing() {
        let parsed = parse_hls(SAMPLE_HLS_MASTER).expect("valid master");
        let HlsPlaylist::Master(master) = parsed else {
            panic!("expected master playlist");
        };
        assert!(master.independent_segments);
        assert_eq!(master.variants.len(), 3);
        assert_eq!(master.variants[0].bandwidth, 800_000);
        assert_eq!(master.variants[0].average_bandwidth, Some(750_000));
        assert_eq!(
            master.variants[0].resolution,
            Some(Resolution { width: 640, height: 360 })
        );
        assert_eq!(master.variants[0].frame_rate_millihz, Some(29_970));
        assert_eq!(
            master.variants[0].codecs.as_deref(),
            Some("avc1.4d401e,mp4a.40.2")
        );
        assert_eq!(master.variants[0].audio_group.as_deref(), Some("aac"));
        assert_eq!(master.variants[0].uri, "low/index.m3u8");
        assert_eq!(
            resolve_uri("https://cdn.example/live/master.m3u8?tok=1", &master.variants[2].uri),
            "https://cdn.example/live/high/index.m3u8"
        );
    }

    #[test]
    fn test_hls_media_parsing_byterange_and_map() {
        let parsed = parse_hls(SAMPLE_HLS_MEDIA).expect("valid media");
        let HlsPlaylist::Media(media) = parsed else {
            panic!("expected media playlist");
        };
        assert_eq!(media.version, Some(7));
        assert_eq!(media.target_duration_ms, 6_000);
        assert_eq!(media.media_sequence, 42);
        assert!(media.end_list);
        assert!(!media.is_live());
        assert_eq!(media.segments.len(), 3);
        assert_eq!(media.total_duration_ms(), 5_984 + 6_000 + 4_500);

        let s0 = &media.segments[0];
        assert_eq!(s0.media_sequence, 42);
        assert_eq!(s0.title.as_deref(), Some("Opening"));
        assert_eq!(
            s0.byte_range,
            Some(ByteRange { length: 102_400, offset: Some(720) })
        );
        let init = s0.init_map.as_ref().expect("init map present");
        assert_eq!(init.uri, "init.mp4");
        assert_eq!(
            init.byte_range,
            Some(ByteRange { length: 720, offset: Some(0) })
        );

        // Second segment omits offset -> resolved to 720 + 102400 = 103120.
        let s1 = &media.segments[1];
        assert_eq!(s1.media_sequence, 43);
        assert_eq!(
            s1.byte_range,
            Some(ByteRange { length: 98_304, offset: Some(103_120) })
        );

        let s2 = &media.segments[2];
        assert!(s2.discontinuity);
        assert_eq!(s2.media_sequence, 44);
        assert_eq!(s2.byte_range, None);
    }

    #[test]
    fn test_dash_mpd_parsing_and_template() {
        let mpd = parse_mpd(SAMPLE_DASH_MPD).expect("valid mpd");
        assert!(!mpd.is_dynamic);
        assert_eq!(mpd.media_presentation_duration_ms, Some(90_500));
        assert_eq!(mpd.min_buffer_time_ms, Some(2_000));
        assert_eq!(mpd.periods.len(), 1);
        assert_eq!(mpd.periods[0].adaptation_sets.len(), 2);

        let vids = mpd.video_representations();
        assert_eq!(vids.len(), 3);
        assert_eq!(vids[0].id, "v360");
        assert_eq!(vids[1].bandwidth, 2_500_000);
        assert_eq!(vids[2].width, Some(1920));
        assert_eq!(vids[2].height, Some(1080));

        // Inherited SegmentTemplate from AdaptationSet.
        let tpl = vids[1].segment_template.as_ref().expect("inherited template");
        assert_eq!(tpl.timescale, 90_000);
        assert_eq!(tpl.start_number, 1);
        let expanded = tpl.expand_timeline(16);
        assert_eq!(
            expanded,
            alloc::vec![(0, 180_000), (180_000, 180_000), (360_000, 180_000), (540_000, 90_000)]
        );
        let url = SegmentTemplate::resolve_template(
            tpl.media.as_deref().unwrap(),
            &vids[1].id,
            7,
            360_000,
            vids[1].bandwidth,
        );
        assert_eq!(url, "chunk-v720-0007.m4s");
    }

    #[test]
    fn test_abr_upswitch_hysteresis_and_downswitch_buffer_floor() {
        let HlsPlaylist::Master(master) = parse_hls(SAMPLE_HLS_MASTER).unwrap() else {
            panic!();
        };
        let cfg = AbrConfig {
            ewma_alpha: 0.5,
            safety_factor: 0.80,
            panic_buffer_ms: 1_500,
            min_buffer_ms: 4_000,
            target_buffer_ms: 10_000,
            upswitch_hysteresis: 1.20,
            upswitch_cooldown_samples: 3,
            downswitch_cooldown_samples: 1,
            max_width: None,
            max_height: None,
        };
        let mut abr = AbrController::from_hls_master(&master, cfg).unwrap();
        assert_eq!(abr.current_variant().bandwidth_bps, 750_000);

        // Feed ~10 Mbps samples with healthy 14 s buffer: should require 3 samples to step up.
        for step in 0..2 {
            abr.record_sample(1_250_000, 1_000); // 10 Mbps
            let sel = abr.select(14_000);
            assert!(!sel.changed, "should not upswitch on sample {}", step);
            assert_eq!(sel.reason, AbrReason::Steady);
        }
        abr.record_sample(1_250_000, 1_000);
        let sel = abr.select(14_000);
        assert!(sel.changed);
        assert_eq!(sel.reason, AbrReason::Upswitch);
        assert_eq!(sel.variant.bandwidth_bps, 2_800_000);

        // Oscillation hysteresis: throughput just above 6.5M / 0.80 (~8.2M) but below 6.5M * 1.20 / 0.80 (9.75M)
        // must NOT trigger upswitch to 1080p.
        for _ in 0..5 {
            abr.record_sample(1_050_000, 1_000); // 8.4 Mbps -> effective 6.72 Mbps < 7.8 Mbps
            let sel = abr.select(14_000);
            assert!(!sel.changed);
        }

        // Sudden bandwidth drop to 1.2 Mbps -> immediate downswitch to 750k.
        for _ in 0..4 {
            abr.record_sample(150_000, 1_000); // 1.2 Mbps
        }
        let sel = abr.select(12_000);
        assert!(sel.changed);
        assert_eq!(sel.reason, AbrReason::DownswitchBandwidth);
        assert_eq!(sel.variant.bandwidth_bps, 750_000);

        // Step back up to mid, then trigger buffer panic floor (1000 ms <= 1500 ms).
        for _ in 0..6 {
            abr.record_sample(2_000_000, 1_000);
            abr.select(14_000);
        }
        assert!(abr.current_variant().bandwidth_bps >= 2_800_000);
        let panic_sel = abr.select(1_000);
        assert!(panic_sel.changed);
        assert_eq!(panic_sel.reason, AbrReason::BufferPanic);
        assert_eq!(panic_sel.variant.bandwidth_bps, 750_000);
    }

    #[test]
    fn test_malformed_manifests_rejected_safely() {
        assert_eq!(parse_hls(""), Err(ManifestError::EmptyManifest));
        assert_eq!(parse_hls("#NOTM3U\nfoo.ts\n"), Err(ManifestError::MissingHeader));
        assert!(parse_hls("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=abc\na.m3u8\n").is_err());
        assert!(parse_hls("#EXTM3U\n#EXT-X-STREAM-INF:CODECS=\"unterminated\na.m3u8\n").is_err());
        assert!(parse_hls("#EXTM3U\n#EXTINF:5.0,\n#EXT-X-BYTERANGE:100\nseg.ts\n").is_err());

        assert_eq!(parse_mpd(""), Err(ManifestError::EmptyManifest));
        assert_eq!(parse_mpd("<NotMPD/>"), Err(ManifestError::MissingHeader));
        assert!(parse_mpd("<MPD><Period><AdaptationSet><Representation id=\"1\"/></AdaptationSet></Period></MPD>").is_err());
        assert!(parse_mpd("<MPD><!-- unterminated comment").is_err());
        assert!(parse_mpd("<MPD attr=\"unterminated></MPD>").is_err());
        assert_eq!(parse_iso8601_duration_ms("INVALID"), None);
    }
}
