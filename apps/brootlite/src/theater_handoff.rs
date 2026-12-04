// SPDX-License-Identifier: GPL-3.0-only
//! Unified Brootlite <-> Qupid 4K60 Media Theater Handoff (`#![no_std]` + `alloc`).
//!
//! Provides:
//! - Deterministic `SXTH` v1 binary theater handoff packet encoding and decoding
//!   ([`TheaterLaunchPacket`], [`ChapterMarker`], [`SubtitleTrackRef`], [`TheaterCapabilities`]).
//! - Collar capability token minting and verification ([`CollarCapabilityToken`]) covering
//!   theater launch, Swarm streaming, and HDR10 output permissions with constant-time MAC checks.
//! - Playback resume bookmark persistence and "Continue Watching" queue management
//!   ([`ResumeBookmark`], [`ResumeBookmarkStore`]) with `<5%` ignore, `5..95%` resume save,
//!   and `>=95%` watched completion thresholds.
//! - [`TheaterHandoffBridge`] coordinating bookmark hydration, Collar enforcement, and
//!   end-to-end Brootlite -> Qupid 4K60 theater launch handoffs.
//!
//! Compiles into Brootlite (`x86_64-sex-app.json`) and is directly host-testable via:
//! `rustc --edition=2021 --test -D warnings apps/brootlite/src/theater_handoff.rs`.

#![forbid(unsafe_code)]
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

// ============================================================================
// SXTH v1 Wire Constants
// ============================================================================

/// 4-byte wire magic identifying a Brootlite <-> Qupid 4K60 Theater Handoff packet.
pub const SXTH_MAGIC: [u8; 4] = *b"SXTH";

/// Supported binary wire protocol version (`SXTH` v1).
pub const SXTH_VERSION_V1: u8 = 1;

/// Maximum permitted `SXTH` packet size in bytes (64 KiB).
pub const MAX_SXTH_PACKET_BYTES: usize = 65_536;

/// Maximum number of subtitle tracks permitted in a single `SXTH` packet.
pub const MAX_SUBTITLE_TRACKS: usize = 64;

/// Maximum number of chapter markers permitted in a single `SXTH` packet.
pub const MAX_CHAPTER_MARKERS: usize = 512;

/// Minimum `SXTH` v1 packet size in bytes:
/// 12B fixed header + 24B timestamps + 6B empty strings + 38B minimal Collar token
/// + 4B empty counts + 4B CRC-32 checksum.
const MIN_SXTH_PACKET_BYTES: usize = 88;

/// Capability flag: HDR10 PQ / BT.2020 output enabled.
pub const CAP_FLAG_HDR10: u16 = 1 << 0;
/// Capability flag: 4K60 hardware presentation pipeline preferred.
pub const CAP_FLAG_4K60: u16 = 1 << 1;
/// Capability flag: launch directly into Qupid Theater Fullscreen.
pub const CAP_FLAG_THEATER_FULLSCREEN: u16 = 1 << 2;
/// Capability flag: allow Qupid Picture-in-Picture detach.
pub const CAP_FLAG_PIP_ALLOWED: u16 = 1 << 3;
/// Capability flag: allow bit-exact audio passthrough.
pub const CAP_FLAG_AUDIO_PASSTHROUGH: u16 = 1 << 4;

const KNOWN_CAP_FLAGS_MASK: u16 = CAP_FLAG_HDR10
    | CAP_FLAG_4K60
    | CAP_FLAG_THEATER_FULLSCREEN
    | CAP_FLAG_PIP_ALLOWED
    | CAP_FLAG_AUDIO_PASSTHROUGH;

/// Collar capability bit: authorized to launch Qupid Theater playback.
pub const COLLAR_CAP_THEATER_LAUNCH: u32 = 1 << 0;
/// Collar capability bit: authorized to hand off Swarm P2P stream handles.
pub const COLLAR_CAP_SWARM_STREAM: u32 = 1 << 1;
/// Collar capability bit: authorized to request HDR10 display output.
pub const COLLAR_CAP_HDR10_OUT: u32 = 1 << 2;
/// Collar capability bit: authorized to synchronize playback resume bookmarks.
pub const COLLAR_CAP_RESUME_SYNC: u32 = 1 << 3;

/// Resume bookmark lower threshold (5%): progress strictly below 5% is ignored.
pub const RESUME_MIN_PROGRESS_PCT: u64 = 5;
/// Resume bookmark completion threshold (95%): progress at or above 95% marks item watched.
pub const RESUME_COMPLETE_PCT: u64 = 95;
/// Maximum number of resume bookmarks retained in [`ResumeBookmarkStore`].
pub const MAX_RESUME_BOOKMARKS: usize = 256;

// ============================================================================
// Errors
// ============================================================================

/// Error returned when encoding, decoding, or validating an `SXTH` v1 theater handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffError {
    /// Packet is shorter than the minimum header or truncated mid-field.
    TruncatedPacket,
    /// Packet exceeds [`MAX_SXTH_PACKET_BYTES`].
    PacketTooLarge,
    /// First 4 bytes do not match [`SXTH_MAGIC`] (`SXTH`).
    InvalidMagic([u8; 4]),
    /// Protocol version byte is not [`SXTH_VERSION_V1`].
    UnsupportedVersion(u8),
    /// Unknown capability flag bits or non-zero reserved byte encountered.
    InvalidHeaderFlags,
    /// Source kind discriminant is unrecognized.
    InvalidSourceKind(u8),
    /// Audio channel layout discriminant is unrecognized.
    InvalidAudioChannels(u8),
    /// Subtitle format discriminant is unrecognized.
    InvalidSubtitleFormat(u8),
    /// Boolean wire byte is neither `0` nor `1`.
    InvalidBoolByte(u8),
    /// String payload is not valid UTF-8.
    InvalidUtf8,
    /// Trailing unconsumed bytes exist before the checksum.
    TrailingBytes,
    /// CRC-32 integrity check failed.
    ChecksumMismatch { expected: u32, actual: u32 },
    /// Required packet field (`media_id`, `source`, or `title`) is empty or invalid.
    InvalidField(&'static str),
    /// Chapter marker has `end_pts_us < start_pts_us` or empty title.
    InvalidChapter(usize),
    /// Subtitle track list exceeds [`MAX_SUBTITLE_TRACKS`].
    TooManySubtitles(usize),
    /// Chapter marker list exceeds [`MAX_CHAPTER_MARKERS`].
    TooManyChapters(usize),
    /// Collar capability token is missing required scope bits.
    CollarInsufficientScope { required: u32, granted: u32 },
    /// Collar capability token has expired at the evaluation timestamp.
    CollarTokenExpired { expires_at_us: u64, now_us: u64 },
    /// Collar capability token MAC does not match the expected Collar secret.
    CollarInvalidSignature,
    /// Collar capability token issuer is empty.
    CollarInvalidIssuer,
}

impl fmt::Display for HandoffError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedPacket => write!(f, "SXTH packet truncated"),
            Self::PacketTooLarge => write!(f, "SXTH packet exceeds max size"),
            Self::InvalidMagic(m) => write!(f, "invalid SXTH magic: {:02x?}", m),
            Self::UnsupportedVersion(v) => write!(f, "unsupported SXTH version: {}", v),
            Self::InvalidHeaderFlags => write!(f, "invalid SXTH header flags"),
            Self::InvalidSourceKind(k) => write!(f, "invalid stream source kind: {}", k),
            Self::InvalidAudioChannels(c) => write!(f, "invalid audio channel layout: {}", c),
            Self::InvalidSubtitleFormat(s) => write!(f, "invalid subtitle format: {}", s),
            Self::InvalidBoolByte(b) => write!(f, "invalid bool byte: {}", b),
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 in SXTH field"),
            Self::TrailingBytes => write!(f, "unexpected trailing bytes in SXTH packet"),
            Self::ChecksumMismatch { expected, actual } => write!(
                f,
                "SXTH checksum mismatch (expected {:#010x}, actual {:#010x})",
                expected, actual
            ),
            Self::InvalidField(name) => write!(f, "invalid SXTH field: {}", name),
            Self::InvalidChapter(idx) => write!(f, "invalid chapter marker at index {}", idx),
            Self::TooManySubtitles(n) => write!(f, "too many subtitle tracks: {}", n),
            Self::TooManyChapters(n) => write!(f, "too many chapter markers: {}", n),
            Self::CollarInsufficientScope { required, granted } => write!(
                f,
                "Collar token missing scope (required {:#x}, granted {:#x})",
                required, granted
            ),
            Self::CollarTokenExpired {
                expires_at_us,
                now_us,
            } => write!(
                f,
                "Collar token expired at {} us (now {} us)",
                expires_at_us, now_us
            ),
            Self::CollarInvalidSignature => write!(f, "Collar token signature verification failed"),
            Self::CollarInvalidIssuer => write!(f, "Collar token issuer is empty"),
        }
    }
}

// ============================================================================
// Core Media Theater Types
// ============================================================================

/// Kind of media source handed off from Brootlite to Qupid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamSourceKind {
    /// Direct HTTP(S) / HLS / DASH stream URL.
    DirectUrl = 0,
    /// Swarm P2P handle (`swarm://`, `magnet:`, or local Swingers loopback proxy).
    SwarmHandle = 1,
    /// Local SexOS filesystem media path.
    LocalMedia = 2,
}

impl StreamSourceKind {
    fn from_byte(b: u8) -> Result<Self, HandoffError> {
        match b {
            0 => Ok(Self::DirectUrl),
            1 => Ok(Self::SwarmHandle),
            2 => Ok(Self::LocalMedia),
            other => Err(HandoffError::InvalidSourceKind(other)),
        }
    }
}

/// Audio channel layout advertised for Qupid theater playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AudioChannelLayout {
    Mono = 0,
    Stereo20 = 1,
    Surround51 = 2,
    Surround71 = 3,
    SpatialAtmos = 4,
}

impl AudioChannelLayout {
    fn from_byte(b: u8) -> Result<Self, HandoffError> {
        match b {
            0 => Ok(Self::Mono),
            1 => Ok(Self::Stereo20),
            2 => Ok(Self::Surround51),
            3 => Ok(Self::Surround71),
            4 => Ok(Self::SpatialAtmos),
            other => Err(HandoffError::InvalidAudioChannels(other)),
        }
    }

    /// Number of discrete base channels for display and mixer routing.
    pub const fn channel_count(self) -> u8 {
        match self {
            Self::Mono => 1,
            Self::Stereo20 => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
            Self::SpatialAtmos => 12,
        }
    }
}

/// Subtitle track wire format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SubtitleFormatKind {
    Srt = 0,
    WebVtt = 1,
    Ass = 2,
    Ssa = 3,
    Pgs = 4,
}

impl SubtitleFormatKind {
    fn from_byte(b: u8) -> Result<Self, HandoffError> {
        match b {
            0 => Ok(Self::Srt),
            1 => Ok(Self::WebVtt),
            2 => Ok(Self::Ass),
            3 => Ok(Self::Ssa),
            4 => Ok(Self::Pgs),
            other => Err(HandoffError::InvalidSubtitleFormat(other)),
        }
    }
}

/// Display and audio capabilities negotiated for Qupid 4K60 theater playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TheaterCapabilities {
    /// Request HDR10 (PQ / BT.2020) output mode.
    pub hdr10: bool,
    /// Prefer 4K60 hardware decode & presentation pipeline.
    pub prefer_4k60: bool,
    /// Launch directly in Qupid Theater Fullscreen mode.
    pub theater_fullscreen: bool,
    /// Allow detaching into Qupid Picture-in-Picture overlay.
    pub pip_allowed: bool,
    /// Allow bit-exact compressed audio passthrough.
    pub audio_passthrough: bool,
    /// Audio channel layout for output mixing.
    pub audio_channels: AudioChannelLayout,
    /// Target presentation frame rate (e.g. `60` for 4K60).
    pub max_fps: u16,
}

impl TheaterCapabilities {
    /// Default 4K60 HDR10 5.1 theater profile.
    pub const fn theater_4k60_hdr10() -> Self {
        Self {
            hdr10: true,
            prefer_4k60: true,
            theater_fullscreen: true,
            pip_allowed: true,
            audio_passthrough: false,
            audio_channels: AudioChannelLayout::Surround51,
            max_fps: 60,
        }
    }

    /// Standard SDR stereo profile.
    pub const fn sdr_stereo() -> Self {
        Self {
            hdr10: false,
            prefer_4k60: false,
            theater_fullscreen: true,
            pip_allowed: true,
            audio_passthrough: false,
            audio_channels: AudioChannelLayout::Stereo20,
            max_fps: 60,
        }
    }

    fn to_flags(self) -> u16 {
        let mut flags = 0u16;
        if self.hdr10 {
            flags |= CAP_FLAG_HDR10;
        }
        if self.prefer_4k60 {
            flags |= CAP_FLAG_4K60;
        }
        if self.theater_fullscreen {
            flags |= CAP_FLAG_THEATER_FULLSCREEN;
        }
        if self.pip_allowed {
            flags |= CAP_FLAG_PIP_ALLOWED;
        }
        if self.audio_passthrough {
            flags |= CAP_FLAG_AUDIO_PASSTHROUGH;
        }
        flags
    }

    fn from_wire(flags: u16, audio_byte: u8, max_fps: u16) -> Result<Self, HandoffError> {
        if (flags & !KNOWN_CAP_FLAGS_MASK) != 0 {
            return Err(HandoffError::InvalidHeaderFlags);
        }
        let audio_channels = AudioChannelLayout::from_byte(audio_byte)?;
        Ok(Self {
            hdr10: (flags & CAP_FLAG_HDR10) != 0,
            prefer_4k60: (flags & CAP_FLAG_4K60) != 0,
            theater_fullscreen: (flags & CAP_FLAG_THEATER_FULLSCREEN) != 0,
            pip_allowed: (flags & CAP_FLAG_PIP_ALLOWED) != 0,
            audio_passthrough: (flags & CAP_FLAG_AUDIO_PASSTHROUGH) != 0,
            audio_channels,
            max_fps,
        })
    }
}

/// Subtitle track descriptor attached to a theater handoff packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubtitleTrackRef {
    /// ISO 639-1 / BCP-47 language tag (e.g. `"en"`, `"ja"`, `"es-MX"`).
    pub language: String,
    /// Human-readable track label (e.g. `"English (SDH)"`).
    pub label: String,
    /// Subtitle container/text format.
    pub format: SubtitleFormatKind,
    /// Presentation time offset in milliseconds (negative shifts earlier).
    pub offset_ms: i32,
    /// Whether this track is marked forced.
    pub forced: bool,
    /// Track resource URI or embedded track identifier (e.g. `"embedded:0"` or URL).
    pub uri: String,
}

/// Chapter marker within a media stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChapterMarker {
    /// Chapter start presentation timestamp in microseconds.
    pub start_pts_us: u64,
    /// Chapter end presentation timestamp in microseconds (`>= start_pts_us`).
    pub end_pts_us: u64,
    /// Display title for the chapter scrubber.
    pub title: String,
}

/// Collar capability token authorizing a Brootlite -> Qupid theater handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollarCapabilityToken {
    /// Monotonic token identifier issued by Brootlite's Collar authority.
    pub token_id: u64,
    /// Bitmask of granted `COLLAR_CAP_*` permissions.
    pub scope_bits: u32,
    /// Expiration timestamp in microseconds.
    pub expires_at_us: u64,
    /// Issuing subsystem identifier (e.g. `"brootlite.collar"`).
    pub issuer: String,
    /// 128-bit keyed MAC binding `(token_id, scope_bits, expires_at_us, issuer, media_id, source)`.
    pub mac: [u8; 16],
}

impl CollarCapabilityToken {
    /// Computes the deterministic 128-bit keyed MAC binding this token to `media_id` and `source`.
    pub fn compute_mac(
        secret: &[u8; 32],
        token_id: u64,
        scope_bits: u32,
        expires_at_us: u64,
        issuer: &str,
        media_id: &str,
        source: &str,
    ) -> [u8; 16] {
        let mut h1 = Fnv1a64::new(0xcbf2_9ce4_8422_2325);
        let mut h2 = Fnv1a64::new(0x8422_2325_cbf2_9ce4);

        h1.update(b"SXTH-COLLAR-V1-A");
        h1.update(secret);
        h1.update(&token_id.to_le_bytes());
        h1.update(&scope_bits.to_le_bytes());
        h1.update(&expires_at_us.to_le_bytes());
        h1.update_len_prefixed(issuer.as_bytes());
        h1.update_len_prefixed(media_id.as_bytes());
        h1.update_len_prefixed(source.as_bytes());
        let lo = h1.finish();

        h2.update(b"SXTH-COLLAR-V1-B");
        h2.update(&secret[16..32]);
        h2.update(&secret[0..16]);
        h2.update(&lo.to_le_bytes());
        h2.update(&expires_at_us.to_le_bytes());
        h2.update(&scope_bits.to_le_bytes());
        h2.update(&token_id.to_le_bytes());
        h2.update_len_prefixed(source.as_bytes());
        h2.update_len_prefixed(media_id.as_bytes());
        h2.update_len_prefixed(issuer.as_bytes());
        let hi = h2.finish();

        let mut out = [0u8; 16];
        out[0..8].copy_from_slice(&lo.to_le_bytes());
        out[8..16].copy_from_slice(&hi.to_le_bytes());
        out
    }

    /// Mints a signed Collar capability token bound to a specific media item and source.
    pub fn mint(
        secret: &[u8; 32],
        token_id: u64,
        scope_bits: u32,
        expires_at_us: u64,
        issuer: &str,
        media_id: &str,
        source: &str,
    ) -> Self {
        let mac = Self::compute_mac(
            secret,
            token_id,
            scope_bits,
            expires_at_us,
            issuer,
            media_id,
            source,
        );
        Self {
            token_id,
            scope_bits,
            expires_at_us,
            issuer: String::from(issuer),
            mac,
        }
    }

    /// Verifies issuer, expiry, required scope bits, and MAC in constant time.
    pub fn verify(
        &self,
        secret: &[u8; 32],
        media_id: &str,
        source: &str,
        now_us: u64,
        required_scope: u32,
    ) -> Result<(), HandoffError> {
        if self.issuer.is_empty() {
            return Err(HandoffError::CollarInvalidIssuer);
        }
        if now_us > self.expires_at_us {
            return Err(HandoffError::CollarTokenExpired {
                expires_at_us: self.expires_at_us,
                now_us,
            });
        }
        if (self.scope_bits & required_scope) != required_scope {
            return Err(HandoffError::CollarInsufficientScope {
                required: required_scope,
                granted: self.scope_bits,
            });
        }
        let expected = Self::compute_mac(
            secret,
            self.token_id,
            self.scope_bits,
            self.expires_at_us,
            &self.issuer,
            media_id,
            source,
        );
        if !ct_eq_16(&self.mac, &expected) {
            return Err(HandoffError::CollarInvalidSignature);
        }
        Ok(())
    }
}

/// Complete Brootlite -> Qupid 4K60 Media Theater handoff packet (`SXTH` v1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TheaterLaunchPacket {
    /// Stable catalog / library identifier for resume bookmark correlation.
    pub media_id: String,
    /// Kind of media source (`DirectUrl`, `SwarmHandle`, or `LocalMedia`).
    pub source_kind: StreamSourceKind,
    /// Stream URL, Swarm handle, or local path.
    pub source: String,
    /// Display title shown in Qupid Theater OSD.
    pub title: String,
    /// Resume presentation timestamp in microseconds (`0` starts from beginning).
    pub resume_pts_us: u64,
    /// Total stream duration in microseconds (`0` for live/unknown duration).
    pub duration_us: u64,
    /// Packet issue timestamp in microseconds.
    pub issued_at_us: u64,
    /// Display HDR10 / 4K60 / audio-channel capabilities.
    pub capabilities: TheaterCapabilities,
    /// Attached subtitle tracks (language, format, offset, URI).
    pub subtitles: Vec<SubtitleTrackRef>,
    /// Ordered chapter markers for Qupid's theater scrubber.
    pub chapters: Vec<ChapterMarker>,
    /// Collar capability token authorizing this launch.
    pub collar_token: CollarCapabilityToken,
}

impl TheaterLaunchPacket {
    /// Validates structural invariants before encoding or after decoding.
    pub fn validate_structure(&self) -> Result<(), HandoffError> {
        if self.media_id.trim().is_empty() {
            return Err(HandoffError::InvalidField("media_id"));
        }
        if self.source.trim().is_empty() {
            return Err(HandoffError::InvalidField("source"));
        }
        if self.title.trim().is_empty() {
            return Err(HandoffError::InvalidField("title"));
        }
        if self.subtitles.len() > MAX_SUBTITLE_TRACKS {
            return Err(HandoffError::TooManySubtitles(self.subtitles.len()));
        }
        if self.chapters.len() > MAX_CHAPTER_MARKERS {
            return Err(HandoffError::TooManyChapters(self.chapters.len()));
        }
        for sub in &self.subtitles {
            if sub.language.trim().is_empty() {
                return Err(HandoffError::InvalidField("subtitle.language"));
            }
            if sub.uri.trim().is_empty() {
                return Err(HandoffError::InvalidField("subtitle.uri"));
            }
        }
        for (idx, ch) in self.chapters.iter().enumerate() {
            if ch.end_pts_us < ch.start_pts_us || ch.title.trim().is_empty() {
                return Err(HandoffError::InvalidChapter(idx));
            }
        }
        Ok(())
    }

    /// Computes the Collar scope mask required by this packet's source kind and capabilities.
    pub fn required_collar_scope(&self) -> u32 {
        let mut scope = COLLAR_CAP_THEATER_LAUNCH;
        if self.source_kind == StreamSourceKind::SwarmHandle {
            scope |= COLLAR_CAP_SWARM_STREAM;
        }
        if self.capabilities.hdr10 {
            scope |= COLLAR_CAP_HDR10_OUT;
        }
        scope
    }

    /// Encodes this packet into a deterministic `SXTH` v1 binary buffer with trailing CRC-32.
    pub fn encode(&self) -> Result<Vec<u8>, HandoffError> {
        self.validate_structure()?;

        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(&SXTH_MAGIC);
        buf.push(SXTH_VERSION_V1);
        buf.push(self.source_kind as u8);
        buf.extend_from_slice(&self.capabilities.to_flags().to_le_bytes());
        buf.push(self.capabilities.audio_channels as u8);
        buf.extend_from_slice(&self.capabilities.max_fps.to_le_bytes());
        buf.push(0u8); // reserved

        buf.extend_from_slice(&self.resume_pts_us.to_le_bytes());
        buf.extend_from_slice(&self.duration_us.to_le_bytes());
        buf.extend_from_slice(&self.issued_at_us.to_le_bytes());

        write_str(&mut buf, &self.media_id)?;
        write_str(&mut buf, &self.source)?;
        write_str(&mut buf, &self.title)?;

        // Collar capability token
        buf.extend_from_slice(&self.collar_token.token_id.to_le_bytes());
        buf.extend_from_slice(&self.collar_token.scope_bits.to_le_bytes());
        buf.extend_from_slice(&self.collar_token.expires_at_us.to_le_bytes());
        write_str(&mut buf, &self.collar_token.issuer)?;
        buf.extend_from_slice(&self.collar_token.mac);

        // Subtitles
        buf.extend_from_slice(&(self.subtitles.len() as u16).to_le_bytes());
        for sub in &self.subtitles {
            write_str(&mut buf, &sub.language)?;
            write_str(&mut buf, &sub.label)?;
            buf.push(sub.format as u8);
            buf.extend_from_slice(&sub.offset_ms.to_le_bytes());
            buf.push(u8::from(sub.forced));
            write_str(&mut buf, &sub.uri)?;
        }

        // Chapters
        buf.extend_from_slice(&(self.chapters.len() as u16).to_le_bytes());
        for ch in &self.chapters {
            buf.extend_from_slice(&ch.start_pts_us.to_le_bytes());
            buf.extend_from_slice(&ch.end_pts_us.to_le_bytes());
            write_str(&mut buf, &ch.title)?;
        }

        let total_with_crc = buf.len() + 4;
        if total_with_crc > MAX_SXTH_PACKET_BYTES {
            return Err(HandoffError::PacketTooLarge);
        }

        let checksum = crc32_ieee(&buf);
        buf.extend_from_slice(&checksum.to_le_bytes());
        Ok(buf)
    }

    /// Decodes and integrity-checks an `SXTH` v1 binary packet.
    pub fn decode(bytes: &[u8]) -> Result<Self, HandoffError> {
        if bytes.len() > MAX_SXTH_PACKET_BYTES {
            return Err(HandoffError::PacketTooLarge);
        }
        if bytes.len() < 4 {
            return Err(HandoffError::TruncatedPacket);
        }

        let magic = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if magic != SXTH_MAGIC {
            return Err(HandoffError::InvalidMagic(magic));
        }
        if bytes.len() < MIN_SXTH_PACKET_BYTES {
            return Err(HandoffError::TruncatedPacket);
        }

        let payload_len = bytes.len() - 4;
        let payload = &bytes[..payload_len];
        let expected_crc = u32::from_le_bytes([
            bytes[payload_len],
            bytes[payload_len + 1],
            bytes[payload_len + 2],
            bytes[payload_len + 3],
        ]);
        let actual_crc = crc32_ieee(payload);
        if expected_crc != actual_crc {
            return Err(HandoffError::ChecksumMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        let mut reader = WireReader::new(payload);
        let _magic = reader.read_exact::<4>()?;
        let version = reader.read_u8()?;
        if version != SXTH_VERSION_V1 {
            return Err(HandoffError::UnsupportedVersion(version));
        }

        let source_kind = StreamSourceKind::from_byte(reader.read_u8()?)?;
        let flags = reader.read_u16()?;
        let audio_byte = reader.read_u8()?;
        let max_fps = reader.read_u16()?;
        let reserved = reader.read_u8()?;
        if reserved != 0 {
            return Err(HandoffError::InvalidHeaderFlags);
        }
        let capabilities = TheaterCapabilities::from_wire(flags, audio_byte, max_fps)?;

        let resume_pts_us = reader.read_u64()?;
        let duration_us = reader.read_u64()?;
        let issued_at_us = reader.read_u64()?;

        let media_id = reader.read_str()?;
        let source = reader.read_str()?;
        let title = reader.read_str()?;

        // Collar capability token
        let token_id = reader.read_u64()?;
        let scope_bits = reader.read_u32()?;
        let expires_at_us = reader.read_u64()?;
        let issuer = reader.read_str()?;
        let mac = reader.read_exact::<16>()?;
        let collar_token = CollarCapabilityToken {
            token_id,
            scope_bits,
            expires_at_us,
            issuer,
            mac,
        };

        // Subtitles
        let sub_count = reader.read_u16()? as usize;
        if sub_count > MAX_SUBTITLE_TRACKS {
            return Err(HandoffError::TooManySubtitles(sub_count));
        }
        let mut subtitles = Vec::with_capacity(sub_count);
        for _ in 0..sub_count {
            let language = reader.read_str()?;
            let label = reader.read_str()?;
            let format = SubtitleFormatKind::from_byte(reader.read_u8()?)?;
            let offset_ms = reader.read_i32()?;
            let forced = match reader.read_u8()? {
                0 => false,
                1 => true,
                other => return Err(HandoffError::InvalidBoolByte(other)),
            };
            let uri = reader.read_str()?;
            subtitles.push(SubtitleTrackRef {
                language,
                label,
                format,
                offset_ms,
                forced,
                uri,
            });
        }

        // Chapters
        let chap_count = reader.read_u16()? as usize;
        if chap_count > MAX_CHAPTER_MARKERS {
            return Err(HandoffError::TooManyChapters(chap_count));
        }
        let mut chapters = Vec::with_capacity(chap_count);
        for _ in 0..chap_count {
            let start_pts_us = reader.read_u64()?;
            let end_pts_us = reader.read_u64()?;
            let ch_title = reader.read_str()?;
            chapters.push(ChapterMarker {
                start_pts_us,
                end_pts_us,
                title: ch_title,
            });
        }

        if reader.remaining() != 0 {
            return Err(HandoffError::TrailingBytes);
        }

        let packet = Self {
            media_id,
            source_kind,
            source,
            title,
            resume_pts_us,
            duration_us,
            issued_at_us,
            capabilities,
            subtitles,
            chapters,
            collar_token,
        };
        packet.validate_structure()?;
        Ok(packet)
    }
}

// ============================================================================
// Resume Bookmarks & Continue Watching Store
// ============================================================================

/// Playback progress bookmark for a media item across Brootlite and Qupid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeBookmark {
    /// Stable catalog or library media identifier.
    pub media_id: String,
    /// Display title for the Continue Watching rail.
    pub title: String,
    /// Saved resume presentation timestamp in microseconds (`0` when completed).
    pub resume_pts_us: u64,
    /// Total duration in microseconds.
    pub duration_us: u64,
    /// Timestamp of the last playback progress update in microseconds.
    pub updated_at_us: u64,
    /// `true` once watched progress reaches `>= 95%`.
    pub completed: bool,
}

impl ResumeBookmark {
    /// Integer completion percentage clamped to `0..=100`.
    pub fn progress_pct(&self) -> u8 {
        if self.completed {
            return 100;
        }
        compute_progress_pct(self.resume_pts_us, self.duration_us)
    }
}

/// Outcome of recording a playback progress sample into [`ResumeBookmarkStore`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookmarkOutcome {
    /// Ignored because duration was zero or progress was strictly below 5%.
    IgnoredUnderThreshold,
    /// Saved (or updated) in the Continue Watching queue (`5% <= progress < 95%`).
    SavedForResume,
    /// Marked completed / watched (`progress >= 95%`) and removed from Continue Watching.
    MarkedCompleted,
}

/// Persistent in-memory store for Brootlite <-> Qupid playback resume bookmarks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResumeBookmarkStore {
    entries: Vec<ResumeBookmark>,
}

impl ResumeBookmarkStore {
    /// Creates an empty bookmark store.
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Records playback progress for `media_id` using the `5%` / `95%` thresholds:
    /// - `< 5%` (or `duration_us == 0`): ignored ([`BookmarkOutcome::IgnoredUnderThreshold`]).
    /// - `5%..95%`: saved as an active Continue Watching resume bookmark ([`BookmarkOutcome::SavedForResume`]).
    /// - `>= 95%`: marked completed ([`BookmarkOutcome::MarkedCompleted`]) and omitted from Continue Watching.
    pub fn record_progress(
        &mut self,
        media_id: &str,
        title: &str,
        position_us: u64,
        duration_us: u64,
        now_us: u64,
    ) -> BookmarkOutcome {
        if duration_us == 0 || media_id.trim().is_empty() {
            return BookmarkOutcome::IgnoredUnderThreshold;
        }

        let pos_clamped = position_us.min(duration_us);
        let scaled = (pos_clamped as u128) * 100;
        let min_bound = (duration_us as u128) * (RESUME_MIN_PROGRESS_PCT as u128);
        let complete_bound = (duration_us as u128) * (RESUME_COMPLETE_PCT as u128);

        if scaled < min_bound {
            return BookmarkOutcome::IgnoredUnderThreshold;
        }

        let completed = scaled >= complete_bound;
        let resume_pts_us = if completed { 0 } else { pos_clamped };

        if let Some(existing) = self.entries.iter_mut().find(|e| e.media_id == media_id) {
            existing.title = String::from(title);
            existing.resume_pts_us = resume_pts_us;
            existing.duration_us = duration_us;
            existing.updated_at_us = now_us;
            existing.completed = completed;
        } else {
            if self.entries.len() >= MAX_RESUME_BOOKMARKS {
                self.evict_oldest();
            }
            self.entries.push(ResumeBookmark {
                media_id: String::from(media_id),
                title: String::from(title),
                resume_pts_us,
                duration_us,
                updated_at_us: now_us,
                completed,
            });
        }

        if completed {
            BookmarkOutcome::MarkedCompleted
        } else {
            BookmarkOutcome::SavedForResume
        }
    }

    /// Looks up a bookmark by `media_id` regardless of completion status.
    pub fn get(&self, media_id: &str) -> Option<&ResumeBookmark> {
        self.entries.iter().find(|e| e.media_id == media_id)
    }

    /// Returns the active resume PTS in microseconds if `media_id` is in-progress (not completed).
    pub fn active_resume_pts_us(&self, media_id: &str) -> Option<u64> {
        self.get(media_id)
            .filter(|b| !b.completed && b.resume_pts_us > 0)
            .map(|b| b.resume_pts_us)
    }

    /// Returns `true` if `media_id` has been marked watched (`>= 95%`).
    pub fn is_completed(&self, media_id: &str) -> bool {
        self.get(media_id).map(|b| b.completed).unwrap_or(false)
    }

    /// Returns the ordered "Continue Watching" queue:
    /// active (non-completed) bookmarks sorted by `updated_at_us` descending,
    /// with deterministic tie-breaking by `media_id` ascending.
    pub fn continue_watching_queue(&self) -> Vec<&ResumeBookmark> {
        let mut active: Vec<&ResumeBookmark> =
            self.entries.iter().filter(|b| !b.completed).collect();
        active.sort_by(|a, b| {
            b.updated_at_us
                .cmp(&a.updated_at_us)
                .then_with(|| a.media_id.cmp(&b.media_id))
        });
        active
    }

    /// Removes a bookmark by `media_id`. Returns `true` if an entry was removed.
    pub fn remove(&mut self, media_id: &str) -> bool {
        if let Some(pos) = self.entries.iter().position(|e| e.media_id == media_id) {
            self.entries.remove(pos);
            true
        } else {
            false
        }
    }

    /// Total number of stored bookmarks (active + completed).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no bookmarks are stored.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn evict_oldest(&mut self) {
        if let Some((idx, _)) = self
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| (e.updated_at_us, !e.completed))
        {
            self.entries.remove(idx);
        }
    }
}

// ============================================================================
// Unified Brootlite <-> Qupid Theater Handoff Bridge
// ============================================================================

/// Coordinates `SXTH` v1 handoffs, Collar capability enforcement, and resume bookmarks
/// between Brootlite and Qupid's 4K60 Media Theater.
#[derive(Clone, Debug)]
pub struct TheaterHandoffBridge {
    collar_secret: [u8; 32],
    bookmarks: ResumeBookmarkStore,
    next_token_id: u64,
}

impl TheaterHandoffBridge {
    /// Creates a new theater handoff bridge keyed with a Collar shared secret.
    pub fn new(collar_secret: [u8; 32]) -> Self {
        Self {
            collar_secret,
            bookmarks: ResumeBookmarkStore::new(),
            next_token_id: 1,
        }
    }

    /// Mints a signed Collar capability token for launching `media_id` from `source`.
    pub fn mint_collar_token(
        &mut self,
        issuer: &str,
        scope_bits: u32,
        expires_at_us: u64,
        media_id: &str,
        source: &str,
    ) -> CollarCapabilityToken {
        let token_id = self.next_token_id;
        self.next_token_id = self.next_token_id.saturating_add(1);
        CollarCapabilityToken::mint(
            &self.collar_secret,
            token_id,
            scope_bits,
            expires_at_us,
            issuer,
            media_id,
            source,
        )
    }

    /// Validates a Collar capability token against this bridge's secret, clock, and required scope.
    pub fn validate_collar_token(
        &self,
        token: &CollarCapabilityToken,
        media_id: &str,
        source: &str,
        now_us: u64,
        required_scope: u32,
    ) -> Result<(), HandoffError> {
        token.verify(&self.collar_secret, media_id, source, now_us, required_scope)
    }

    /// Hydrates `resume_pts_us` from [`ResumeBookmarkStore`] if unset (`0`), enforces Collar
    /// capabilities, and encodes an `SXTH` v1 binary handoff packet for Qupid.
    pub fn prepare_handoff(
        &self,
        mut packet: TheaterLaunchPacket,
        now_us: u64,
    ) -> Result<Vec<u8>, HandoffError> {
        if packet.resume_pts_us == 0 {
            if let Some(saved_pts) = self.bookmarks.active_resume_pts_us(&packet.media_id) {
                packet.resume_pts_us = saved_pts;
            }
        }
        packet.validate_structure()?;
        let required_scope = packet.required_collar_scope();
        self.validate_collar_token(
            &packet.collar_token,
            &packet.media_id,
            &packet.source,
            now_us,
            required_scope,
        )?;
        packet.encode()
    }

    /// Decodes an incoming `SXTH` v1 packet and enforces Collar capability validation.
    pub fn receive_handoff(
        &self,
        bytes: &[u8],
        now_us: u64,
    ) -> Result<TheaterLaunchPacket, HandoffError> {
        let packet = TheaterLaunchPacket::decode(bytes)?;
        let required_scope = packet.required_collar_scope();
        self.validate_collar_token(
            &packet.collar_token,
            &packet.media_id,
            &packet.source,
            now_us,
            required_scope,
        )?;
        Ok(packet)
    }

    /// Records playback progress returned from Qupid into the resume bookmark store.
    pub fn record_playback_progress(
        &mut self,
        media_id: &str,
        title: &str,
        position_us: u64,
        duration_us: u64,
        now_us: u64,
    ) -> BookmarkOutcome {
        self.bookmarks
            .record_progress(media_id, title, position_us, duration_us, now_us)
    }

    /// Returns the ordered "Continue Watching" queue.
    pub fn continue_watching(&self) -> Vec<&ResumeBookmark> {
        self.bookmarks.continue_watching_queue()
    }

    /// Read-only access to the underlying [`ResumeBookmarkStore`].
    pub fn bookmarks(&self) -> &ResumeBookmarkStore {
        &self.bookmarks
    }

    /// Mutable access to the underlying [`ResumeBookmarkStore`].
    pub fn bookmarks_mut(&mut self) -> &mut ResumeBookmarkStore {
        &mut self.bookmarks
    }
}

// ============================================================================
// Internal Helpers (Wire I/O, CRC-32, FNV-1a, Constant-Time Comparison)
// ============================================================================

fn compute_progress_pct(position_us: u64, duration_us: u64) -> u8 {
    if duration_us == 0 {
        return 0;
    }
    let pct = ((position_us.min(duration_us) as u128) * 100) / (duration_us as u128);
    if pct >= 100 {
        100
    } else {
        pct as u8
    }
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), HandoffError> {
    let bytes = s.as_bytes();
    if bytes.len() > u16::MAX as usize {
        return Err(HandoffError::PacketTooLarge);
    }
    buf.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(bytes);
    Ok(())
}

struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], HandoffError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(HandoffError::TruncatedPacket)?;
        if end > self.buf.len() {
            return Err(HandoffError::TruncatedPacket);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_exact<const N: usize>(&mut self) -> Result<[u8; N], HandoffError> {
        let slice = self.read_slice(N)?;
        let mut arr = [0u8; N];
        arr.copy_from_slice(slice);
        Ok(arr)
    }

    fn read_u8(&mut self) -> Result<u8, HandoffError> {
        Ok(self.read_exact::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, HandoffError> {
        Ok(u16::from_le_bytes(self.read_exact::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, HandoffError> {
        Ok(u32::from_le_bytes(self.read_exact::<4>()?))
    }

    fn read_i32(&mut self) -> Result<i32, HandoffError> {
        Ok(i32::from_le_bytes(self.read_exact::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, HandoffError> {
        Ok(u64::from_le_bytes(self.read_exact::<8>()?))
    }

    fn read_str(&mut self) -> Result<String, HandoffError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| HandoffError::InvalidUtf8)?;
        Ok(String::from(s))
    }
}

struct Fnv1a64(u64);

impl Fnv1a64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn update(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= b as u64;
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }

    fn update_len_prefixed(&mut self, bytes: &[u8]) {
        self.update(&(bytes.len() as u64).to_le_bytes());
        self.update(bytes);
    }

    const fn finish(self) -> u64 {
        self.0
    }
}

fn ct_eq_16(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320u32 & mask);
        }
    }
    !crc
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const TEST_SECRET: [u8; 32] = [
        0x53, 0x65, 0x78, 0x4f, 0x53, 0x2d, 0x43, 0x6f, 0x6c, 0x6c, 0x61, 0x72, 0x2d, 0x54, 0x68,
        0x65, 0x61, 0x74, 0x65, 0x72, 0x2d, 0x56, 0x31, 0x2d, 0x34, 0x4b, 0x36, 0x30, 0x2d, 0x48,
        0x44, 0x52,
    ];

    fn sample_packet(bridge: &mut TheaterHandoffBridge) -> TheaterLaunchPacket {
        let media_id = "tt1375666";
        let source = "swarm://infohash/0123456789abcdef0123456789abcdef01234567?file=0";
        let scope = COLLAR_CAP_THEATER_LAUNCH
            | COLLAR_CAP_SWARM_STREAM
            | COLLAR_CAP_HDR10_OUT
            | COLLAR_CAP_RESUME_SYNC;
        let token = bridge.mint_collar_token(
            "brootlite.collar",
            scope,
            2_000_000_000,
            media_id,
            source,
        );
        TheaterLaunchPacket {
            media_id: String::from(media_id),
            source_kind: StreamSourceKind::SwarmHandle,
            source: String::from(source),
            title: String::from("Inception (4K HDR10)"),
            resume_pts_us: 1_234_567_000,
            duration_us: 8_880_000_000,
            issued_at_us: 1_000_000_000,
            capabilities: TheaterCapabilities::theater_4k60_hdr10(),
            subtitles: vec![
                SubtitleTrackRef {
                    language: String::from("en"),
                    label: String::from("English (SDH)"),
                    format: SubtitleFormatKind::WebVtt,
                    offset_ms: -150,
                    forced: false,
                    uri: String::from("https://subs.local/tt1375666/en.vtt"),
                },
                SubtitleTrackRef {
                    language: String::from("ja"),
                    label: String::from("Japanese"),
                    format: SubtitleFormatKind::Ass,
                    offset_ms: 250,
                    forced: true,
                    uri: String::from("embedded:1"),
                },
            ],
            chapters: vec![
                ChapterMarker {
                    start_pts_us: 0,
                    end_pts_us: 900_000_000,
                    title: String::from("Opening Sequence"),
                },
                ChapterMarker {
                    start_pts_us: 900_000_000,
                    end_pts_us: 2_400_000_000,
                    title: String::from("The Architect"),
                },
            ],
            collar_token: token,
        }
    }

    #[test]
    fn sxth_v1_encode_decode_roundtrip_is_deterministic() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let packet = sample_packet(&mut bridge);

        let wire_a = bridge
            .prepare_handoff(packet.clone(), 1_500_000_000)
            .expect("encode should succeed");
        let wire_b = bridge
            .prepare_handoff(packet.clone(), 1_500_000_000)
            .expect("second encode should succeed");

        assert_eq!(&wire_a[0..4], &SXTH_MAGIC);
        assert_eq!(wire_a[4], SXTH_VERSION_V1);
        assert_eq!(wire_a, wire_b, "SXTH v1 encoding must be deterministic");

        let decoded = bridge
            .receive_handoff(&wire_a, 1_500_000_000)
            .expect("decode should succeed");
        assert_eq!(decoded, packet);
        assert!(decoded.capabilities.hdr10);
        assert!(decoded.capabilities.prefer_4k60);
        assert_eq!(decoded.capabilities.max_fps, 60);
        assert_eq!(
            decoded.capabilities.audio_channels,
            AudioChannelLayout::Surround51
        );
        assert_eq!(decoded.capabilities.audio_channels.channel_count(), 6);
    }

    #[test]
    fn malformed_magic_version_and_truncated_packets_rejected() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let packet = sample_packet(&mut bridge);
        let valid = packet.encode().expect("encode valid packet");

        // Wrong magic
        let mut bad_magic = valid.clone();
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            TheaterLaunchPacket::decode(&bad_magic),
            Err(HandoffError::InvalidMagic(*b"NOPE"))
        );

        // Truncated short header
        assert_eq!(
            TheaterLaunchPacket::decode(&valid[..3]),
            Err(HandoffError::TruncatedPacket)
        );
        assert_eq!(
            TheaterLaunchPacket::decode(&valid[..40]),
            Err(HandoffError::TruncatedPacket)
        );

        // Truncated mid-payload with recomputed CRC
        let mut truncated = valid[..valid.len() - 18].to_vec();
        let crc = crc32_ieee(&truncated);
        truncated.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(
            TheaterLaunchPacket::decode(&truncated),
            Err(HandoffError::TruncatedPacket)
        );

        // Unsupported version with valid CRC
        let mut bad_ver = valid.clone();
        let body_len = bad_ver.len() - 4;
        bad_ver[4] = 99;
        let new_crc = crc32_ieee(&bad_ver[..body_len]);
        bad_ver[body_len..].copy_from_slice(&new_crc.to_le_bytes());
        assert_eq!(
            TheaterLaunchPacket::decode(&bad_ver),
            Err(HandoffError::UnsupportedVersion(99))
        );

        // Bit flip detected by CRC-32
        let mut corrupted = valid;
        corrupted[20] ^= 0x80;
        assert!(matches!(
            TheaterLaunchPacket::decode(&corrupted),
            Err(HandoffError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn subtitle_tracks_and_chapter_markers_serialize_and_validate() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let mut packet = sample_packet(&mut bridge);
        packet.subtitles.push(SubtitleTrackRef {
            language: String::from("es-MX"),
            label: String::from("Spanish (Latin America)"),
            format: SubtitleFormatKind::Srt,
            offset_ms: -4_250,
            forced: false,
            uri: String::from("https://subs.local/es.srt"),
        });
        packet.chapters.push(ChapterMarker {
            start_pts_us: 2_400_000_000,
            end_pts_us: 8_880_000_000,
            title: String::from("Limbo & Finale"),
        });

        let wire = packet.encode().expect("encode with 3 subs and 3 chapters");
        let decoded = TheaterLaunchPacket::decode(&wire).expect("decode should succeed");

        assert_eq!(decoded.subtitles.len(), 3);
        assert_eq!(decoded.subtitles[2].language, "es-MX");
        assert_eq!(decoded.subtitles[2].format, SubtitleFormatKind::Srt);
        assert_eq!(decoded.subtitles[2].offset_ms, -4_250);
        assert!(!decoded.subtitles[2].forced);

        assert_eq!(decoded.chapters.len(), 3);
        assert_eq!(decoded.chapters[2].start_pts_us, 2_400_000_000);
        assert_eq!(decoded.chapters[2].end_pts_us, 8_880_000_000);
        assert_eq!(decoded.chapters[2].title, "Limbo & Finale");

        // Invalid chapter range (end < start) is rejected
        packet.chapters[1].end_pts_us = packet.chapters[1].start_pts_us - 1;
        assert_eq!(packet.encode(), Err(HandoffError::InvalidChapter(1)));
    }

    #[test]
    fn collar_capability_token_enforces_signature_expiry_and_scope() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let packet = sample_packet(&mut bridge);
        let wire = bridge
            .prepare_handoff(packet.clone(), 1_500_000_000)
            .expect("valid packet encodes");

        // Expired token rejected
        assert_eq!(
            bridge.receive_handoff(&wire, 2_000_000_001),
            Err(HandoffError::CollarTokenExpired {
                expires_at_us: 2_000_000_000,
                now_us: 2_000_000_001,
            })
        );

        // Wrong Collar secret on receiver rejected
        let wrong_bridge = TheaterHandoffBridge::new([0xaa; 32]);
        assert_eq!(
            wrong_bridge.receive_handoff(&wire, 1_500_000_000),
            Err(HandoffError::CollarInvalidSignature)
        );

        // Tampered source URL (re-encoded with valid CRC) fails MAC binding
        let mut tampered_source = packet.clone();
        tampered_source.source = String::from("https://evil.example/hijack.m3u8");
        let tampered_wire = tampered_source
            .encode()
            .expect("raw encode skips Collar check");
        assert_eq!(
            bridge.receive_handoff(&tampered_wire, 1_500_000_000),
            Err(HandoffError::CollarInvalidSignature)
        );

        // Missing HDR10 / Swarm scope rejected
        let mut limited = packet;
        limited.collar_token = bridge.mint_collar_token(
            "brootlite.collar",
            COLLAR_CAP_THEATER_LAUNCH, // missing SWARM_STREAM and HDR10_OUT
            2_000_000_000,
            &limited.media_id,
            &limited.source,
        );
        let required =
            COLLAR_CAP_THEATER_LAUNCH | COLLAR_CAP_SWARM_STREAM | COLLAR_CAP_HDR10_OUT;
        assert_eq!(
            bridge.prepare_handoff(limited, 1_500_000_000),
            Err(HandoffError::CollarInsufficientScope {
                required,
                granted: COLLAR_CAP_THEATER_LAUNCH,
            })
        );
    }

    #[test]
    fn resume_bookmark_thresholds_ignore_under_5_save_5_to_95_and_complete_at_95() {
        let mut store = ResumeBookmarkStore::new();
        let duration = 1_000_000_000u64; // 1000s

        // 4.9% (< 5%) is ignored
        assert_eq!(
            store.record_progress("m1", "Movie One", 49_999_999, duration, 100),
            BookmarkOutcome::IgnoredUnderThreshold
        );
        assert!(store.get("m1").is_none());

        // Exactly 5% is saved
        assert_eq!(
            store.record_progress("m1", "Movie One", 50_000_000, duration, 200),
            BookmarkOutcome::SavedForResume
        );
        let b = store.get("m1").expect("m1 should be saved");
        assert_eq!(b.resume_pts_us, 50_000_000);
        assert_eq!(b.progress_pct(), 5);
        assert!(!b.completed);

        // 94.9% (< 95%) remains saved for resume
        assert_eq!(
            store.record_progress("m1", "Movie One", 949_999_999, duration, 300),
            BookmarkOutcome::SavedForResume
        );
        let b2 = store.get("m1").expect("m1 should still be saved");
        assert_eq!(b2.resume_pts_us, 949_999_999);
        assert!(!b2.completed);

        // Exactly 95% marks item completed and removes it from Continue Watching
        assert_eq!(
            store.record_progress("m1", "Movie One", 950_000_000, duration, 400),
            BookmarkOutcome::MarkedCompleted
        );
        assert!(store.is_completed("m1"));
        assert_eq!(store.active_resume_pts_us("m1"), None);
        assert!(store.continue_watching_queue().is_empty());
    }

    #[test]
    fn continue_watching_queue_orders_most_recent_first_and_excludes_completed() {
        let mut store = ResumeBookmarkStore::new();
        let dur = 100_000_000u64;

        store.record_progress("ep-1", "Episode 1", 40_000_000, dur, 1_000);
        store.record_progress("ep-2", "Episode 2", 60_000_000, dur, 3_000);
        store.record_progress("ep-3", "Episode 3", 96_000_000, dur, 4_000); // completed
        store.record_progress("ep-4", "Episode 4", 20_000_000, dur, 2_000);
        // Tie timestamp with ep-4 to verify deterministic media_id tie-break
        store.record_progress("ep-0", "Episode 0", 25_000_000, dur, 2_000);

        let queue = store.continue_watching_queue();
        let ids: Vec<&str> = queue.iter().map(|b| b.media_id.as_str()).collect();
        assert_eq!(ids, vec!["ep-2", "ep-0", "ep-4", "ep-1"]);
    }

    #[test]
    fn bridge_hydrates_resume_pts_from_bookmark_store_when_zero() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let dur = 7_200_000_000u64;
        assert_eq!(
            bridge.record_playback_progress("tt1375666", "Inception", 3_600_000_000, dur, 500),
            BookmarkOutcome::SavedForResume
        );

        let mut packet = sample_packet(&mut bridge);
        packet.resume_pts_us = 0; // request auto-hydration

        let wire = bridge
            .prepare_handoff(packet, 1_500_000_000)
            .expect("prepare should hydrate and encode");
        let decoded = bridge
            .receive_handoff(&wire, 1_500_000_000)
            .expect("receive should succeed");

        assert_eq!(decoded.resume_pts_us, 3_600_000_000);
    }

    #[test]
    fn direct_url_sdr_stereo_handoff_requires_only_theater_launch_scope() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let media_id = "local-demo-01";
        let source = "https://cdn.sexos.local/streams/demo.m3u8";
        let token = bridge.mint_collar_token(
            "brootlite.collar",
            COLLAR_CAP_THEATER_LAUNCH,
            5_000_000_000,
            media_id,
            source,
        );
        let packet = TheaterLaunchPacket {
            media_id: String::from(media_id),
            source_kind: StreamSourceKind::DirectUrl,
            source: String::from(source),
            title: String::from("SexOS Demo Reel"),
            resume_pts_us: 0,
            duration_us: 120_000_000,
            issued_at_us: 1_000_000_000,
            capabilities: TheaterCapabilities::sdr_stereo(),
            subtitles: Vec::new(),
            chapters: Vec::new(),
            collar_token: token,
        };

        let wire = bridge
            .prepare_handoff(packet.clone(), 1_000_000_000)
            .expect("direct SDR launch needs only COLLAR_CAP_THEATER_LAUNCH");
        let decoded = bridge
            .receive_handoff(&wire, 1_000_000_000)
            .expect("receive should succeed");
        assert_eq!(decoded, packet);
    }

    #[test]
    fn unknown_header_flags_and_trailing_bytes_rejected() {
        let mut bridge = TheaterHandoffBridge::new(TEST_SECRET);
        let packet = sample_packet(&mut bridge);
        let valid = packet.encode().expect("encode valid");

        // Set unknown capability flag bit (bit 15) and update CRC
        let mut bad_flags = valid.clone();
        let body_len = bad_flags.len() - 4;
        bad_flags[7] |= 0x80;
        let crc = crc32_ieee(&bad_flags[..body_len]);
        bad_flags[body_len..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            TheaterLaunchPacket::decode(&bad_flags),
            Err(HandoffError::InvalidHeaderFlags)
        );

        // Append trailing garbage before CRC
        let mut trailing = valid[..body_len].to_vec();
        trailing.extend_from_slice(&[0xde, 0xad]);
        let crc2 = crc32_ieee(&trailing);
        trailing.extend_from_slice(&crc2.to_le_bytes());
        assert_eq!(
            TheaterLaunchPacket::decode(&trailing),
            Err(HandoffError::TrailingBytes)
        );
    }
}
