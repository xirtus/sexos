// SPDX-License-Identifier: GPL-3.0-only
//! 1-Click Kaleidoscope <-> Qupid Cinema Mode handoff protocol (`#![no_std]` + `alloc`).
//!
//! Serializes and validates compact `SXCH` v1 binary handoff packets so Qupid
//! opens a playing web stream at the exact millisecond frame, ABR variant,
//! playback rate, subtitle/audio track selection, and chapter list with zero
//! re-seek and strict origin-scoped credential isolation.
//!
//! ## Wire Format (`SXCH` v1, little-endian)
//!
//! | Offset | Field |
//! | --- | --- |
//! | `0..4` | Magic `b"SXCH"` |
//! | `4` | Version (`1`) |
//! | `5` | Flags (`bit0=abr`, `bit1=sub`, `bit2=audio`, `bit3=referrer`, `bit4=cookie`, `bit5=duration`) |
//! | `6` | `StreamFormat` (`0=Hls`, `1=Dash`, `2=Progressive`) |
//! | `7` | Reserved (`0`) |
//! | `8..16` | `position_ms: u64` |
//! | `[opt 8B]` | `duration_ms: u64` (if `bit5` set) |
//! | `4B` | `playback_rate_milli: u32` (`1000` = `1.0x`) |
//! | `u16 + bytes` | `stream_url` (UTF-8, HTTP/HTTPS only) |
//! | `u16 + bytes` | `title` (UTF-8) |
//! | `[opt]` | `AbrVariant` (`quality_id: u32`, `width: u32`, `height: u32`, `bitrate_bps: u32`, `codecs: u16+UTF-8`) |
//! | `[opt]` | `active_subtitle_track: u16+UTF-8` |
//! | `[opt]` | `active_audio_track: u16+UTF-8` |
//! | `u16 + N*(u64 + u16+UTF-8)` | `chapters` (`start_ms`, `title`) |
//! | `u16 + bytes` | `security_scope.origin` (UTF-8, canonical HTTP/HTTPS origin) |
//! | `[opt]` | `security_scope.referrer: u16+UTF-8` |
//! | `[opt]` | `security_scope.cookie_token: u16+UTF-8` |
//! | `last 4B` | FNV-1a 32-bit checksum over all preceding bytes |

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::media_session::{MediaPositionState, LIVE_DURATION_MS, NORMAL_PLAYBACK_RATE_MILLI};
use crate::yt_compat::YtChapter;

/// 4-byte wire magic identifying a Kaleidoscope <-> Qupid Cinema Handoff packet.
pub const SXCH_MAGIC: [u8; 4] = *b"SXCH";

/// Current binary wire protocol version.
pub const SXCH_VERSION_V1: u8 = 1;

/// Maximum permitted `SXCH` packet size in bytes (64 KiB).
pub const MAX_SXCH_PACKET_BYTES: usize = 65_536;

/// Maximum number of chapters permitted in a single handoff packet.
pub const MAX_HANDOFF_CHAPTERS: usize = 1_024;

const FLAG_HAS_ABR_VARIANT: u8 = 1 << 0;
const FLAG_HAS_SUBTITLE_TRACK: u8 = 1 << 1;
const FLAG_HAS_AUDIO_TRACK: u8 = 1 << 2;
const FLAG_HAS_REFERRER: u8 = 1 << 3;
const FLAG_HAS_COOKIE_TOKEN: u8 = 1 << 4;
const FLAG_HAS_DURATION: u8 = 1 << 5;
const KNOWN_FLAGS_MASK: u8 = FLAG_HAS_ABR_VARIANT
    | FLAG_HAS_SUBTITLE_TRACK
    | FLAG_HAS_AUDIO_TRACK
    | FLAG_HAS_REFERRER
    | FLAG_HAS_COOKIE_TOKEN
    | FLAG_HAS_DURATION;

/// Streaming container / manifest format handed off to Qupid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum StreamFormat {
    /// HTTP Live Streaming (`.m3u8`).
    Hls = 0,
    /// Dynamic Adaptive Streaming over HTTP (`.mpd`).
    Dash = 1,
    /// Direct progressive MP4 / WebM / MKV media URL.
    Progressive = 2,
}

impl StreamFormat {
    /// Encodes as a single wire byte.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes from a wire byte.
    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Hls),
            1 => Some(Self::Dash),
            2 => Some(Self::Progressive),
            _ => None,
        }
    }

    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hls => "hls",
            Self::Dash => "dash",
            Self::Progressive => "progressive",
        }
    }
}

/// Selected Adaptive Bitrate (ABR) variant so Qupid starts at the exact rung
/// already negotiated by Kaleidoscope's MSE/ABR controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbrVariant {
    /// Format/representation ID (e.g. YouTube `itag` or DASH representation index).
    pub quality_id: u32,
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub codecs: String,
}

impl AbrVariant {
    /// Creates a new [`AbrVariant`] descriptor.
    pub fn new(
        quality_id: u32,
        width: u32,
        height: u32,
        bitrate_bps: u32,
        codecs: impl Into<String>,
    ) -> Self {
        Self {
            quality_id,
            width,
            height,
            bitrate_bps,
            codecs: codecs.into(),
        }
    }
}

/// Chapter marker included in a cinema handoff packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaChapter {
    pub title: String,
    pub start_ms: u64,
}

impl CinemaChapter {
    /// Creates a new chapter marker.
    pub fn new(title: impl Into<String>, start_ms: u64) -> Self {
        Self {
            title: title.into(),
            start_ms,
        }
    }
}

impl From<&YtChapter> for CinemaChapter {
    fn from(ch: &YtChapter) -> Self {
        Self {
            title: ch.title.clone(),
            start_ms: ch.start_ms,
        }
    }
}

/// Origin-scoped authentication & referrer boundary for a handoff packet.
///
/// Strictly enforces that `referrer` and `cookie_token` can never leak across
/// origins or ride over non-HTTP(S) schemes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffSecurityScope {
    /// Canonical `http://host[:port]` or `https://host[:port]` origin.
    pub origin: String,
    /// Optional HTTP `Referer` header value, strictly scoped to `origin`.
    pub referrer: Option<String>,
    /// Optional origin-scoped cookie/session token, strictly bound to `origin`.
    pub cookie_token: Option<String>,
}

impl HandoffSecurityScope {
    /// Constructs a [`HandoffSecurityScope`] with the given origin and optional
    /// referrer/cookie token.
    pub fn new(
        origin: impl Into<String>,
        referrer: Option<String>,
        cookie_token: Option<String>,
    ) -> Self {
        Self {
            origin: origin.into(),
            referrer,
            cookie_token,
        }
    }

    /// Derives a credential-free [`HandoffSecurityScope`] directly from an
    /// HTTP(S) `stream_url`.
    pub fn for_stream_url(stream_url: &str) -> Result<Self, HandoffError> {
        let parsed = parse_http_origin(stream_url)?;
        Ok(Self {
            origin: parsed.canonical(),
            referrer: None,
            cookie_token: None,
        })
    }

    /// Validates this security scope against `stream_url`, rejecting non-HTTP(S)
    /// schemes, malformed URLs, header-injection control bytes, and any
    /// cross-origin referrer or cookie-token mismatch.
    pub fn validate_for_stream(&self, stream_url: &str) -> Result<(), HandoffError> {
        let stream_origin = parse_http_origin(stream_url)?;
        let scope_origin = parse_http_origin(&self.origin)?;

        if stream_origin != scope_origin {
            if self.cookie_token.is_some() {
                return Err(HandoffError::CrossOriginTokenLeakage);
            }
            if self.referrer.is_some() {
                return Err(HandoffError::CrossOriginReferrer);
            }
            return Err(HandoffError::OriginMismatch);
        }

        if let Some(ref referrer) = self.referrer {
            if contains_header_control_chars(referrer) {
                return Err(HandoffError::InvalidHeaderValue);
            }
            let ref_origin = parse_http_origin(referrer)?;
            if ref_origin != scope_origin {
                return Err(HandoffError::CrossOriginReferrer);
            }
        }

        if let Some(ref token) = self.cookie_token {
            if token.is_empty() || contains_header_control_chars(token) {
                return Err(HandoffError::InvalidHeaderValue);
            }
        }

        Ok(())
    }
}

/// Errors returned during cinema handoff validation, encoding, or decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffError {
    /// Stream URL, origin, or referrer used a forbidden non-HTTP(S) scheme.
    ForbiddenScheme,
    /// URL was empty, missing a host, contained credentials, or was malformed.
    InvalidUrl,
    /// Security scope origin did not match the stream URL's origin.
    OriginMismatch,
    /// Attempted to attach a cookie token to a cross-origin stream URL.
    CrossOriginTokenLeakage,
    /// Referrer URL belonged to a different origin than the security scope / stream.
    CrossOriginReferrer,
    /// Referrer or cookie token was empty or contained CR/LF/NUL control bytes.
    InvalidHeaderValue,
    /// Playback rate must be strictly positive (`> 0`).
    InvalidPlaybackRate,
    /// Position exceeded finite stream duration.
    PositionExceedsDuration,
    /// String field exceeded 65,535 UTF-8 bytes (`u16::MAX`).
    FieldTooLong,
    /// Chapter count exceeded [`MAX_HANDOFF_CHAPTERS`].
    TooManyChapters,
    /// Encoded or incoming packet exceeded [`MAX_SXCH_PACKET_BYTES`].
    PacketTooLarge,
    /// Input packet was shorter than the minimum header + checksum size or truncated.
    TruncatedPacket,
    /// Magic bytes did not match `b"SXCH"`.
    InvalidMagic,
    /// Unsupported wire protocol version.
    UnsupportedVersion(u8),
    /// Unknown flag bits or non-zero reserved header byte.
    InvalidFlags,
    /// Unrecognized [`StreamFormat`] wire discriminant.
    InvalidStreamFormat(u8),
    /// String payload contained invalid UTF-8.
    InvalidUtf8,
    /// Packet checksum mismatch (corrupted or tampered bytes).
    ChecksumMismatch,
    /// Unexpected trailing bytes after the payload before the checksum.
    TrailingBytes,
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ForbiddenScheme => write!(f, "non-HTTP(S) scheme rejected"),
            Self::InvalidUrl => write!(f, "invalid or malformed HTTP(S) URL"),
            Self::OriginMismatch => write!(f, "security scope origin does not match stream URL"),
            Self::CrossOriginTokenLeakage => {
                write!(f, "cross-origin cookie token leakage rejected")
            }
            Self::CrossOriginReferrer => write!(f, "cross-origin referrer rejected"),
            Self::InvalidHeaderValue => write!(f, "invalid referrer or cookie token header value"),
            Self::InvalidPlaybackRate => write!(f, "playback rate must be positive"),
            Self::PositionExceedsDuration => write!(f, "position exceeds stream duration"),
            Self::FieldTooLong => write!(f, "string field exceeds u16 length limit"),
            Self::TooManyChapters => write!(f, "chapter list exceeds maximum limit"),
            Self::PacketTooLarge => write!(f, "SXCH packet exceeds maximum size"),
            Self::TruncatedPacket => write!(f, "truncated SXCH packet"),
            Self::InvalidMagic => write!(f, "invalid SXCH magic header"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported SXCH version {v}"),
            Self::InvalidFlags => write!(f, "invalid SXCH header flags"),
            Self::InvalidStreamFormat(v) => write!(f, "invalid stream format code {v}"),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in SXCH string field"),
            Self::ChecksumMismatch => write!(f, "SXCH packet checksum mismatch"),
            Self::TrailingBytes => write!(f, "unexpected trailing bytes in SXCH packet"),
        }
    }
}

/// Complete state snapshot transferred from Kaleidoscope to Qupid Cinema Mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaHandoffPayload {
    pub stream_url: String,
    pub format: StreamFormat,
    pub title: String,
    pub abr_variant: Option<AbrVariant>,
    /// Exact playback position in milliseconds for zero-reseek handoff.
    pub position_ms: u64,
    /// Optional total duration in milliseconds (`None` for unknown/live).
    pub duration_ms: Option<u64>,
    /// Playback rate in thousandths (`1000` = `1.0x`, `1500` = `1.5x`).
    pub playback_rate_milli: u32,
    /// Active subtitle/caption track identifier (e.g. `"en"` or `"cc-en-us"`).
    pub active_subtitle_track: Option<String>,
    /// Active audio track identifier (e.g. `"en-5.1"` or `"orig"`).
    pub active_audio_track: Option<String>,
    pub chapters: Vec<CinemaChapter>,
    pub security_scope: HandoffSecurityScope,
}

impl CinemaHandoffPayload {
    /// Creates a new [`CinemaHandoffPayload`] with sensible defaults (`1.0x`
    /// rate, no optional tracks/chapters) and an origin-derived security scope.
    pub fn new(
        stream_url: impl Into<String>,
        format: StreamFormat,
        position_ms: u64,
    ) -> Result<Self, HandoffError> {
        let stream_url = stream_url.into();
        let security_scope = HandoffSecurityScope::for_stream_url(&stream_url)?;
        Ok(Self {
            stream_url,
            format,
            title: String::new(),
            abr_variant: None,
            position_ms,
            duration_ms: None,
            playback_rate_milli: NORMAL_PLAYBACK_RATE_MILLI,
            active_subtitle_track: None,
            active_audio_track: None,
            chapters: Vec::new(),
            security_scope,
        })
    }

    /// Validates all security invariants and field constraints.
    pub fn validate(&self) -> Result<(), HandoffError> {
        if self.playback_rate_milli == 0 {
            return Err(HandoffError::InvalidPlaybackRate);
        }
        if let Some(dur) = self.duration_ms {
            if dur != LIVE_DURATION_MS && self.position_ms > dur {
                return Err(HandoffError::PositionExceedsDuration);
            }
        }
        if self.chapters.len() > MAX_HANDOFF_CHAPTERS {
            return Err(HandoffError::TooManyChapters);
        }
        self.security_scope.validate_for_stream(&self.stream_url)?;
        Ok(())
    }

    /// Converts the handoff timing fields into a [`MediaPositionState`] anchored
    /// at monotonic timestamp `now_ms`, for immediate MediaSession sync in Qupid.
    pub fn to_media_position_state(
        &self,
        now_ms: u64,
    ) -> Result<MediaPositionState, HandoffError> {
        let duration_ms = self.duration_ms.unwrap_or(LIVE_DURATION_MS);
        MediaPositionState::new(
            duration_ms,
            self.position_ms,
            self.playback_rate_milli,
            now_ms,
        )
        .map_err(|_| HandoffError::InvalidPlaybackRate)
    }

    /// Validates and serializes this payload into a compact `SXCH` v1 binary packet.
    pub fn encode(&self) -> Result<Vec<u8>, HandoffError> {
        encode_cinema_handoff(self)
    }

    /// Deserializes and validates a `SXCH` v1 binary packet.
    pub fn decode(bytes: &[u8]) -> Result<Self, HandoffError> {
        decode_cinema_handoff(bytes)
    }
}

/// Validates and serializes a [`CinemaHandoffPayload`] into a compact `SXCH` v1 packet.
pub fn encode_cinema_handoff(payload: &CinemaHandoffPayload) -> Result<Vec<u8>, HandoffError> {
    payload.validate()?;

    let mut flags = 0u8;
    if payload.abr_variant.is_some() {
        flags |= FLAG_HAS_ABR_VARIANT;
    }
    if payload.active_subtitle_track.is_some() {
        flags |= FLAG_HAS_SUBTITLE_TRACK;
    }
    if payload.active_audio_track.is_some() {
        flags |= FLAG_HAS_AUDIO_TRACK;
    }
    if payload.security_scope.referrer.is_some() {
        flags |= FLAG_HAS_REFERRER;
    }
    if payload.security_scope.cookie_token.is_some() {
        flags |= FLAG_HAS_COOKIE_TOKEN;
    }
    if payload.duration_ms.is_some() {
        flags |= FLAG_HAS_DURATION;
    }

    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&SXCH_MAGIC);
    buf.push(SXCH_VERSION_V1);
    buf.push(flags);
    buf.push(payload.format.to_u8());
    buf.push(0u8); // reserved

    buf.extend_from_slice(&payload.position_ms.to_le_bytes());
    if let Some(dur) = payload.duration_ms {
        buf.extend_from_slice(&dur.to_le_bytes());
    }
    buf.extend_from_slice(&payload.playback_rate_milli.to_le_bytes());

    write_str(&mut buf, &payload.stream_url)?;
    write_str(&mut buf, &payload.title)?;

    if let Some(ref abr) = payload.abr_variant {
        buf.extend_from_slice(&abr.quality_id.to_le_bytes());
        buf.extend_from_slice(&abr.width.to_le_bytes());
        buf.extend_from_slice(&abr.height.to_le_bytes());
        buf.extend_from_slice(&abr.bitrate_bps.to_le_bytes());
        write_str(&mut buf, &abr.codecs)?;
    }

    if let Some(ref sub) = payload.active_subtitle_track {
        write_str(&mut buf, sub)?;
    }
    if let Some(ref audio) = payload.active_audio_track {
        write_str(&mut buf, audio)?;
    }

    let chapter_count = u16::try_from(payload.chapters.len()).map_err(|_| HandoffError::TooManyChapters)?;
    buf.extend_from_slice(&chapter_count.to_le_bytes());
    for ch in &payload.chapters {
        buf.extend_from_slice(&ch.start_ms.to_le_bytes());
        write_str(&mut buf, &ch.title)?;
    }

    write_str(&mut buf, &payload.security_scope.origin)?;
    if let Some(ref referrer) = payload.security_scope.referrer {
        write_str(&mut buf, referrer)?;
    }
    if let Some(ref cookie_token) = payload.security_scope.cookie_token {
        write_str(&mut buf, cookie_token)?;
    }

    let checksum = fnv1a_32(&buf);
    buf.extend_from_slice(&checksum.to_le_bytes());

    if buf.len() > MAX_SXCH_PACKET_BYTES {
        return Err(HandoffError::PacketTooLarge);
    }
    Ok(buf)
}

/// Decodes and security-validates a `SXCH` v1 binary packet.
pub fn decode_cinema_handoff(bytes: &[u8]) -> Result<CinemaHandoffPayload, HandoffError> {
    // Minimum packet: 8B header + 8B pos + 4B rate + 2B url + 2B title + 2B chap_count + 2B origin + 4B checksum = 32B
    if bytes.len() < 32 {
        return Err(HandoffError::TruncatedPacket);
    }
    if bytes.len() > MAX_SXCH_PACKET_BYTES {
        return Err(HandoffError::PacketTooLarge);
    }

    let body_len = bytes.len() - 4;
    let body = &bytes[..body_len];
    let expected_crc = u32::from_le_bytes([
        bytes[body_len],
        bytes[body_len + 1],
        bytes[body_len + 2],
        bytes[body_len + 3],
    ]);
    if fnv1a_32(body) != expected_crc {
        return Err(HandoffError::ChecksumMismatch);
    }

    let mut cur = Cursor::new(body);
    let magic = cur.read_array::<4>()?;
    if magic != SXCH_MAGIC {
        return Err(HandoffError::InvalidMagic);
    }
    let version = cur.read_u8()?;
    if version != SXCH_VERSION_V1 {
        return Err(HandoffError::UnsupportedVersion(version));
    }
    let flags = cur.read_u8()?;
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(HandoffError::InvalidFlags);
    }
    let fmt_byte = cur.read_u8()?;
    let format = StreamFormat::from_u8(fmt_byte).ok_or(HandoffError::InvalidStreamFormat(fmt_byte))?;
    let reserved = cur.read_u8()?;
    if reserved != 0 {
        return Err(HandoffError::InvalidFlags);
    }

    let position_ms = cur.read_u64()?;
    let duration_ms = if (flags & FLAG_HAS_DURATION) != 0 {
        Some(cur.read_u64()?)
    } else {
        None
    };
    let playback_rate_milli = cur.read_u32()?;

    let stream_url = cur.read_str()?;
    let title = cur.read_str()?;

    let abr_variant = if (flags & FLAG_HAS_ABR_VARIANT) != 0 {
        let quality_id = cur.read_u32()?;
        let width = cur.read_u32()?;
        let height = cur.read_u32()?;
        let bitrate_bps = cur.read_u32()?;
        let codecs = cur.read_str()?;
        Some(AbrVariant {
            quality_id,
            width,
            height,
            bitrate_bps,
            codecs,
        })
    } else {
        None
    };

    let active_subtitle_track = if (flags & FLAG_HAS_SUBTITLE_TRACK) != 0 {
        Some(cur.read_str()?)
    } else {
        None
    };
    let active_audio_track = if (flags & FLAG_HAS_AUDIO_TRACK) != 0 {
        Some(cur.read_str()?)
    } else {
        None
    };

    let chapter_count = cur.read_u16()? as usize;
    if chapter_count > MAX_HANDOFF_CHAPTERS {
        return Err(HandoffError::TooManyChapters);
    }
    let mut chapters = Vec::with_capacity(chapter_count);
    for _ in 0..chapter_count {
        let start_ms = cur.read_u64()?;
        let ch_title = cur.read_str()?;
        chapters.push(CinemaChapter {
            title: ch_title,
            start_ms,
        });
    }

    let origin = cur.read_str()?;
    let referrer = if (flags & FLAG_HAS_REFERRER) != 0 {
        Some(cur.read_str()?)
    } else {
        None
    };
    let cookie_token = if (flags & FLAG_HAS_COOKIE_TOKEN) != 0 {
        Some(cur.read_str()?)
    } else {
        None
    };

    if cur.remaining() != 0 {
        return Err(HandoffError::TrailingBytes);
    }

    let payload = CinemaHandoffPayload {
        stream_url,
        format,
        title,
        abr_variant,
        position_ms,
        duration_ms,
        playback_rate_milli,
        active_subtitle_track,
        active_audio_track,
        chapters,
        security_scope: HandoffSecurityScope {
            origin,
            referrer,
            cookie_token,
        },
    };
    payload.validate()?;
    Ok(payload)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedOrigin {
    is_https: bool,
    host: String,
    port: u16,
}

impl ParsedOrigin {
    fn canonical(&self) -> String {
        let scheme = if self.is_https { "https" } else { "http" };
        let default_port = if self.is_https { 443 } else { 80 };
        if self.port == default_port {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// Parses and validates an HTTP or HTTPS URL's origin `(scheme, lowercased host, effective port)`.
///
/// Strictly rejects non-HTTP(S) schemes (`file:`, `javascript:`, `data:`, `blob:`, `ftp:`, etc.),
/// embedded userinfo (`user:pass@host`), control characters, whitespace, or invalid ports.
fn parse_http_origin(url: &str) -> Result<ParsedOrigin, HandoffError> {
    if url.is_empty() || contains_url_control_or_space(url) {
        return Err(HandoffError::InvalidUrl);
    }
    let Some(colon) = url.find(':') else {
        return Err(HandoffError::InvalidUrl);
    };
    let scheme = &url[..colon];
    let rest_after_colon = &url[colon + 1..];

    let is_https = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else {
        return Err(HandoffError::ForbiddenScheme);
    };

    let Some(after_slashes) = rest_after_colon.strip_prefix("//") else {
        return Err(HandoffError::InvalidUrl);
    };

    let authority_end = after_slashes
        .find(['/', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(HandoffError::InvalidUrl);
    }

    let default_port = if is_https { 443 } else { 80 };
    let (host_raw, port) = if authority.starts_with('[') {
        // IPv6 literal: [::1] or [::1]:8080
        let Some(close) = authority.find(']') else {
            return Err(HandoffError::InvalidUrl);
        };
        let host_part = &authority[..=close];
        if host_part.len() <= 2 {
            return Err(HandoffError::InvalidUrl);
        }
        let remainder = &authority[close + 1..];
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(p_str) = remainder.strip_prefix(':') {
            parse_port(p_str)?
        } else {
            return Err(HandoffError::InvalidUrl);
        };
        (host_part, port)
    } else if let Some(p_colon) = authority.rfind(':') {
        let host_part = &authority[..p_colon];
        let port_part = &authority[p_colon + 1..];
        (host_part, parse_port(port_part)?)
    } else {
        (authority, default_port)
    };

    if host_raw.is_empty() || host_raw.contains(':') && !host_raw.starts_with('[') {
        return Err(HandoffError::InvalidUrl);
    }

    Ok(ParsedOrigin {
        is_https,
        host: host_raw.to_ascii_lowercase(),
        port,
    })
}

fn parse_port(s: &str) -> Result<u16, HandoffError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HandoffError::InvalidUrl);
    }
    let port = s.parse::<u16>().map_err(|_| HandoffError::InvalidUrl)?;
    if port == 0 {
        return Err(HandoffError::InvalidUrl);
    }
    Ok(port)
}

#[inline]
fn contains_url_control_or_space(s: &str) -> bool {
    s.bytes().any(|b| b <= 0x20 || b == 0x7F)
}

#[inline]
fn contains_header_control_chars(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), HandoffError> {
    let len = u16::try_from(s.len()).map_err(|_| HandoffError::FieldTooLong)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

#[inline]
fn fnv1a_32(data: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    const fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, n: usize) -> Result<&'a [u8], HandoffError> {
        let end = self.pos.checked_add(n).ok_or(HandoffError::TruncatedPacket)?;
        if end > self.data.len() {
            return Err(HandoffError::TruncatedPacket);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], HandoffError> {
        let slice = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, HandoffError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, HandoffError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, HandoffError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, HandoffError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str(&mut self) -> Result<String, HandoffError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| HandoffError::InvalidUtf8)?;
        Ok(s.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_payload() -> CinemaHandoffPayload {
        CinemaHandoffPayload {
            stream_url: String::from("https://stream.example.com:443/live/master.m3u8?hd=1"),
            format: StreamFormat::Hls,
            title: String::from("4K HDR Demo Stream"),
            abr_variant: Some(AbrVariant::new(
                313,
                3840,
                2160,
                24_500_000,
                "vp09.00.51.08",
            )),
            position_ms: 1_234_567,
            duration_ms: Some(3_600_000),
            playback_rate_milli: 1_250,
            active_subtitle_track: Some(String::from("en-us")),
            active_audio_track: Some(String::from("en-atmos")),
            chapters: vec![
                CinemaChapter::new("Intro", 0),
                CinemaChapter::new("Cinema Mode Showcase", 120_000),
                CinemaChapter::new("Credits", 3_400_000),
            ],
            security_scope: HandoffSecurityScope::new(
                "https://stream.example.com",
                Some(String::from("https://stream.example.com/watch?v=42")),
                Some(String::from("sid=opaque_origin_token_99")),
            ),
        }
    }

    #[test]
    fn sxch_v1_binary_roundtrip_preserves_all_fields_exactly() {
        let payload = sample_payload();
        let bytes = payload.encode().expect("valid payload should encode");

        assert_eq!(&bytes[..4], &SXCH_MAGIC);
        assert_eq!(bytes[4], SXCH_VERSION_V1);
        assert_eq!(bytes[6], StreamFormat::Hls.to_u8());

        let decoded = CinemaHandoffPayload::decode(&bytes).expect("valid packet should decode");
        assert_eq!(decoded, payload);

        // Verify MediaPositionState bridge preserves exact ms and rate.
        let media_pos = decoded.to_media_position_state(50_000).unwrap();
        assert_eq!(media_pos.position_ms, 1_234_567);
        assert_eq!(media_pos.duration_ms, 3_600_000);
        assert_eq!(media_pos.playback_rate_milli, 1_250);
    }

    #[test]
    fn sxch_v1_minimal_progressive_roundtrip_without_optional_fields() {
        let payload = CinemaHandoffPayload::new(
            "http://media.local:8080/clip.mp4",
            StreamFormat::Progressive,
            42_000,
        )
        .unwrap();
        assert_eq!(payload.security_scope.origin, "http://media.local:8080");

        let bytes = encode_cinema_handoff(&payload).unwrap();
        let decoded = decode_cinema_handoff(&bytes).unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(decoded.format, StreamFormat::Progressive);
        assert!(decoded.abr_variant.is_none());
        assert!(decoded.active_subtitle_track.is_none());
        assert!(decoded.active_audio_track.is_none());
        assert!(decoded.chapters.is_empty());
    }

    #[test]
    fn sxch_v1_detects_checksum_corruption_truncation_and_bad_magic() {
        let mut bytes = sample_payload().encode().unwrap();

        // Flip a bit in the payload -> checksum mismatch.
        bytes[12] ^= 0x01;
        assert_eq!(
            decode_cinema_handoff(&bytes),
            Err(HandoffError::ChecksumMismatch)
        );

        // Truncated packet.
        assert_eq!(
            decode_cinema_handoff(&bytes[..16]),
            Err(HandoffError::TruncatedPacket)
        );

        // Corrupted magic with recomputed checksum -> InvalidMagic.
        let mut bad_magic = sample_payload().encode().unwrap();
        bad_magic[0] = b'X';
        let body_len = bad_magic.len() - 4;
        let crc = fnv1a_32(&bad_magic[..body_len]).to_le_bytes();
        bad_magic[body_len..].copy_from_slice(&crc);
        assert_eq!(
            decode_cinema_handoff(&bad_magic),
            Err(HandoffError::InvalidMagic)
        );
    }

    #[test]
    fn security_rejects_cross_origin_token_leakage_and_referrer_mismatch() {
        // Cross-origin cookie token leakage (different host).
        let mut cross_host = sample_payload();
        cross_host.stream_url = String::from("https://evil.attacker.com/video.m3u8");
        assert_eq!(
            cross_host.encode(),
            Err(HandoffError::CrossOriginTokenLeakage)
        );

        // Scheme downgrade (HTTPS scope token sent to HTTP stream) -> rejected!
        let mut downgrade = sample_payload();
        downgrade.stream_url = String::from("http://stream.example.com/live/master.m3u8");
        assert_eq!(
            downgrade.encode(),
            Err(HandoffError::CrossOriginTokenLeakage)
        );

        // Port mismatch with cookie token -> rejected!
        let mut port_mismatch = sample_payload();
        port_mismatch.stream_url = String::from("https://stream.example.com:8443/live/master.m3u8");
        assert_eq!(
            port_mismatch.encode(),
            Err(HandoffError::CrossOriginTokenLeakage)
        );

        // Cross-origin referrer without cookie token -> rejected!
        let mut bad_ref = sample_payload();
        bad_ref.security_scope.cookie_token = None;
        bad_ref.security_scope.referrer = Some(String::from("https://other.example.org/embed"));
        assert_eq!(bad_ref.encode(), Err(HandoffError::CrossOriginReferrer));

        // CRLF header injection in cookie token -> rejected!
        let mut crlf = sample_payload();
        crlf.security_scope.cookie_token = Some(String::from("sid=abc\r\nX-Injected: 1"));
        assert_eq!(crlf.encode(), Err(HandoffError::InvalidHeaderValue));
    }

    #[test]
    fn security_rejects_non_http_schemes_and_embedded_credentials() {
        for forbidden in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:video/mp4;base64,AAAA",
            "blob:https://stream.example.com/uuid",
            "ftp://files.example.com/movie.mp4",
            "ws://stream.example.com/live",
        ] {
            assert_eq!(
                CinemaHandoffPayload::new(forbidden, StreamFormat::Progressive, 0),
                Err(HandoffError::ForbiddenScheme),
                "expected ForbiddenScheme for {forbidden}"
            );
        }

        // Embedded userinfo credentials in stream URL must be rejected.
        assert_eq!(
            CinemaHandoffPayload::new(
                "https://user:pass@stream.example.com/video.mp4",
                StreamFormat::Progressive,
                0,
            ),
            Err(HandoffError::InvalidUrl)
        );
    }

    #[test]
    fn decode_enforces_security_on_crafted_cross_origin_packet() {
        // Craft a syntactically valid SXCH packet with a valid checksum that
        // tries to smuggle a cross-origin cookie token; decode must reject it.
        let mut buf = Vec::new();
        buf.extend_from_slice(&SXCH_MAGIC);
        buf.push(SXCH_VERSION_V1);
        buf.push(FLAG_HAS_COOKIE_TOKEN);
        buf.push(StreamFormat::Dash.to_u8());
        buf.push(0);
        buf.extend_from_slice(&1_000u64.to_le_bytes()); // position_ms
        buf.extend_from_slice(&1_000u32.to_le_bytes()); // playback_rate_milli
        write_str(&mut buf, "https://evil.example.net/stream.mpd").unwrap();
        write_str(&mut buf, "Crafted").unwrap();
        buf.extend_from_slice(&0u16.to_le_bytes()); // 0 chapters
        write_str(&mut buf, "https://victim.example.com").unwrap();
        write_str(&mut buf, "auth=stolen_secret").unwrap();
        let crc = fnv1a_32(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());

        assert_eq!(
            decode_cinema_handoff(&buf),
            Err(HandoffError::CrossOriginTokenLeakage)
        );
    }
}
