// SPDX-License-Identifier: GPL-3.0-only
//! Qupid `SXCH` v1 Cinema Mode receiver, security verifier, and session hydrator
//! (`#![no_std]` + `alloc`).
//!
//! Decodes and security-verifies compact `SXCH` v1 binary handoff packets emitted by
//! Kaleidoscope (`crates/sex-web/src/cinema_handoff.rs`) and hydrates a
//! [`QupidCinemaSession`] with:
//! - Strict FNV-1a 32-bit integrity checking, HTTP(S)-only scheme enforcement, and
//!   origin-scoped `Referer` / cookie-token isolation (never leaked across origins).
//! - Instant `hls_dash::AbrController` initialization at the handed-off ABR variant
//!   for zero-rebuffer startup.
//! - Exact millisecond seek resume (`resume_pos_ms`, `playback_rate_milli` /
//!   `playback_rate`), chapter navigation, and active subtitle/audio track binding.
//! - `spatial_audio::SpatialDownmixer` configuration (Stereo / 5.1 / 7.1 + Bauer
//!   headphone crossfeed) inferred from the handed-off audio track/codecs or explicit
//!   receiver options.
//!
//! Compiles into Qupid (`x86_64-sex-app.json`) and is directly host-testable via
//! `rustc --edition=2021 --test apps/play/src/cinema_receiver.rs`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

#[cfg(test)]
#[path = "hls_dash.rs"]
mod hls_dash;

#[cfg(test)]
#[path = "spatial_audio.rs"]
mod spatial_audio;

#[cfg(not(test))]
use crate::hls_dash;
#[cfg(not(test))]
use crate::spatial_audio;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use hls_dash::{AbrConfig, AbrController, AbrVariant as HlsAbrVariant};
use spatial_audio::{ChannelLayout, CrossfeedPreset, SpatialConfig, SpatialDownmixer};

// ============================================================================
// SXCH v1 Wire Constants
// ============================================================================

/// 4-byte wire magic identifying a Kaleidoscope <-> Qupid Cinema Handoff packet.
pub const SXCH_MAGIC: [u8; 4] = *b"SXCH";

/// Supported binary wire protocol version (`SXCH` v1).
pub const SXCH_VERSION_V1: u8 = 1;

/// Maximum permitted `SXCH` packet size in bytes (64 KiB).
pub const MAX_SXCH_PACKET_BYTES: usize = 65_536;

/// Maximum number of chapters permitted in a single handoff packet.
pub const MAX_HANDOFF_CHAPTERS: usize = 1_024;

/// Sentinel duration indicating a live / unbounded stream.
pub const LIVE_DURATION_MS: u64 = u64::MAX;

/// Normal `1.0x` playback rate in thousandths.
pub const NORMAL_PLAYBACK_RATE_MILLI: u32 = 1_000;

/// Minimum `SXCH` v1 packet length:
/// 8B header + 8B pos + 4B rate + 2B url + 2B title + 2B chap_count + 2B origin + 4B checksum.
const MIN_SXCH_PACKET_BYTES: usize = 32;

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

/// Threshold (ms) into a chapter after which `prev_chapter` restarts the current chapter
/// instead of jumping to the preceding one.
const PREV_CHAPTER_RESTART_THRESHOLD_MS: u64 = 3_000;

// ============================================================================
// SXCH v1 Wire Types & Errors
// ============================================================================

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

/// Adaptive Bitrate (ABR) variant metadata carried inside an `SXCH` v1 packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffAbrVariant {
    /// Format/representation ID (e.g. YouTube `itag` or DASH representation index).
    pub quality_id: u32,
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub codecs: String,
}

impl HandoffAbrVariant {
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

    /// Converts this wire descriptor into an [`hls_dash::AbrVariant`] ladder rung.
    pub fn to_hls_dash_variant(&self) -> HlsAbrVariant {
        HlsAbrVariant {
            original_index: self.quality_id as usize,
            bandwidth_bps: (self.bitrate_bps as u64).max(1),
            width: self.width,
            height: self.height,
        }
    }
}

/// Chapter marker carried inside an `SXCH` v1 handoff packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaChapter {
    pub title: String,
    pub start_ms: u64,
}

impl CinemaChapter {
    pub fn new(title: impl Into<String>, start_ms: u64) -> Self {
        Self {
            title: title.into(),
            start_ms,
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

    /// Derives a credential-free [`HandoffSecurityScope`] directly from an HTTP(S) URL.
    pub fn for_stream_url(stream_url: &str) -> Result<Self, ReceiverError> {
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
    pub fn validate_for_stream(&self, stream_url: &str) -> Result<(), ReceiverError> {
        let stream_origin = parse_http_origin(stream_url)?;
        let scope_origin = parse_http_origin(&self.origin)?;

        if stream_origin != scope_origin {
            if self.cookie_token.is_some() {
                return Err(ReceiverError::CrossOriginTokenLeakage);
            }
            if self.referrer.is_some() {
                return Err(ReceiverError::CrossOriginReferrer);
            }
            return Err(ReceiverError::OriginMismatch);
        }

        if let Some(ref referrer) = self.referrer {
            if contains_header_control_chars(referrer) {
                return Err(ReceiverError::InvalidHeaderValue);
            }
            let ref_origin = parse_http_origin(referrer)?;
            if ref_origin != scope_origin {
                return Err(ReceiverError::CrossOriginReferrer);
            }
        }

        if let Some(ref token) = self.cookie_token {
            if token.is_empty() || contains_header_control_chars(token) {
                return Err(ReceiverError::InvalidHeaderValue);
            }
        }

        Ok(())
    }

    /// Returns origin-scoped HTTP headers (`Referer` and/or `Cookie`) authorized
    /// for `target_url`.
    ///
    /// Rejects non-HTTP(S) schemes immediately and NEVER emits `Referer` or
    /// `Cookie` if `target_url` resolves to a different origin than `self.origin`.
    pub fn authorized_headers_for(
        &self,
        target_url: &str,
    ) -> Result<Vec<(&'static str, String)>, ReceiverError> {
        let target_origin = parse_http_origin(target_url)?;
        let scope_origin = parse_http_origin(&self.origin)?;

        let mut headers = Vec::new();
        if target_origin != scope_origin {
            return Ok(headers);
        }
        if let Some(ref referrer) = self.referrer {
            headers.push(("Referer", referrer.clone()));
        }
        if let Some(ref token) = self.cookie_token {
            headers.push(("Cookie", token.clone()));
        }
        Ok(headers)
    }
}

/// Errors returned during `SXCH` v1 decoding, security verification, or session hydration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverError {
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

impl fmt::Display for ReceiverError {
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

/// Decoded `SXCH` v1 binary handoff packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxchPacket {
    pub stream_url: String,
    pub format: StreamFormat,
    pub title: String,
    pub abr_variant: Option<HandoffAbrVariant>,
    /// Exact playback position in milliseconds for zero-reseek handoff.
    pub position_ms: u64,
    /// Optional total duration in milliseconds (`None` or `Some(LIVE_DURATION_MS)` for live).
    pub duration_ms: Option<u64>,
    /// Playback rate in thousandths (`1000` = `1.0x`, `1500` = `1.5x`).
    pub playback_rate_milli: u32,
    /// Active subtitle/caption track identifier (e.g. `"en-us"`).
    pub active_subtitle_track: Option<String>,
    /// Active audio track identifier (e.g. `"en-5.1"`, `"en-atmos"`).
    pub active_audio_track: Option<String>,
    pub chapters: Vec<CinemaChapter>,
    pub security_scope: HandoffSecurityScope,
}

impl SxchPacket {
    /// Validates all security invariants and field constraints.
    pub fn validate(&self) -> Result<(), ReceiverError> {
        if self.playback_rate_milli == 0 {
            return Err(ReceiverError::InvalidPlaybackRate);
        }
        if let Some(dur) = self.duration_ms {
            if dur != LIVE_DURATION_MS && self.position_ms > dur {
                return Err(ReceiverError::PositionExceedsDuration);
            }
        }
        if self.chapters.len() > MAX_HANDOFF_CHAPTERS {
            return Err(ReceiverError::TooManyChapters);
        }
        self.security_scope.validate_for_stream(&self.stream_url)?;
        Ok(())
    }

    /// Validates and serializes this packet into a wire-compatible `SXCH` v1 buffer.
    pub fn encode(&self) -> Result<Vec<u8>, ReceiverError> {
        encode_sxch_v1(self)
    }

    /// Decodes and security-verifies an `SXCH` v1 binary packet.
    pub fn decode(bytes: &[u8]) -> Result<Self, ReceiverError> {
        decode_sxch_v1(bytes)
    }
}

// ============================================================================
// Standalone SXCH v1 Decoder & Encoder
// ============================================================================

/// Decodes and security-verifies a standalone `SXCH` v1 binary packet.
pub fn decode_sxch_v1(bytes: &[u8]) -> Result<SxchPacket, ReceiverError> {
    if bytes.len() < MIN_SXCH_PACKET_BYTES {
        return Err(ReceiverError::TruncatedPacket);
    }
    if bytes.len() > MAX_SXCH_PACKET_BYTES {
        return Err(ReceiverError::PacketTooLarge);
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
        return Err(ReceiverError::ChecksumMismatch);
    }

    let mut cur = Cursor::new(body);
    let magic = cur.read_array::<4>()?;
    if magic != SXCH_MAGIC {
        return Err(ReceiverError::InvalidMagic);
    }
    let version = cur.read_u8()?;
    if version != SXCH_VERSION_V1 {
        return Err(ReceiverError::UnsupportedVersion(version));
    }
    let flags = cur.read_u8()?;
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(ReceiverError::InvalidFlags);
    }
    let fmt_byte = cur.read_u8()?;
    let format =
        StreamFormat::from_u8(fmt_byte).ok_or(ReceiverError::InvalidStreamFormat(fmt_byte))?;
    let reserved = cur.read_u8()?;
    if reserved != 0 {
        return Err(ReceiverError::InvalidFlags);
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
        Some(HandoffAbrVariant {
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
        return Err(ReceiverError::TooManyChapters);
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
        return Err(ReceiverError::TrailingBytes);
    }

    let packet = SxchPacket {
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
    packet.validate()?;
    Ok(packet)
}

/// Validates and serializes an [`SxchPacket`] into a wire-compatible `SXCH` v1 buffer.
pub fn encode_sxch_v1(packet: &SxchPacket) -> Result<Vec<u8>, ReceiverError> {
    packet.validate()?;

    let mut flags = 0u8;
    if packet.abr_variant.is_some() {
        flags |= FLAG_HAS_ABR_VARIANT;
    }
    if packet.active_subtitle_track.is_some() {
        flags |= FLAG_HAS_SUBTITLE_TRACK;
    }
    if packet.active_audio_track.is_some() {
        flags |= FLAG_HAS_AUDIO_TRACK;
    }
    if packet.security_scope.referrer.is_some() {
        flags |= FLAG_HAS_REFERRER;
    }
    if packet.security_scope.cookie_token.is_some() {
        flags |= FLAG_HAS_COOKIE_TOKEN;
    }
    if packet.duration_ms.is_some() {
        flags |= FLAG_HAS_DURATION;
    }

    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&SXCH_MAGIC);
    buf.push(SXCH_VERSION_V1);
    buf.push(flags);
    buf.push(packet.format.to_u8());
    buf.push(0u8); // reserved

    buf.extend_from_slice(&packet.position_ms.to_le_bytes());
    if let Some(dur) = packet.duration_ms {
        buf.extend_from_slice(&dur.to_le_bytes());
    }
    buf.extend_from_slice(&packet.playback_rate_milli.to_le_bytes());

    write_str(&mut buf, &packet.stream_url)?;
    write_str(&mut buf, &packet.title)?;

    if let Some(ref abr) = packet.abr_variant {
        buf.extend_from_slice(&abr.quality_id.to_le_bytes());
        buf.extend_from_slice(&abr.width.to_le_bytes());
        buf.extend_from_slice(&abr.height.to_le_bytes());
        buf.extend_from_slice(&abr.bitrate_bps.to_le_bytes());
        write_str(&mut buf, &abr.codecs)?;
    }

    if let Some(ref sub) = packet.active_subtitle_track {
        write_str(&mut buf, sub)?;
    }
    if let Some(ref audio) = packet.active_audio_track {
        write_str(&mut buf, audio)?;
    }

    let chapter_count =
        u16::try_from(packet.chapters.len()).map_err(|_| ReceiverError::TooManyChapters)?;
    buf.extend_from_slice(&chapter_count.to_le_bytes());
    for ch in &packet.chapters {
        buf.extend_from_slice(&ch.start_ms.to_le_bytes());
        write_str(&mut buf, &ch.title)?;
    }

    write_str(&mut buf, &packet.security_scope.origin)?;
    if let Some(ref referrer) = packet.security_scope.referrer {
        write_str(&mut buf, referrer)?;
    }
    if let Some(ref cookie_token) = packet.security_scope.cookie_token {
        write_str(&mut buf, cookie_token)?;
    }

    let checksum = fnv1a_32(&buf);
    buf.extend_from_slice(&checksum.to_le_bytes());

    if buf.len() > MAX_SXCH_PACKET_BYTES {
        return Err(ReceiverError::PacketTooLarge);
    }
    Ok(buf)
}

// ============================================================================
// Qupid Cinema Session Hydration
// ============================================================================

/// Target Qupid presentation mode for an incoming Cinema handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CinemaDisplayMode {
    /// Dedicated borderless Cinema / Theater Mode window.
    CinemaFullscreen,
    /// Floating Picture-in-Picture overlay window.
    PictureInPicture,
}

/// Spatial audio output preferences applied during Cinema session hydration.
#[derive(Clone, Copy, Debug)]
pub struct CinemaReceiverOptions {
    /// Output audio sample rate in Hz (default: `48_000`).
    pub audio_sample_rate: u32,
    /// Optional explicit channel layout override. When `None`, the receiver infers
    /// Stereo / 5.1 / 7.1 from `active_audio_track` and `abr_variant.codecs`.
    pub layout_override: Option<ChannelLayout>,
    /// Headphone crossfeed preset applied when playing Stereo content over headphones.
    pub headphone_crossfeed: CrossfeedPreset,
    /// ABR controller policy applied to the hydrated stream.
    pub abr_config: AbrConfig,
    /// Initial display mode (Cinema Fullscreen or PiP).
    pub display_mode: CinemaDisplayMode,
}

impl Default for CinemaReceiverOptions {
    fn default() -> Self {
        Self {
            audio_sample_rate: 48_000,
            layout_override: None,
            headphone_crossfeed: CrossfeedPreset::Default,
            abr_config: AbrConfig::default(),
            display_mode: CinemaDisplayMode::CinemaFullscreen,
        }
    }
}

/// Hydrated Qupid playback session initialized from a verified `SXCH` v1 handoff packet.
///
/// Holds all state needed for instant zero-rebuffer PiP / Cinema Mode playback:
/// - `abr`: [`hls_dash::AbrController`] pre-warmed at the handed-off ABR variant
/// - `resume_pos_ms` / `current_pos_ms` / `playback_rate`: exact-ms resume & rate
/// - `chapters` / `active_subtitle_track` / `active_audio_track`
/// - `spatial_downmixer`: [`spatial_audio::SpatialDownmixer`] configured for Stereo/5.1/7.1
///   plus Bauer headphone crossfeed
/// - `security_scope`: origin-scoped `Referer` & cookie-token isolation
#[derive(Clone, Debug)]
pub struct QupidCinemaSession {
    pub stream_url: String,
    pub format: StreamFormat,
    pub title: String,
    /// Exact millisecond seek target handed off from Kaleidoscope.
    pub resume_pos_ms: u64,
    /// Current playback cursor in milliseconds (initialized to `resume_pos_ms`).
    pub current_pos_ms: u64,
    /// Total finite duration in milliseconds, or `None` / `Some(LIVE_DURATION_MS)` for live.
    pub duration_ms: Option<u64>,
    /// Playback speed in thousandths (`1000` = `1.0x`).
    pub playback_rate_milli: u32,
    /// Playback speed as floating-point multiplier (`1.0` = normal).
    pub playback_rate: f32,
    pub active_subtitle_track: Option<String>,
    pub active_audio_track: Option<String>,
    pub chapters: Vec<CinemaChapter>,
    pub security_scope: HandoffSecurityScope,
    pub handed_off_variant: Option<HandoffAbrVariant>,
    pub display_mode: CinemaDisplayMode,
    abr: Option<AbrController>,
    spatial_downmixer: SpatialDownmixer,
    auto_audio_layout: bool,
    headphone_crossfeed: CrossfeedPreset,
}

impl QupidCinemaSession {
    /// Decodes, security-verifies, and hydrates a [`QupidCinemaSession`] directly
    /// from raw `SXCH` v1 wire bytes.
    pub fn from_sxch_bytes(
        bytes: &[u8],
        options: CinemaReceiverOptions,
    ) -> Result<Self, ReceiverError> {
        let packet = decode_sxch_v1(bytes)?;
        Self::from_packet(packet, options)
    }

    /// Hydrates a [`QupidCinemaSession`] from an [`SxchPacket`] after re-verifying
    /// all security and timing invariants.
    pub fn from_packet(
        packet: SxchPacket,
        options: CinemaReceiverOptions,
    ) -> Result<Self, ReceiverError> {
        packet.validate()?;

        // 1. Initialize ABR controller at the handed-off variant and prime EWMA throughput
        //    so Qupid resumes at the exact negotiated rung with zero downswitch/rebuffer.
        let abr = packet.abr_variant.as_ref().and_then(|handed_off| {
            let rung = handed_off.to_hls_dash_variant();
            let mut ctrl = AbrController::new(&[rung], options.abr_config)?;
            prime_abr_for_variant(&mut ctrl, rung.bandwidth_bps, options.abr_config.safety_factor);
            Some(ctrl)
        });

        // 2. Sort chapters by `start_ms` ascending (stable sort preserves original tie order).
        let mut chapters = packet.chapters;
        chapters.sort_by_key(|c| c.start_ms);

        // 3. Bind SpatialDownmixer layout (Stereo / 5.1 / 7.1) and headphone crossfeed.
        let inferred_layout = infer_channel_layout(
            packet.active_audio_track.as_deref(),
            packet.abr_variant.as_ref().map(|v| v.codecs.as_str()),
        );
        let layout = options.layout_override.unwrap_or(inferred_layout);
        let mut spatial_cfg = SpatialConfig::new(options.audio_sample_rate.max(8_000), layout);
        spatial_cfg.crossfeed = match layout {
            ChannelLayout::Stereo => options.headphone_crossfeed,
            // Multichannel 5.1 / 7.1 already runs full Woodworth ITD + ILD binaural downmix.
            ChannelLayout::Surround51 | ChannelLayout::Surround71 => CrossfeedPreset::Off,
        };
        let spatial_downmixer = SpatialDownmixer::new(spatial_cfg);

        let playback_rate = (packet.playback_rate_milli as f32) / 1_000.0;

        Ok(Self {
            stream_url: packet.stream_url,
            format: packet.format,
            title: packet.title,
            resume_pos_ms: packet.position_ms,
            current_pos_ms: packet.position_ms,
            duration_ms: packet.duration_ms,
            playback_rate_milli: packet.playback_rate_milli,
            playback_rate,
            active_subtitle_track: packet.active_subtitle_track,
            active_audio_track: packet.active_audio_track,
            chapters,
            security_scope: packet.security_scope,
            handed_off_variant: packet.abr_variant,
            display_mode: options.display_mode,
            abr,
            spatial_downmixer,
            auto_audio_layout: options.layout_override.is_none(),
            headphone_crossfeed: options.headphone_crossfeed,
        })
    }

    /// True if this session represents a live or unbounded stream.
    pub fn is_live(&self) -> bool {
        matches!(self.duration_ms, None | Some(LIVE_DURATION_MS))
    }

    /// True when the session has a hydrated ABR controller primed at the handed-off rung
    /// (or is a direct progressive stream ready for immediate byte-range resume).
    pub fn is_zero_rebuffer_ready(&self) -> bool {
        match self.format {
            StreamFormat::Progressive => true,
            StreamFormat::Hls | StreamFormat::Dash => self
                .abr
                .as_ref()
                .map(|ctrl| ctrl.estimated_bandwidth_bps() > 0.0)
                .unwrap_or(false),
        }
    }

    /// Returns the active [`hls_dash::AbrController`], if initialized.
    pub fn abr_controller(&self) -> Option<&AbrController> {
        self.abr.as_ref()
    }

    /// Returns a mutable handle to the [`hls_dash::AbrController`], if initialized.
    pub fn abr_controller_mut(&mut self) -> Option<&mut AbrController> {
        self.abr.as_mut()
    }

    /// Returns the currently active ABR variant from the hydrated controller.
    pub fn current_abr_variant(&self) -> Option<HlsAbrVariant> {
        self.abr.as_ref().map(AbrController::current_variant)
    }

    /// Returns the active [`spatial_audio::SpatialDownmixer`].
    pub fn spatial_downmixer(&self) -> &SpatialDownmixer {
        &self.spatial_downmixer
    }

    /// Returns a mutable handle to the [`spatial_audio::SpatialDownmixer`].
    pub fn spatial_downmixer_mut(&mut self) -> &mut SpatialDownmixer {
        &mut self.spatial_downmixer
    }

    /// Seeks to `target_ms`, clamping to finite stream duration if known.
    pub fn seek_ms(&mut self, target_ms: u64) -> u64 {
        let clamped = match self.duration_ms {
            Some(dur) if dur != LIVE_DURATION_MS => target_ms.min(dur),
            _ => target_ms,
        };
        self.current_pos_ms = clamped;
        clamped
    }

    /// Advances playback position by `wall_elapsed_ms` scaled by `playback_rate_milli`.
    pub fn advance_playback_ms(&mut self, wall_elapsed_ms: u64) -> u64 {
        let scaled = ((wall_elapsed_ms as u128)
            .saturating_mul(self.playback_rate_milli as u128)
            / 1_000u128) as u64;
        let next = self.current_pos_ms.saturating_add(scaled);
        self.seek_ms(next)
    }

    /// Updates playback speed in thousandths (`1000` = `1.0x`), rejecting `0`.
    pub fn set_playback_rate_milli(&mut self, rate_milli: u32) -> Result<(), ReceiverError> {
        if rate_milli == 0 {
            return Err(ReceiverError::InvalidPlaybackRate);
        }
        self.playback_rate_milli = rate_milli;
        self.playback_rate = (rate_milli as f32) / 1_000.0;
        Ok(())
    }

    /// Returns the index of the chapter active at `self.current_pos_ms`.
    pub fn current_chapter_index(&self) -> Option<usize> {
        if self.chapters.is_empty() {
            return None;
        }
        let mut active = None;
        for (i, ch) in self.chapters.iter().enumerate() {
            if ch.start_ms <= self.current_pos_ms {
                active = Some(i);
            } else {
                break;
            }
        }
        active
    }

    /// Returns the chapter active at `self.current_pos_ms`.
    pub fn current_chapter(&self) -> Option<&CinemaChapter> {
        self.current_chapter_index().map(|i| &self.chapters[i])
    }

    /// Advances playback to the start of the next chapter, if one exists.
    pub fn next_chapter(&mut self) -> Option<&CinemaChapter> {
        let next_idx = match self.current_chapter_index() {
            Some(i) if i + 1 < self.chapters.len() => i + 1,
            None if !self.chapters.is_empty() => 0,
            _ => return None,
        };
        let target_ms = self.chapters[next_idx].start_ms;
        self.seek_ms(target_ms);
        Some(&self.chapters[next_idx])
    }

    /// Jumps to the previous chapter (or restarts the current chapter if playback is
    /// more than 3 seconds past its start timestamp).
    pub fn prev_chapter(&mut self) -> Option<&CinemaChapter> {
        let cur_idx = self.current_chapter_index()?;
        let cur_start = self.chapters[cur_idx].start_ms;
        let target_idx = if self.current_pos_ms.saturating_sub(cur_start)
            > PREV_CHAPTER_RESTART_THRESHOLD_MS
            || cur_idx == 0
        {
            cur_idx
        } else {
            cur_idx - 1
        };
        let target_ms = self.chapters[target_idx].start_ms;
        self.seek_ms(target_ms);
        Some(&self.chapters[target_idx])
    }

    /// Jumps directly to chapter `index` and seeks `current_pos_ms` to its `start_ms`.
    pub fn jump_to_chapter(&mut self, index: usize) -> Option<&CinemaChapter> {
        let target_ms = self.chapters.get(index)?.start_ms;
        self.seek_ms(target_ms);
        self.chapters.get(index)
    }

    /// Updates the active subtitle track ID (`None` disables subtitles).
    pub fn set_subtitle_track(&mut self, track: Option<String>) {
        self.active_subtitle_track = track;
    }

    /// Updates the active audio track ID and refreshes the [`SpatialDownmixer`] layout
    /// when automatic layout inference is enabled.
    pub fn set_audio_track(&mut self, track: Option<String>) {
        self.active_audio_track = track;
        if self.auto_audio_layout {
            let layout = infer_channel_layout(
                self.active_audio_track.as_deref(),
                self.handed_off_variant.as_ref().map(|v| v.codecs.as_str()),
            );
            self.apply_spatial_layout(layout);
        }
    }

    /// Explicitly sets the multichannel layout on the [`SpatialDownmixer`].
    pub fn set_audio_layout(&mut self, layout: ChannelLayout) {
        self.auto_audio_layout = false;
        self.apply_spatial_layout(layout);
    }

    /// Updates the Bauer headphone crossfeed preset (active for Stereo playback).
    pub fn set_headphone_crossfeed(&mut self, preset: CrossfeedPreset) {
        self.headphone_crossfeed = preset;
        if self.spatial_downmixer.config().layout == ChannelLayout::Stereo {
            self.spatial_downmixer.set_crossfeed(preset);
        }
    }

    /// Switches between Cinema Fullscreen and Picture-in-Picture display modes.
    pub fn set_display_mode(&mut self, mode: CinemaDisplayMode) {
        self.display_mode = mode;
    }

    /// Returns origin-scoped HTTP headers (`Referer`, `Cookie`) permitted for `target_url`.
    /// Cross-origin URLs receive an empty header list; non-HTTP(S) URLs return an error.
    pub fn authorized_headers_for(
        &self,
        target_url: &str,
    ) -> Result<Vec<(&'static str, String)>, ReceiverError> {
        self.security_scope.authorized_headers_for(target_url)
    }

    /// Downmixes a single interleaved audio frame through the configured [`SpatialDownmixer`].
    #[inline]
    pub fn downmix_frame(&mut self, input: &[f32]) -> [f32; 2] {
        self.spatial_downmixer.process_frame(input)
    }

    /// Downmixes a batch of interleaved frames into stereo `[L, R, ...]`.
    pub fn downmix_interleaved(&mut self, input: &[f32], output_stereo: &mut [f32]) -> usize {
        self.spatial_downmixer
            .process_interleaved(input, output_stereo)
    }

    fn apply_spatial_layout(&mut self, layout: ChannelLayout) {
        self.spatial_downmixer.set_layout(layout);
        let cf = match layout {
            ChannelLayout::Stereo => self.headphone_crossfeed,
            ChannelLayout::Surround51 | ChannelLayout::Surround71 => CrossfeedPreset::Off,
        };
        self.spatial_downmixer.set_crossfeed(cf);
    }
}

/// Infers [`spatial_audio::ChannelLayout`] from an audio track identifier and/or codec string.
pub fn infer_channel_layout(audio_track: Option<&str>, codecs: Option<&str>) -> ChannelLayout {
    if let Some(track) = audio_track {
        if let Some(layout) = match_layout_hint(track) {
            return layout;
        }
    }
    if let Some(codec_str) = codecs {
        if let Some(layout) = match_layout_hint(codec_str) {
            return layout;
        }
    }
    ChannelLayout::Stereo
}

fn match_layout_hint(s: &str) -> Option<ChannelLayout> {
    let lower = s.to_ascii_lowercase();
    if lower.contains("7.1")
        || lower.contains("7_1")
        || lower.contains("atmos")
        || lower.contains("ec-3+joc")
        || lower.contains("truehd")
        || lower.contains("dts-hd")
        || lower.contains("dtshd")
        || lower.contains("8ch")
    {
        return Some(ChannelLayout::Surround71);
    }
    if lower.contains("5.1")
        || lower.contains("5_1")
        || lower.contains("ac-3")
        || lower.contains("ac3")
        || lower.contains("ec-3")
        || lower.contains("eac3")
        || lower.contains("dd+")
        || lower.contains("dts")
        || lower.contains("6ch")
        || lower.contains("surround")
    {
        return Some(ChannelLayout::Surround51);
    }
    None
}

/// Seeds the ABR controller's EWMA estimator so `effective_bps >= bitrate_bps` on frame 0.
fn prime_abr_for_variant(ctrl: &mut AbrController, bitrate_bps: u64, safety_factor: f32) {
    let sf = (safety_factor as f64).clamp(0.1, 1.0);
    // Prime with a small 10% margin above `bitrate_bps / safety_factor` over a 1-second window.
    let target_ewma_bps = ((bitrate_bps as f64) / sf) * 1.10;
    let bytes_1s = ((target_ewma_bps / 8.0) as u64).max(1);
    ctrl.record_sample(bytes_1s, 1_000);
}

// ============================================================================
// Origin Parser, Checksum & Wire Cursor Helpers
// ============================================================================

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
fn parse_http_origin(url: &str) -> Result<ParsedOrigin, ReceiverError> {
    if url.is_empty() || contains_url_control_or_space(url) {
        return Err(ReceiverError::InvalidUrl);
    }
    let Some(colon) = url.find(':') else {
        return Err(ReceiverError::InvalidUrl);
    };
    let scheme = &url[..colon];
    let rest_after_colon = &url[colon + 1..];

    let is_https = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else {
        return Err(ReceiverError::ForbiddenScheme);
    };

    let Some(after_slashes) = rest_after_colon.strip_prefix("//") else {
        return Err(ReceiverError::InvalidUrl);
    };

    let authority_end = after_slashes
        .find(['/', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(ReceiverError::InvalidUrl);
    }

    let default_port = if is_https { 443 } else { 80 };
    let (host_raw, port) = if authority.starts_with('[') {
        // IPv6 literal: [::1] or [::1]:8080
        let Some(close) = authority.find(']') else {
            return Err(ReceiverError::InvalidUrl);
        };
        let host_part = &authority[..=close];
        if host_part.len() <= 2 {
            return Err(ReceiverError::InvalidUrl);
        }
        let remainder = &authority[close + 1..];
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(p_str) = remainder.strip_prefix(':') {
            parse_port(p_str)?
        } else {
            return Err(ReceiverError::InvalidUrl);
        };
        (host_part, port)
    } else if let Some(p_colon) = authority.rfind(':') {
        let host_part = &authority[..p_colon];
        let port_part = &authority[p_colon + 1..];
        (host_part, parse_port(port_part)?)
    } else {
        (authority, default_port)
    };

    if host_raw.is_empty() || (host_raw.contains(':') && !host_raw.starts_with('[')) {
        return Err(ReceiverError::InvalidUrl);
    }

    Ok(ParsedOrigin {
        is_https,
        host: host_raw.to_ascii_lowercase(),
        port,
    })
}

fn parse_port(s: &str) -> Result<u16, ReceiverError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ReceiverError::InvalidUrl);
    }
    let port = s.parse::<u16>().map_err(|_| ReceiverError::InvalidUrl)?;
    if port == 0 {
        return Err(ReceiverError::InvalidUrl);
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

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), ReceiverError> {
    let len = u16::try_from(s.len()).map_err(|_| ReceiverError::FieldTooLong)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

/// FNV-1a 32-bit checksum matching `crates/sex-web/src/cinema_handoff.rs`.
#[inline]
pub fn fnv1a_32(data: &[u8]) -> u32 {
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

    fn read_slice(&mut self, n: usize) -> Result<&'a [u8], ReceiverError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ReceiverError::TruncatedPacket)?;
        if end > self.data.len() {
            return Err(ReceiverError::TruncatedPacket);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], ReceiverError> {
        let slice = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, ReceiverError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ReceiverError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, ReceiverError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, ReceiverError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str(&mut self) -> Result<String, ReceiverError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| ReceiverError::InvalidUtf8)?;
        Ok(s.to_string())
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn sample_packet() -> SxchPacket {
        SxchPacket {
            stream_url: String::from("https://stream.example.com:443/live/master.m3u8?hd=1"),
            format: StreamFormat::Hls,
            title: String::from("4K HDR Demo Stream"),
            abr_variant: Some(HandoffAbrVariant::new(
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
    fn sxch_v1_decode_roundtrip_and_checksum_verification() {
        let packet = sample_packet();
        let bytes = encode_sxch_v1(&packet).expect("valid packet encodes");

        assert_eq!(&bytes[..4], &SXCH_MAGIC);
        assert_eq!(bytes[4], SXCH_VERSION_V1);
        assert_eq!(bytes[6], StreamFormat::Hls.to_u8());

        let decoded = decode_sxch_v1(&bytes).expect("valid packet decodes");
        assert_eq!(decoded, packet);

        // Single-bit corruption anywhere in body -> ChecksumMismatch.
        let mut corrupted = bytes.clone();
        corrupted[10] ^= 0x80;
        assert_eq!(decode_sxch_v1(&corrupted), Err(ReceiverError::ChecksumMismatch));

        // Truncated input -> TruncatedPacket.
        assert_eq!(decode_sxch_v1(&bytes[..20]), Err(ReceiverError::TruncatedPacket));

        // Bad magic with recomputed checksum -> InvalidMagic.
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'Z';
        let body_len = bad_magic.len() - 4;
        let crc = fnv1a_32(&bad_magic[..body_len]).to_le_bytes();
        bad_magic[body_len..].copy_from_slice(&crc);
        assert_eq!(decode_sxch_v1(&bad_magic), Err(ReceiverError::InvalidMagic));

        // Unsupported version with recomputed checksum -> UnsupportedVersion(2).
        let mut bad_ver = bytes.clone();
        bad_ver[4] = 2;
        let crc = fnv1a_32(&bad_ver[..body_len]).to_le_bytes();
        bad_ver[body_len..].copy_from_slice(&crc);
        assert_eq!(
            decode_sxch_v1(&bad_ver),
            Err(ReceiverError::UnsupportedVersion(2))
        );

        // Unknown flag bit with recomputed checksum -> InvalidFlags.
        let mut bad_flags = bytes;
        bad_flags[5] |= 1 << 7;
        let crc = fnv1a_32(&bad_flags[..body_len]).to_le_bytes();
        bad_flags[body_len..].copy_from_slice(&crc);
        assert_eq!(decode_sxch_v1(&bad_flags), Err(ReceiverError::InvalidFlags));
    }

    #[test]
    fn security_rejects_non_http_schemes_and_cross_origin_token_or_referrer() {
        // Non-HTTP(S) schemes rejected on packet validation and raw crafted decode.
        for forbidden in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:video/mp4;base64,AAAA",
            "blob:https://stream.example.com/uuid",
            "ftp://files.example.com/movie.mp4",
            "ws://stream.example.com/live",
        ] {
            assert_eq!(
                HandoffSecurityScope::for_stream_url(forbidden),
                Err(ReceiverError::ForbiddenScheme),
                "expected ForbiddenScheme for {forbidden}"
            );
        }

        // Embedded userinfo credentials rejected.
        assert_eq!(
            HandoffSecurityScope::for_stream_url("https://user:pass@stream.example.com/v.mp4"),
            Err(ReceiverError::InvalidUrl)
        );

        // Crafted wire packet with valid checksum attempting cross-origin cookie token leakage.
        let mut buf = Vec::new();
        buf.extend_from_slice(&SXCH_MAGIC);
        buf.push(SXCH_VERSION_V1);
        buf.push(FLAG_HAS_COOKIE_TOKEN);
        buf.push(StreamFormat::Dash.to_u8());
        buf.push(0);
        buf.extend_from_slice(&1_000u64.to_le_bytes());
        buf.extend_from_slice(&1_000u32.to_le_bytes());
        write_str(&mut buf, "https://evil.example.net/stream.mpd").unwrap();
        write_str(&mut buf, "Crafted").unwrap();
        buf.extend_from_slice(&0u16.to_le_bytes());
        write_str(&mut buf, "https://victim.example.com").unwrap();
        write_str(&mut buf, "auth=stolen_secret").unwrap();
        let crc = fnv1a_32(&buf);
        buf.extend_from_slice(&crc.to_le_bytes());

        assert_eq!(
            QupidCinemaSession::from_sxch_bytes(&buf, CinemaReceiverOptions::default()).unwrap_err(),
            ReceiverError::CrossOriginTokenLeakage
        );

        // Cross-origin referrer without cookie token rejected.
        let mut bad_ref = sample_packet();
        bad_ref.security_scope.cookie_token = None;
        bad_ref.security_scope.referrer = Some(String::from("https://other.example.org/embed"));
        assert_eq!(
            QupidCinemaSession::from_packet(bad_ref, CinemaReceiverOptions::default()).unwrap_err(),
            ReceiverError::CrossOriginReferrer
        );

        // Scheme downgrade (HTTPS token -> HTTP stream) rejected.
        let mut downgrade = sample_packet();
        downgrade.stream_url = String::from("http://stream.example.com/live/master.m3u8");
        assert_eq!(
            QupidCinemaSession::from_packet(downgrade, CinemaReceiverOptions::default()).unwrap_err(),
            ReceiverError::CrossOriginTokenLeakage
        );

        // CRLF header injection rejected.
        let mut crlf = sample_packet();
        crlf.security_scope.cookie_token = Some(String::from("sid=abc\r\nX-Injected: 1"));
        assert_eq!(
            QupidCinemaSession::from_packet(crlf, CinemaReceiverOptions::default()).unwrap_err(),
            ReceiverError::InvalidHeaderValue
        );
    }

    #[test]
    fn hydrate_abr_variant_exact_ms_seek_and_origin_scoped_headers() {
        let packet = sample_packet();
        let wire = packet.encode().unwrap();
        let mut opts = CinemaReceiverOptions::default();
        opts.display_mode = CinemaDisplayMode::PictureInPicture;

        let mut session = QupidCinemaSession::from_sxch_bytes(&wire, opts).unwrap();

        // Exact millisecond resume + playback rate.
        assert_eq!(session.resume_pos_ms, 1_234_567);
        assert_eq!(session.current_pos_ms, 1_234_567);
        assert_eq!(session.playback_rate_milli, 1_250);
        assert!((session.playback_rate - 1.25).abs() < 1e-6);
        assert_eq!(session.display_mode, CinemaDisplayMode::PictureInPicture);
        assert!(!session.is_live());
        assert!(session.is_zero_rebuffer_ready());

        // Active tracks preserved.
        assert_eq!(session.active_subtitle_track.as_deref(), Some("en-us"));
        assert_eq!(session.active_audio_track.as_deref(), Some("en-atmos"));

        // ABR controller hydrated at exact handed-off variant & primed for zero-rebuffer start.
        let abr_var = session.current_abr_variant().expect("ABR variant present");
        assert_eq!(abr_var.original_index, 313);
        assert_eq!(abr_var.width, 3840);
        assert_eq!(abr_var.height, 2160);
        assert_eq!(abr_var.bandwidth_bps, 24_500_000);

        let sel = session.abr_controller_mut().unwrap().select(12_000);
        assert!(!sel.changed);
        assert_eq!(sel.reason, hls_dash::AbrReason::Steady);
        assert_eq!(sel.variant.bandwidth_bps, 24_500_000);

        // Advancing 1000 ms wall time at 1.25x advances position by 1250 ms.
        assert_eq!(session.advance_playback_ms(1_000), 1_235_817);
        // Seeking past finite duration clamps to duration_ms.
        assert_eq!(session.seek_ms(9_999_999), 3_600_000);

        // Origin-scoped headers emitted ONLY for same-origin URLs, never cross-origin.
        let same_origin_hdrs = session
            .authorized_headers_for("https://stream.example.com/segments/seg01.m4s")
            .unwrap();
        assert_eq!(same_origin_hdrs.len(), 2);
        assert_eq!(same_origin_hdrs[0].0, "Referer");
        assert_eq!(same_origin_hdrs[1].0, "Cookie");

        let cross_origin_hdrs = session
            .authorized_headers_for("https://cdn.other-domain.example/segments/seg01.m4s")
            .unwrap();
        assert!(
            cross_origin_hdrs.is_empty(),
            "cross-origin fetch must never receive Referer or Cookie"
        );
        assert_eq!(
            session.authorized_headers_for("file:///tmp/secret"),
            Err(ReceiverError::ForbiddenScheme)
        );
    }

    #[test]
    fn chapter_navigation_sorts_and_traverses_boundaries() {
        let mut packet = sample_packet();
        // Deliberately supply chapters out of order to verify sorting on hydration.
        packet.chapters = vec![
            CinemaChapter::new("Credits", 3_400_000),
            CinemaChapter::new("Intro", 0),
            CinemaChapter::new("Cinema Mode Showcase", 120_000),
        ];
        packet.position_ms = 125_000; // 5 seconds into "Cinema Mode Showcase"

        let mut session =
            QupidCinemaSession::from_packet(packet, CinemaReceiverOptions::default()).unwrap();

        assert_eq!(session.current_chapter_index(), Some(1));
        assert_eq!(
            session.current_chapter().unwrap().title,
            "Cinema Mode Showcase"
        );

        // More than 3 s into chapter 1 -> prev_chapter restarts chapter 1 at 120_000 ms.
        let restarted = session.prev_chapter().unwrap();
        assert_eq!(restarted.title, "Cinema Mode Showcase");
        assert_eq!(session.current_pos_ms, 120_000);

        // Now at exact start of chapter 1 -> prev_chapter jumps to chapter 0 ("Intro").
        let prev = session.prev_chapter().unwrap();
        assert_eq!(prev.title, "Intro");
        assert_eq!(session.current_pos_ms, 0);

        // next_chapter advances to chapter 1, then chapter 2, then returns None at end.
        assert_eq!(session.next_chapter().unwrap().title, "Cinema Mode Showcase");
        assert_eq!(session.current_pos_ms, 120_000);
        assert_eq!(session.next_chapter().unwrap().title, "Credits");
        assert_eq!(session.current_pos_ms, 3_400_000);
        assert!(session.next_chapter().is_none());

        // Direct chapter jump.
        assert_eq!(session.jump_to_chapter(0).unwrap().title, "Intro");
        assert_eq!(session.current_pos_ms, 0);
        assert!(session.jump_to_chapter(99).is_none());
    }

    #[test]
    fn spatial_audio_profile_binding_stereo_51_71_and_crossfeed() {
        // 1. Atmos / 7.1 audio track -> Surround71 with binaural downmix (crossfeed Off).
        let mut p71 = sample_packet();
        p71.active_audio_track = Some(String::from("en-atmos"));
        let mut s71 =
            QupidCinemaSession::from_packet(p71, CinemaReceiverOptions::default()).unwrap();
        assert_eq!(
            s71.spatial_downmixer().config().layout,
            ChannelLayout::Surround71
        );
        assert_eq!(
            s71.spatial_downmixer().config().crossfeed,
            CrossfeedPreset::Off
        );
        let [l71, r71] = s71.downmix_frame(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(l71.is_finite() && r71.is_finite() && (l71 - r71).abs() < 1e-5);

        // 2. 5.1 track (or AC-3/EC-3 codec) -> Surround51.
        let mut p51 = sample_packet();
        p51.active_audio_track = Some(String::from("en-5.1"));
        let s51 = QupidCinemaSession::from_packet(p51, CinemaReceiverOptions::default()).unwrap();
        assert_eq!(
            s51.spatial_downmixer().config().layout,
            ChannelLayout::Surround51
        );

        // 3. Stereo track -> Stereo + Bauer headphone crossfeed enabled by default.
        let mut p20 = sample_packet();
        p20.active_audio_track = Some(String::from("en-stereo"));
        p20.abr_variant = Some(HandoffAbrVariant::new(
            140,
            1920,
            1080,
            4_500_000,
            "avc1.640028,mp4a.40.2",
        ));
        let mut s20 =
            QupidCinemaSession::from_packet(p20, CinemaReceiverOptions::default()).unwrap();
        assert_eq!(
            s20.spatial_downmixer().config().layout,
            ChannelLayout::Stereo
        );
        assert_eq!(
            s20.spatial_downmixer().config().crossfeed,
            CrossfeedPreset::Default
        );

        // Switching audio track at runtime to 5.1 updates downmixer layout automatically.
        s20.set_audio_track(Some(String::from("jp-5.1-eac3")));
        assert_eq!(
            s20.spatial_downmixer().config().layout,
            ChannelLayout::Surround51
        );
        assert_eq!(
            s20.spatial_downmixer().config().crossfeed,
            CrossfeedPreset::Off
        );

        // Explicit layout override + custom crossfeed preset.
        s20.set_audio_layout(ChannelLayout::Stereo);
        s20.set_headphone_crossfeed(CrossfeedPreset::Cmoy);
        assert_eq!(
            s20.spatial_downmixer().config().layout,
            ChannelLayout::Stereo
        );
        assert_eq!(
            s20.spatial_downmixer().config().crossfeed,
            CrossfeedPreset::Cmoy
        );
    }

    #[test]
    fn live_progressive_ipv6_and_validation_edge_cases() {
        // Minimal progressive HTTP IPv6 packet with no optional fields.
        let minimal = SxchPacket {
            stream_url: String::from("http://[::1]:8080/clip.mp4"),
            format: StreamFormat::Progressive,
            title: String::from("Local Clip"),
            abr_variant: None,
            position_ms: 42_000,
            duration_ms: None,
            playback_rate_milli: NORMAL_PLAYBACK_RATE_MILLI,
            active_subtitle_track: None,
            active_audio_track: None,
            chapters: Vec::new(),
            security_scope: HandoffSecurityScope::for_stream_url("http://[::1]:8080/clip.mp4")
                .unwrap(),
        };
        assert_eq!(minimal.security_scope.origin, "http://[::1]:8080");
        let wire = minimal.encode().unwrap();
        let session =
            QupidCinemaSession::from_sxch_bytes(&wire, CinemaReceiverOptions::default()).unwrap();
        assert!(session.is_live());
        assert!(session.is_zero_rebuffer_ready());
        assert!(session.abr_controller().is_none());
        assert_eq!(session.resume_pos_ms, 42_000);

        // Trailing bytes before recomputed checksum -> TrailingBytes.
        let mut with_trailing = wire[..wire.len() - 4].to_vec();
        with_trailing.push(0xAA);
        let crc = fnv1a_32(&with_trailing);
        with_trailing.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(decode_sxch_v1(&with_trailing), Err(ReceiverError::TrailingBytes));

        // Position exceeding finite duration -> PositionExceedsDuration.
        let mut past_end = sample_packet();
        past_end.position_ms = 3_600_001;
        assert_eq!(past_end.validate(), Err(ReceiverError::PositionExceedsDuration));

        // Zero playback rate -> InvalidPlaybackRate.
        let mut zero_rate = sample_packet();
        zero_rate.playback_rate_milli = 0;
        assert_eq!(zero_rate.validate(), Err(ReceiverError::InvalidPlaybackRate));

        // LIVE_DURATION_MS sentinel allows arbitrary position_ms.
        let mut live = sample_packet();
        live.duration_ms = Some(LIVE_DURATION_MS);
        live.position_ms = 99_999_999;
        let live_session =
            QupidCinemaSession::from_packet(live, CinemaReceiverOptions::default()).unwrap();
        assert!(live_session.is_live());
    }

    #[test]
    fn spatial_audio_codec_fallback_and_interleaved_downmix() {
        let mut pkt = sample_packet();
        pkt.active_audio_track = None;
        pkt.abr_variant = Some(HandoffAbrVariant::new(
            258,
            1920,
            1080,
            6_000_000,
            "avc1.640028,ec-3",
        ));
        let mut session =
            QupidCinemaSession::from_packet(pkt, CinemaReceiverOptions::default()).unwrap();
        assert_eq!(
            session.spatial_downmixer().config().layout,
            ChannelLayout::Surround51
        );

        let input = [0.25f32; 6 * 4];
        let mut out = [0.0f32; 2 * 4];
        let written = session.downmix_interleaved(&input, &mut out);
        assert_eq!(written, 4);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    }
}
