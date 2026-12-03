// SPDX-License-Identifier: GPL-3.0-only
//! Brootlite Unified Cinema Streaming Pipeline (`#![no_std]` + `alloc`).
//!
//! Orchestrates the end-to-end Brootlite media flow in a single [`BrootliteSession`]:
//! 1. **Sandboxed Addon Resolution** (`resolve_streams`): fans out across [`AddonRouter`]
//!    while enforcing [`SandboxGate`] domain, scheme, path-traversal, timeout, and
//!    payload-size limits, then ranks candidates by resolution, codec, seeders, and latency.
//! 2. **Swarm Streaming Playback** (`start_swarm_playback`): initializes
//!    [`SwarmPieceScheduler`] with sequential playhead-buffer + moov-atom tail priority
//!    so playback starts instantaneously while rarest-first maintains swarm health, paired
//!    with [`TitForTatScheduler`] peer unchoking.
//! 3. **Smart Subtitles** (`attach_subtitles`): auto-detects and parses SRT / WebVTT / ASS
//!    via [`smart_subs`], supports instant millisecond offset shifting and exact rational
//!    FPS drift resync (`23.976 <-> 25.0`), and serves `O(log N)` live cue lookups.
//! 4. **Qupid Cinema Handoff** (`build_qupid_handoff`): validates security boundaries and
//!    emits a wire-compatible `SXCH` v1 binary handoff packet (matching Qupid's
//!    `apps/play/src/cinema_receiver.rs`) for seamless Cinema Fullscreen or PiP launch.
//!
//! Compiles into Brootlite (`x86_64-sex-app.json`) and is directly host-testable via:
//! `rustc --edition=2021 --test apps/brootlite/src/cinema_pipeline.rs`.

#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

#[cfg(test)]
#[path = "addon_sandbox.rs"]
mod addon_sandbox;

#[cfg(test)]
#[path = "catalog_rank.rs"]
mod catalog_rank;

#[cfg(test)]
#[path = "smart_subs.rs"]
mod smart_subs;

#[cfg(test)]
#[path = "swarm_sched.rs"]
mod swarm_sched;

#[cfg(not(test))]
use crate::addon_sandbox;
#[cfg(not(test))]
use crate::catalog_rank;
#[cfg(not(test))]
use crate::smart_subs;
#[cfg(not(test))]
use crate::swarm_sched;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use addon_sandbox::{
    parse_manifest_json, AddonManifest, AddonRouter, FanoutTarget, GateError, ResourceKind,
    RouterConfig,
};
use catalog_rank::{
    AudioChannels, RankerConfig, Resolution, StreamCandidate, StreamRanker, VideoCodec,
};
use smart_subs::{detect_format, SubtitleCue, SubtitleFormat, SubtitleTrack};
use swarm_sched::{
    CancelRequest, PieceAssignment, PieceSchedulerConfig, SwarmPieceScheduler, TitForTatConfig,
    TitForTatScheduler,
};

// ============================================================================
// SXCH v1 Wire Constants (byte-identical to Qupid `apps/play/src/cinema_receiver.rs`)
// ============================================================================

/// 4-byte wire magic identifying a Brootlite/Kaleidoscope -> Qupid Cinema Handoff packet.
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

/// Default sequential playhead pieces required before declaring instant playback ready.
pub const DEFAULT_PLAYBACK_READY_PIECES: usize = 4;

// ============================================================================
// Pipeline Errors
// ============================================================================

/// Unified error type for [`BrootliteSession`] pipeline operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineError {
    /// Addon sandbox rejected the request or response.
    Sandbox(GateError),
    /// No stream candidates were resolved from any eligible addon.
    NoStreamsResolved,
    /// Invalid swarm geometry (zero pieces or zero piece length).
    InvalidSwarmConfig,
    /// Subtitle input parsed to zero valid cues.
    InvalidSubtitleData,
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
    /// String field exceeded `u16::MAX` UTF-8 bytes.
    FieldTooLong,
    /// Chapter count exceeded [`MAX_HANDOFF_CHAPTERS`].
    TooManyChapters,
    /// Encoded or incoming `SXCH` packet exceeded [`MAX_SXCH_PACKET_BYTES`].
    PacketTooLarge,
    /// Input packet was shorter than minimum length or truncated mid-field.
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
    /// Packet FNV-1a checksum mismatch.
    ChecksumMismatch,
    /// Unexpected trailing bytes after the payload before the checksum.
    TrailingBytes,
}

impl From<GateError> for PipelineError {
    fn from(err: GateError) -> Self {
        Self::Sandbox(err)
    }
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sandbox(e) => write!(f, "addon sandbox error: {:?}", e),
            Self::NoStreamsResolved => write!(f, "no streams resolved"),
            Self::InvalidSwarmConfig => write!(f, "invalid swarm configuration"),
            Self::InvalidSubtitleData => write!(f, "subtitle payload contained no valid cues"),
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

// ============================================================================
// Discovery & Sandboxed Addon Resolution Types
// ============================================================================

/// Media lookup query dispatched across sandboxed addons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaQuery {
    /// Canonical Stremio/IMDb identifier (e.g. `"tt1375666"` or `"tt0903747:1:1"`).
    pub media_id: String,
    /// Media category (`"movie"`, `"series"`, etc.).
    pub media_type: String,
    /// Display title used for playback and Qupid handoff.
    pub title: String,
}

impl MediaQuery {
    pub fn new(
        media_id: impl Into<String>,
        media_type: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            media_id: media_id.into(),
            media_type: media_type.into(),
            title: title.into(),
        }
    }

    /// Canonical Stremio v3 stream endpoint suffix (`stream/<type>/<id>.json`).
    pub fn stream_path_suffix(&self) -> String {
        format!("stream/{}/{}.json", self.media_type, self.media_id)
    }
}

/// Raw stream candidate returned by a single addon response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddonRawStream {
    pub stream_url: String,
    pub title: String,
    pub resolution_hint: String,
    pub seeders: Option<u32>,
    pub is_direct: bool,
    pub is_external: bool,
    pub info_hash: Option<String>,
    pub bitrate_bps: Option<u32>,
    pub codecs: Option<String>,
    pub audio_track: Option<String>,
    pub format: Option<StreamFormat>,
}

impl AddonRawStream {
    pub fn direct(
        stream_url: impl Into<String>,
        title: impl Into<String>,
        resolution_hint: impl Into<String>,
    ) -> Self {
        Self {
            stream_url: stream_url.into(),
            title: title.into(),
            resolution_hint: resolution_hint.into(),
            seeders: None,
            is_direct: true,
            is_external: false,
            info_hash: None,
            bitrate_bps: None,
            codecs: None,
            audio_track: None,
            format: None,
        }
    }

    pub fn swarm(
        stream_url: impl Into<String>,
        title: impl Into<String>,
        resolution_hint: impl Into<String>,
        seeders: u32,
        info_hash: impl Into<String>,
    ) -> Self {
        Self {
            stream_url: stream_url.into(),
            title: title.into(),
            resolution_hint: resolution_hint.into(),
            seeders: Some(seeders),
            is_direct: false,
            is_external: false,
            info_hash: Some(info_hash.into()),
            bitrate_bps: None,
            codecs: None,
            audio_track: None,
            format: Some(StreamFormat::Progressive),
        }
    }
}

/// Result returned by a caller-provided transport fetcher for one sandboxed fan-out target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddonFetchOutcome {
    /// Addon responded with `payload_bytes` in `latency_ms` milliseconds.
    Ok {
        payload_bytes: usize,
        latency_ms: u32,
        streams: Vec<AddonRawStream>,
    },
    /// Transport error or timeout.
    TransportError,
}

/// A sandbox-verified, ranked stream candidate ready for playback or Qupid handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStream {
    pub addon_id: String,
    pub addon_latency_ms: u32,
    pub candidate: StreamCandidate,
    pub composite_score: i32,
    pub raw: AddonRawStream,
}

/// Record of an addon request or response blocked by [`SandboxGate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddonRejection {
    pub addon_id: String,
    pub url: String,
    pub error: GateError,
}

/// Summary report returned by [`BrootliteSession::resolve_streams`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolveReport {
    pub targets_contacted: usize,
    pub streams: Vec<ResolvedStream>,
    pub rejections: Vec<AddonRejection>,
}

// ============================================================================
// Swarm Playback State
// ============================================================================

/// Active P2P swarm playback controller combining sequential-head + moov-tail +
/// rarest-first piece scheduling with tit-for-tat peer unchoking.
pub struct SwarmPlaybackState {
    pub info_hash: String,
    pub piece_length_bytes: u64,
    config: PieceSchedulerConfig,
    head_ready_pieces: usize,
    require_moov_tail: bool,
    completed: Vec<bool>,
    scheduler: SwarmPieceScheduler,
    unchoker: TitForTatScheduler,
}

impl SwarmPlaybackState {
    pub fn new(
        info_hash: impl Into<String>,
        total_pieces: usize,
        piece_length_bytes: u64,
        config: PieceSchedulerConfig,
    ) -> Result<Self, PipelineError> {
        if total_pieces == 0 || piece_length_bytes == 0 {
            return Err(PipelineError::InvalidSwarmConfig);
        }
        let head_ready_pieces = DEFAULT_PLAYBACK_READY_PIECES
            .min(config.head_window.max(1))
            .min(total_pieces);
        let require_moov_tail = config.tail_window > 0 && total_pieces > config.tail_window;
        Ok(Self {
            info_hash: info_hash.into(),
            piece_length_bytes,
            config,
            head_ready_pieces,
            require_moov_tail,
            completed: vec![false; total_pieces],
            scheduler: SwarmPieceScheduler::new(total_pieces, config),
            unchoker: TitForTatScheduler::new(TitForTatConfig::default()),
        })
    }

    /// Configures the sequential playhead readiness threshold and whether moov-atom tail
    /// completion is required before reporting instant playback readiness.
    pub fn set_readiness_policy(&mut self, head_ready_pieces: usize, require_moov_tail: bool) {
        self.head_ready_pieces = head_ready_pieces.max(1).min(self.scheduler.total_pieces());
        self.require_moov_tail = require_moov_tail;
    }

    /// Registers a seeder peer that holds all pieces.
    pub fn add_seeder(&mut self, peer_id: u32, now_ms: u64) {
        self.scheduler.set_peer_seeder(peer_id);
        self.unchoker.add_peer(peer_id, now_ms);
    }

    /// Registers a peer with a partial piece bitfield.
    pub fn set_peer_pieces(&mut self, peer_id: u32, have_pieces: &[usize], now_ms: u64) {
        self.scheduler.set_peer_pieces(peer_id, have_pieces);
        self.unchoker.add_peer(peer_id, now_ms);
    }

    /// Removes a disconnected peer from both schedulers.
    pub fn remove_peer(&mut self, peer_id: u32) {
        self.scheduler.remove_peer(peer_id);
        self.unchoker.remove_peer(peer_id);
    }

    /// Selects and reserves the next piece for `peer_id`.
    pub fn next_piece_for_peer(&mut self, peer_id: u32) -> Option<PieceAssignment> {
        self.scheduler.next_piece_for_peer(peer_id)
    }

    /// Marks `piece` as verified/completed and returns any endgame cancel notifications.
    pub fn mark_piece_complete(&mut self, piece: usize, from_peer: u32) -> Vec<CancelRequest> {
        if piece < self.completed.len() {
            self.completed[piece] = true;
        }
        let cancels = self.scheduler.mark_piece_complete(piece, from_peer);
        if self.scheduler.remaining_count() == 0 {
            self.unchoker.set_seeding(true);
        }
        cancels
    }

    /// Seeks the playback head to a specific piece index.
    pub fn seek_to_piece(&mut self, piece: usize) {
        self.scheduler.set_playhead(piece);
    }

    /// Seeks the playback head to the piece containing `byte_offset`.
    pub fn seek_to_byte_offset(&mut self, byte_offset: u64) {
        let piece = (byte_offset / self.piece_length_bytes) as usize;
        self.scheduler.set_playhead(piece);
    }

    /// Current playhead piece index.
    pub fn playhead(&self) -> usize {
        self.scheduler.playhead()
    }

    /// Number of contiguous completed pieces starting from the current playhead.
    pub fn contiguous_head_pieces(&self) -> usize {
        self.scheduler.contiguous_buffer_from_playhead()
    }

    /// Contiguous buffered bytes ahead of the current playhead.
    pub fn buffered_bytes_ahead(&self) -> u64 {
        (self.contiguous_head_pieces() as u64).saturating_mul(self.piece_length_bytes)
    }

    /// Returns true if all moov-atom tail pieces `[total - tail_window .. total]` are complete.
    pub fn is_moov_tail_ready(&self) -> bool {
        let total = self.completed.len();
        if self.config.tail_window == 0 || total == 0 {
            return true;
        }
        let tail_start = total.saturating_sub(self.config.tail_window);
        self.completed[tail_start..total].iter().all(|&done| done)
    }

    /// Returns true once enough sequential playhead pieces (and moov tail, if required)
    /// are available for instant playback without stalling.
    pub fn is_playback_ready(&self) -> bool {
        self.contiguous_head_pieces() >= self.head_ready_pieces
            && (!self.require_moov_tail || self.is_moov_tail_ready())
    }

    /// Completion progress in permille (`0..=1000`).
    pub fn completion_permille(&self) -> u16 {
        self.scheduler.completion_permille()
    }

    /// Borrows the underlying piece scheduler.
    pub fn scheduler(&self) -> &SwarmPieceScheduler {
        &self.scheduler
    }

    /// Borrows the underlying tit-for-tat unchoker.
    pub fn unchoker_mut(&mut self) -> &mut TitForTatScheduler {
        &mut self.unchoker
    }
}

// ============================================================================
// Subtitle Sync & Attachment Types
// ============================================================================

/// Subtitle timing adjustment applied to an attached [`SubtitleTrack`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubtitleSyncMode {
    /// Fixed millisecond offset (positive delays, negative advances).
    OffsetMs(i64),
    /// Resync `23.976` fps (`24000/1001`) subtitles to `25.0` fps PAL playback.
    Fps23976To25,
    /// Resync `25.0` fps PAL subtitles to `23.976` fps (`24000/1001`) NTSC playback.
    Fps25To23976,
    /// General exact rational FPS resync (`src_num/src_den -> dst_num/dst_den`).
    FpsRational {
        src_num: u64,
        src_den: u64,
        dst_num: u64,
        dst_den: u64,
    },
}

/// Active subtitle track bound to a [`BrootliteSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachedSubtitle {
    pub track_id: String,
    pub language: String,
    pub format: SubtitleFormat,
    pub track: SubtitleTrack,
}

// ============================================================================
// Qupid SXCH v1 Wire Types & Handoff Builder
// ============================================================================

/// Target Qupid presentation mode for an outgoing Cinema handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CinemaDisplayMode {
    /// Dedicated borderless Cinema / Theater Mode window.
    CinemaFullscreen,
    /// Floating Picture-in-Picture overlay window.
    PictureInPicture,
}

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
    #[inline]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Hls),
            1 => Some(Self::Dash),
            2 => Some(Self::Progressive),
            _ => None,
        }
    }

    /// Infers container format from a media URL path.
    pub fn infer_from_url(url: &str) -> Self {
        let base = url.split(['?', '#']).next().unwrap_or(url);
        let lower = to_ascii_lower(base);
        if lower.ends_with(".m3u8") {
            Self::Hls
        } else if lower.ends_with(".mpd") {
            Self::Dash
        } else {
            Self::Progressive
        }
    }
}

/// ABR variant descriptor carried inside an `SXCH` v1 packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffAbrVariant {
    pub quality_id: u32,
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub codecs: String,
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

/// Origin-scoped authentication & referrer boundary matching Qupid's `cinema_receiver.rs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffSecurityScope {
    pub origin: String,
    pub referrer: Option<String>,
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

    /// Derives a credential-free security scope from an HTTP(S) stream URL.
    pub fn for_stream_url(stream_url: &str) -> Result<Self, PipelineError> {
        let parsed = parse_http_origin(stream_url)?;
        Ok(Self {
            origin: parsed.canonical(),
            referrer: None,
            cookie_token: None,
        })
    }

    /// Validates scheme, origin matching, and header-injection safety.
    pub fn validate_for_stream(&self, stream_url: &str) -> Result<(), PipelineError> {
        let stream_origin = parse_http_origin(stream_url)?;
        let scope_origin = parse_http_origin(&self.origin)?;

        if stream_origin != scope_origin {
            if self.cookie_token.is_some() {
                return Err(PipelineError::CrossOriginTokenLeakage);
            }
            if self.referrer.is_some() {
                return Err(PipelineError::CrossOriginReferrer);
            }
            return Err(PipelineError::OriginMismatch);
        }

        if let Some(ref referrer) = self.referrer {
            if contains_header_control_chars(referrer) {
                return Err(PipelineError::InvalidHeaderValue);
            }
            let ref_origin = parse_http_origin(referrer)?;
            if ref_origin != scope_origin {
                return Err(PipelineError::CrossOriginReferrer);
            }
        }

        if let Some(ref token) = self.cookie_token {
            if token.is_empty() || contains_header_control_chars(token) {
                return Err(PipelineError::InvalidHeaderValue);
            }
        }

        Ok(())
    }
}

/// Wire-compatible `SXCH` v1 handoff packet (matches `apps/play/src/cinema_receiver.rs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SxchPacket {
    pub stream_url: String,
    pub format: StreamFormat,
    pub title: String,
    pub abr_variant: Option<HandoffAbrVariant>,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    pub playback_rate_milli: u32,
    pub active_subtitle_track: Option<String>,
    pub active_audio_track: Option<String>,
    pub chapters: Vec<CinemaChapter>,
    pub security_scope: HandoffSecurityScope,
}

impl SxchPacket {
    pub fn validate(&self) -> Result<(), PipelineError> {
        if self.playback_rate_milli == 0 {
            return Err(PipelineError::InvalidPlaybackRate);
        }
        if let Some(dur) = self.duration_ms {
            if dur != LIVE_DURATION_MS && self.position_ms > dur {
                return Err(PipelineError::PositionExceedsDuration);
            }
        }
        if self.chapters.len() > MAX_HANDOFF_CHAPTERS {
            return Err(PipelineError::TooManyChapters);
        }
        self.security_scope.validate_for_stream(&self.stream_url)?;
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, PipelineError> {
        encode_sxch_v1(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, PipelineError> {
        decode_sxch_v1(bytes)
    }
}

/// Parameters for [`BrootliteSession::build_qupid_handoff`].
#[derive(Clone, Debug)]
pub struct HandoffRequest {
    /// Target Qupid presentation mode (Cinema Fullscreen or PiP).
    pub display_mode: CinemaDisplayMode,
    /// Optional explicit stream URL (e.g. local swarm HTTP bridge). Defaults to selected resolved stream.
    pub stream_url_override: Option<String>,
    /// Optional title override. Defaults to session query title or stream title.
    pub title_override: Option<String>,
    /// Exact resume position in milliseconds.
    pub position_ms: u64,
    /// Optional stream duration in milliseconds (`Some(LIVE_DURATION_MS)` for live).
    pub duration_ms: Option<u64>,
    /// Playback rate in thousandths (`1000` = `1.0x`).
    pub playback_rate_milli: u32,
    /// Optional explicit audio track identifier override.
    pub audio_track_override: Option<String>,
    /// Optional chapters to attach.
    pub chapters: Vec<CinemaChapter>,
    /// Optional explicit security scope. When `None`, derived credential-free from `stream_url`.
    pub security_scope: Option<HandoffSecurityScope>,
}

impl Default for HandoffRequest {
    fn default() -> Self {
        Self {
            display_mode: CinemaDisplayMode::CinemaFullscreen,
            stream_url_override: None,
            title_override: None,
            position_ms: 0,
            duration_ms: None,
            playback_rate_milli: NORMAL_PLAYBACK_RATE_MILLI,
            audio_track_override: None,
            chapters: Vec::new(),
            security_scope: None,
        }
    }
}

/// Validated Qupid Cinema / PiP handoff payload produced by [`BrootliteSession::build_qupid_handoff`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QupidHandoffBundle {
    pub display_mode: CinemaDisplayMode,
    pub packet: SxchPacket,
    pub wire_bytes: Vec<u8>,
}

// ============================================================================
// Unified BrootliteSession Orchestrator
// ============================================================================

/// End-to-end Brootlite streaming pipeline session:
/// discovery -> sandboxed addon fan-out -> stream ranking -> swarm scheduling ->
/// smart subtitles -> Qupid `SXCH` v1 Cinema/PiP handoff.
pub struct BrootliteSession {
    router: AddonRouter,
    registered_ids: Vec<String>,
    ranker: StreamRanker,
    active_query: Option<MediaQuery>,
    resolved_streams: Vec<ResolvedStream>,
    selected_stream_idx: Option<usize>,
    swarm: Option<SwarmPlaybackState>,
    subtitle: Option<AttachedSubtitle>,
}

impl BrootliteSession {
    /// Creates a new unified session with default router and stream ranker configs.
    pub fn new() -> Self {
        Self::with_configs(RouterConfig::default(), RankerConfig::default())
    }

    /// Creates a new unified session with explicit router and ranker configurations.
    pub fn with_configs(router_config: RouterConfig, ranker_config: RankerConfig) -> Self {
        Self {
            router: AddonRouter::new(router_config),
            registered_ids: Vec::new(),
            ranker: StreamRanker::with_config(ranker_config),
            active_query: None,
            resolved_streams: Vec::new(),
            selected_stream_idx: None,
            swarm: None,
            subtitle: None,
        }
    }

    /// Registers a parsed [`AddonManifest`] into the sandboxed router.
    pub fn register_addon(&mut self, manifest: AddonManifest) {
        if !self.registered_ids.iter().any(|id| id == &manifest.id) {
            self.registered_ids.push(manifest.id.clone());
        }
        self.router.register_addon(manifest);
    }

    /// Parses a JSON capability manifest and registers it into the sandboxed router.
    pub fn register_addon_json(&mut self, json: &str) -> Result<String, addon_sandbox::ManifestError> {
        let manifest = parse_manifest_json(json)?;
        let id = manifest.id.clone();
        self.register_addon(manifest);
        Ok(id)
    }

    /// Borrows the underlying [`AddonRouter`].
    pub fn router(&self) -> &AddonRouter {
        &self.router
    }

    /// Mutably borrows the underlying [`AddonRouter`].
    pub fn router_mut(&mut self) -> &mut AddonRouter {
        &mut self.router
    }

    /// Borrows the currently resolved, ranked streams.
    pub fn resolved_streams(&self) -> &[ResolvedStream] {
        &self.resolved_streams
    }

    /// Selects a specific resolved stream index for playback/handoff.
    pub fn select_stream(&mut self, index: usize) -> Option<&ResolvedStream> {
        if index < self.resolved_streams.len() {
            self.selected_stream_idx = Some(index);
            self.resolved_streams.get(index)
        } else {
            None
        }
    }

    /// Returns the currently selected resolved stream (defaults to top-ranked index `0`).
    pub fn selected_stream(&self) -> Option<&ResolvedStream> {
        self.selected_stream_idx
            .and_then(|i| self.resolved_streams.get(i))
    }

    /// Fans out a media stream query across [`AddonRouter`] while enforcing [`SandboxGate`]
    /// domain, scheme, path-traversal, timeout, and payload-size permissions, then ranks all
    /// returned candidates by resolution, codec, seeders, and addon latency.
    pub fn resolve_streams<F>(
        &mut self,
        query: &MediaQuery,
        now_ms: u64,
        max_targets: usize,
        mut fetcher: F,
    ) -> Result<ResolveReport, PipelineError>
    where
        F: FnMut(&FanoutTarget) -> AddonFetchOutcome,
    {
        let path_suffix = query.stream_path_suffix();
        let mut report = ResolveReport::default();

        // First validate path traversal and plan eligible sandbox-checked targets.
        let targets = self
            .router
            .plan_fanout(ResourceKind::Stream, &path_suffix, now_ms, max_targets)?;

        // Audit any registered Stream-capable addons whose base_url failed SandboxGate
        // (e.g. undeclared domain or disallowed scheme) so callers see explicit rejections.
        let suffix_trimmed = path_suffix.trim_start_matches('/');
        for addon_id in &self.registered_ids {
            if targets.iter().any(|t| t.request.addon_id == *addon_id) {
                continue;
            }
            if let Some(manifest) = self.router.gate().manifest(addon_id) {
                if !manifest.supports_resource(ResourceKind::Stream) {
                    continue;
                }
                if let Some(base) = manifest.base_url.as_deref() {
                    let full_url = format!("{}/{}", base.trim_end_matches('/'), suffix_trimmed);
                    if let Err(err) = self.router.gate().check_request(
                        addon_id,
                        ResourceKind::Stream,
                        &full_url,
                        manifest.max_timeout_ms,
                    ) {
                        report.rejections.push(AddonRejection {
                            addon_id: addon_id.clone(),
                            url: full_url,
                            error: err,
                        });
                    }
                }
            }
        }

        for target in &targets {
            report.targets_contacted += 1;
            match fetcher(target) {
                AddonFetchOutcome::Ok {
                    payload_bytes,
                    latency_ms,
                    streams,
                } => {
                    // Enforce manifest max_response_bytes.
                    if let Err(err) = self
                        .router
                        .gate()
                        .check_response_size(&target.request.addon_id, payload_bytes)
                    {
                        self.router.record_failure(&target.request.addon_id, now_ms);
                        report.rejections.push(AddonRejection {
                            addon_id: target.request.addon_id.clone(),
                            url: target.request.url.clone(),
                            error: err,
                        });
                        continue;
                    }

                    // Enforce manifest max_timeout_ms.
                    if latency_ms > target.request.timeout_ms {
                        self.router.record_failure(&target.request.addon_id, now_ms);
                        report.rejections.push(AddonRejection {
                            addon_id: target.request.addon_id.clone(),
                            url: target.request.url.clone(),
                            error: GateError::TimeoutExceeded {
                                requested_ms: latency_ms,
                                max_ms: target.request.timeout_ms,
                            },
                        });
                        continue;
                    }

                    self.router
                        .record_success(&target.request.addon_id, latency_ms);

                    let lat_adj = latency_rank_adjustment(latency_ms);
                    for raw in streams {
                        let candidate = StreamCandidate::from_metadata(
                            &raw.title,
                            &raw.resolution_hint,
                            raw.seeders,
                            raw.is_direct,
                            raw.is_external,
                        );
                        let base_score = self.ranker.score(&candidate);
                        report.streams.push(ResolvedStream {
                            addon_id: target.request.addon_id.clone(),
                            addon_latency_ms: latency_ms,
                            candidate,
                            composite_score: base_score.saturating_add(lat_adj),
                            raw,
                        });
                    }
                }
                AddonFetchOutcome::TransportError => {
                    self.router.record_failure(&target.request.addon_id, now_ms);
                }
            }
        }

        // Deterministic ranking: highest composite score, lowest latency, highest seeders, addon_id.
        report.streams.sort_by(|a, b| {
            b.composite_score
                .cmp(&a.composite_score)
                .then_with(|| a.addon_latency_ms.cmp(&b.addon_latency_ms))
                .then_with(|| b.candidate.seeders.cmp(&a.candidate.seeders))
                .then_with(|| a.addon_id.cmp(&b.addon_id))
        });

        self.active_query = Some(query.clone());
        self.resolved_streams = report.streams.clone();
        self.selected_stream_idx = if self.resolved_streams.is_empty() {
            None
        } else {
            Some(0)
        };

        Ok(report)
    }

    /// Initializes the hybrid [`SwarmPlaybackState`] with sequential playhead-buffer +
    /// moov-atom tail priority so playback starts instantaneously while rarest-first
    /// maintains swarm health.
    pub fn start_swarm_playback(
        &mut self,
        info_hash: impl Into<String>,
        total_pieces: usize,
        piece_length_bytes: u64,
        config: PieceSchedulerConfig,
    ) -> Result<&mut SwarmPlaybackState, PipelineError> {
        let state = SwarmPlaybackState::new(info_hash, total_pieces, piece_length_bytes, config)?;
        self.swarm = Some(state);
        Ok(self.swarm.as_mut().unwrap())
    }

    /// Borrows the active swarm playback state, if started.
    pub fn swarm(&self) -> Option<&SwarmPlaybackState> {
        self.swarm.as_ref()
    }

    /// Mutably borrows the active swarm playback state, if started.
    pub fn swarm_mut(&mut self) -> Option<&mut SwarmPlaybackState> {
        self.swarm.as_mut()
    }

    /// Parses an SRT, WebVTT, or ASS/SSA subtitle payload via [`smart_subs`] and attaches
    /// it to the session for live `O(log N)` cue lookup and Qupid handoff.
    pub fn attach_subtitles(
        &mut self,
        track_id: impl Into<String>,
        language: impl Into<String>,
        raw_content: &str,
    ) -> Result<usize, PipelineError> {
        let format = detect_format(raw_content);
        let track = SubtitleTrack::parse(raw_content);
        if track.is_empty() {
            return Err(PipelineError::InvalidSubtitleData);
        }
        let cue_count = track.len();
        self.subtitle = Some(AttachedSubtitle {
            track_id: track_id.into(),
            language: language.into(),
            format,
            track,
        });
        Ok(cue_count)
    }

    /// Applies an instant offset shift or exact rational FPS drift resync (`23.976 <-> 25.0`)
    /// to the currently attached subtitle track.
    pub fn resync_subtitles(&mut self, mode: SubtitleSyncMode) -> bool {
        let Some(ref mut sub) = self.subtitle else {
            return false;
        };
        match mode {
            SubtitleSyncMode::OffsetMs(delta_ms) => sub.track.shift_offset_ms(delta_ms),
            SubtitleSyncMode::Fps23976To25 => sub.track.resync_23976_to_25(),
            SubtitleSyncMode::Fps25To23976 => sub.track.resync_25_to_23976(),
            SubtitleSyncMode::FpsRational {
                src_num,
                src_den,
                dst_num,
                dst_den,
            } => sub
                .track
                .resync_fps_rational(src_num, src_den, dst_num, dst_den),
        }
        true
    }

    /// `O(log N)` live subtitle cue lookup at `time_ms`.
    pub fn subtitle_cue_at(&self, time_ms: u64) -> Option<&SubtitleCue> {
        self.subtitle.as_ref()?.track.cue_at(time_ms)
    }

    /// `O(log N + k)` lookup returning all active overlapping subtitle cues at `time_ms`.
    pub fn active_subtitle_cues_at(&self, time_ms: u64) -> Vec<&SubtitleCue> {
        match self.subtitle.as_ref() {
            Some(sub) => sub.track.active_cues_at(time_ms),
            None => Vec::new(),
        }
    }

    /// Borrows the attached subtitle metadata and track.
    pub fn attached_subtitle(&self) -> Option<&AttachedSubtitle> {
        self.subtitle.as_ref()
    }

    /// Builds and validates a wire-compatible `SXCH` v1 handoff bundle matching Qupid's
    /// `apps/play/src/cinema_receiver.rs` for launching in Cinema Fullscreen or PiP mode.
    pub fn build_qupid_handoff(
        &self,
        req: &HandoffRequest,
    ) -> Result<QupidHandoffBundle, PipelineError> {
        let selected = self.selected_stream();

        let stream_url = match req.stream_url_override.as_ref() {
            Some(url) => url.clone(),
            None => selected
                .map(|s| s.raw.stream_url.clone())
                .ok_or(PipelineError::NoStreamsResolved)?,
        };

        let title = match req.title_override.as_ref() {
            Some(t) => t.clone(),
            None => self
                .active_query
                .as_ref()
                .map(|q| q.title.clone())
                .or_else(|| selected.map(|s| s.raw.title.clone()))
                .unwrap_or_else(|| "Brootlite Stream".to_string()),
        };

        let format = selected
            .and_then(|s| s.raw.format)
            .unwrap_or_else(|| StreamFormat::infer_from_url(&stream_url));

        let abr_variant = selected.and_then(|s| build_abr_variant(s));

        let active_subtitle_track = self.subtitle.as_ref().map(|s| s.track_id.clone());

        let active_audio_track = req
            .audio_track_override
            .clone()
            .or_else(|| selected.and_then(|s| s.raw.audio_track.clone()))
            .or_else(|| selected.and_then(|s| audio_track_from_channels(s.candidate.audio_channels)));

        let security_scope = match req.security_scope.clone() {
            Some(scope) => scope,
            None => HandoffSecurityScope::for_stream_url(&stream_url)?,
        };

        let packet = SxchPacket {
            stream_url,
            format,
            title,
            abr_variant,
            position_ms: req.position_ms,
            duration_ms: req.duration_ms,
            playback_rate_milli: req.playback_rate_milli,
            active_subtitle_track,
            active_audio_track,
            chapters: req.chapters.clone(),
            security_scope,
        };

        let wire_bytes = encode_sxch_v1(&packet)?;
        Ok(QupidHandoffBundle {
            display_mode: req.display_mode,
            packet,
            wire_bytes,
        })
    }
}

impl Default for BrootliteSession {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// Ranking & Metadata Helpers
// ============================================================================

/// Converts addon response latency (ms) into a smooth ranking bonus/penalty.
/// Low-latency addons (`<= 50 ms`) gain up to `+60` points; slow addons (`>= 2000 ms`)
/// incur up to `-120` points.
fn latency_rank_adjustment(latency_ms: u32) -> i32 {
    if latency_ms <= 50 {
        60
    } else if latency_ms <= 150 {
        40
    } else if latency_ms <= 350 {
        15
    } else if latency_ms <= 800 {
        0
    } else if latency_ms <= 1_500 {
        -45
    } else {
        -120
    }
}

fn build_abr_variant(stream: &ResolvedStream) -> Option<HandoffAbrVariant> {
    let (width, height, default_bitrate) = match stream.candidate.resolution {
        Resolution::Uhd2160p => (3840, 2160, 18_000_000),
        Resolution::Fhd1080p => (1920, 1080, 6_500_000),
        Resolution::Hd720p => (1280, 720, 3_000_000),
        Resolution::Sd480p => (854, 480, 1_200_000),
        Resolution::Unknown => return None,
    };
    let bitrate_bps = stream.raw.bitrate_bps.unwrap_or(default_bitrate);
    let codecs = stream.raw.codecs.clone().unwrap_or_else(|| {
        match stream.candidate.codec {
            VideoCodec::H264 => "avc1.640028, mp4a.40.2",
            VideoCodec::Vp9 => "vp09.00.41.08, opus",
            VideoCodec::Hevc => "hvc1.1.6.L150, ec-3",
            VideoCodec::Av1 => "av01.0.08M.08, opus",
            VideoCodec::Unknown => "avc1.64001f, mp4a.40.2",
        }
        .to_string()
    });
    Some(HandoffAbrVariant {
        quality_id: height,
        width,
        height,
        bitrate_bps,
        codecs,
    })
}

fn audio_track_from_channels(ch: AudioChannels) -> Option<String> {
    match ch {
        AudioChannels::Atmos => Some("en-atmos".to_string()),
        AudioChannels::Surround7_1 => Some("en-7.1".to_string()),
        AudioChannels::Surround5_1 => Some("en-5.1".to_string()),
        AudioChannels::Stereo2_0 => Some("en-2.0".to_string()),
        AudioChannels::Mono1_0 => Some("en-1.0".to_string()),
        AudioChannels::Unknown => None,
    }
}

// ============================================================================
// SXCH v1 Binary Wire Codec (100% compatible with Qupid `cinema_receiver.rs`)
// ============================================================================

/// Validates and serializes an [`SxchPacket`] into a wire-compatible `SXCH` v1 buffer.
pub fn encode_sxch_v1(packet: &SxchPacket) -> Result<Vec<u8>, PipelineError> {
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
        u16::try_from(packet.chapters.len()).map_err(|_| PipelineError::TooManyChapters)?;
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
        return Err(PipelineError::PacketTooLarge);
    }
    Ok(buf)
}

/// Decodes and security-verifies a wire-compatible `SXCH` v1 binary packet.
pub fn decode_sxch_v1(bytes: &[u8]) -> Result<SxchPacket, PipelineError> {
    if bytes.len() < MIN_SXCH_PACKET_BYTES {
        return Err(PipelineError::TruncatedPacket);
    }
    if bytes.len() > MAX_SXCH_PACKET_BYTES {
        return Err(PipelineError::PacketTooLarge);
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
        return Err(PipelineError::ChecksumMismatch);
    }

    let mut cur = Cursor::new(body);
    let magic = cur.read_array::<4>()?;
    if magic != SXCH_MAGIC {
        return Err(PipelineError::InvalidMagic);
    }
    let version = cur.read_u8()?;
    if version != SXCH_VERSION_V1 {
        return Err(PipelineError::UnsupportedVersion(version));
    }
    let flags = cur.read_u8()?;
    if (flags & !KNOWN_FLAGS_MASK) != 0 {
        return Err(PipelineError::InvalidFlags);
    }
    let fmt_byte = cur.read_u8()?;
    let format =
        StreamFormat::from_u8(fmt_byte).ok_or(PipelineError::InvalidStreamFormat(fmt_byte))?;
    let reserved = cur.read_u8()?;
    if reserved != 0 {
        return Err(PipelineError::InvalidFlags);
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
        return Err(PipelineError::TooManyChapters);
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
        return Err(PipelineError::TrailingBytes);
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

// ============================================================================
// Origin Parser, FNV-1a Checksum & Wire Cursor Helpers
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

fn parse_http_origin(url: &str) -> Result<ParsedOrigin, PipelineError> {
    if url.is_empty() || contains_url_control_or_space(url) {
        return Err(PipelineError::InvalidUrl);
    }
    let Some(colon) = url.find(':') else {
        return Err(PipelineError::InvalidUrl);
    };
    let scheme = &url[..colon];
    let rest_after_colon = &url[colon + 1..];

    let is_https = if scheme.eq_ignore_ascii_case("https") {
        true
    } else if scheme.eq_ignore_ascii_case("http") {
        false
    } else {
        return Err(PipelineError::ForbiddenScheme);
    };

    let Some(after_slashes) = rest_after_colon.strip_prefix("//") else {
        return Err(PipelineError::InvalidUrl);
    };

    let authority_end = after_slashes
        .find(['/', '?', '#'])
        .unwrap_or(after_slashes.len());
    let authority = &after_slashes[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err(PipelineError::InvalidUrl);
    }

    let default_port = if is_https { 443 } else { 80 };
    let (host_raw, port) = if authority.starts_with('[') {
        let Some(close) = authority.find(']') else {
            return Err(PipelineError::InvalidUrl);
        };
        let host_part = &authority[..=close];
        if host_part.len() <= 2 {
            return Err(PipelineError::InvalidUrl);
        }
        let remainder = &authority[close + 1..];
        let port = if remainder.is_empty() {
            default_port
        } else if let Some(p_str) = remainder.strip_prefix(':') {
            parse_port(p_str)?
        } else {
            return Err(PipelineError::InvalidUrl);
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
        return Err(PipelineError::InvalidUrl);
    }

    Ok(ParsedOrigin {
        is_https,
        host: to_ascii_lower(host_raw),
        port,
    })
}

fn parse_port(s: &str) -> Result<u16, PipelineError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(PipelineError::InvalidUrl);
    }
    let port = s.parse::<u16>().map_err(|_| PipelineError::InvalidUrl)?;
    if port == 0 {
        return Err(PipelineError::InvalidUrl);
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

fn to_ascii_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        out.push(b.to_ascii_lowercase() as char);
    }
    out
}

fn write_str(buf: &mut Vec<u8>, s: &str) -> Result<(), PipelineError> {
    let len = u16::try_from(s.len()).map_err(|_| PipelineError::FieldTooLong)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

/// FNV-1a 32-bit checksum matching Qupid `apps/play/src/cinema_receiver.rs`.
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

    fn read_slice(&mut self, n: usize) -> Result<&'a [u8], PipelineError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(PipelineError::TruncatedPacket)?;
        if end > self.data.len() {
            return Err(PipelineError::TruncatedPacket);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_array<const N: usize>(&mut self) -> Result<[u8; N], PipelineError> {
        let slice = self.read_slice(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(slice);
        Ok(out)
    }

    fn read_u8(&mut self) -> Result<u8, PipelineError> {
        Ok(self.read_array::<1>()?[0])
    }

    fn read_u16(&mut self) -> Result<u16, PipelineError> {
        Ok(u16::from_le_bytes(self.read_array::<2>()?))
    }

    fn read_u32(&mut self) -> Result<u32, PipelineError> {
        Ok(u32::from_le_bytes(self.read_array::<4>()?))
    }

    fn read_u64(&mut self) -> Result<u64, PipelineError> {
        Ok(u64::from_le_bytes(self.read_array::<8>()?))
    }

    fn read_str(&mut self) -> Result<String, PipelineError> {
        let len = self.read_u16()? as usize;
        let bytes = self.read_slice(len)?;
        let s = core::str::from_utf8(bytes).map_err(|_| PipelineError::InvalidUtf8)?;
        Ok(s.to_string())
    }
}

// ============================================================================
// End-to-End Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addon_sandbox::CircuitState;
    use crate::swarm_sched::PiecePriority;

    fn fast_addon_json() -> &'static str {
        r#"{
            "id": "org.brootlite.fast",
            "name": "Fast Swarm Addon",
            "version": "1.0.0",
            "base_url": "https://fast.addons.example",
            "allowed_domains": ["fast.addons.example"],
            "resources": ["stream", "subtitles"],
            "max_timeout_ms": 3000,
            "max_response_bytes": 65536
        }"#
    }

    fn slow_addon_json() -> &'static str {
        r#"{
            "id": "org.brootlite.slow",
            "name": "Slow Backup Addon",
            "version": "1.0.0",
            "base_url": "https://slow.addons.example",
            "allowed_domains": ["slow.addons.example"],
            "resources": ["stream"],
            "max_timeout_ms": 4000,
            "max_response_bytes": 65536
        }"#
    }

    fn rogue_addon_json() -> &'static str {
        r#"{
            "id": "org.brootlite.rogue",
            "name": "Rogue Redirect Addon",
            "version": "1.0.0",
            "base_url": "https://evil.untrusted.example",
            "allowed_domains": ["trusted.addons.example"],
            "resources": ["stream"],
            "max_timeout_ms": 3000,
            "max_response_bytes": 65536
        }"#
    }

    #[test]
    fn resolve_streams_enforces_sandbox_and_ranks_candidates() {
        let mut session = BrootliteSession::new();
        session.register_addon_json(fast_addon_json()).unwrap();
        session.register_addon_json(slow_addon_json()).unwrap();
        session.register_addon_json(rogue_addon_json()).unwrap();

        let query = MediaQuery::new("tt1375666", "movie", "Inception");
        let report = session
            .resolve_streams(&query, 1_000, 8, |target| {
                if target.request.addon_id == "org.brootlite.fast" {
                    AddonFetchOutcome::Ok {
                        payload_bytes: 2048,
                        latency_ms: 45,
                        streams: vec![
                            AddonRawStream::swarm(
                                "http://127.0.0.1:11470/stream/inception-4k.mp4",
                                "Inception 2160p x264 5.1 4.2GB",
                                "2160p",
                                420,
                                "deadbeef01",
                            ),
                            AddonRawStream::swarm(
                                "http://127.0.0.1:11470/stream/inception-720p.mp4",
                                "Inception 720p x264 2.0 1.1GB",
                                "720p",
                                35,
                                "deadbeef02",
                            ),
                        ],
                    }
                } else {
                    AddonFetchOutcome::Ok {
                        payload_bytes: 1024,
                        latency_ms: 1_800,
                        streams: vec![AddonRawStream::swarm(
                            "http://127.0.0.1:11470/stream/inception-1080p.mp4",
                            "Inception 1080p HEVC 2.0 2.5GB",
                            "1080p",
                            15,
                            "deadbeef03",
                        )],
                    }
                }
            })
            .unwrap();

        // Rogue addon targeting undeclared host must NEVER be contacted and must be audited.
        assert_eq!(report.targets_contacted, 2);
        assert_eq!(report.rejections.len(), 1);
        assert_eq!(report.rejections[0].addon_id, "org.brootlite.rogue");
        assert_eq!(
            report.rejections[0].error,
            GateError::UndeclaredHost("evil.untrusted.example".to_string())
        );

        // Highest-ranked stream must be the 2160p high-seeder low-latency stream.
        assert_eq!(report.streams.len(), 3);
        assert_eq!(report.streams[0].candidate.resolution, Resolution::Uhd2160p);
        assert_eq!(report.streams[0].candidate.seeders, 420);
        assert_eq!(report.streams[0].addon_latency_ms, 45);
        assert_eq!(
            session.selected_stream().unwrap().raw.stream_url,
            "http://127.0.0.1:11470/stream/inception-4k.mp4"
        );
    }

    #[test]
    fn resolve_streams_blocks_oversized_payload_and_timeout_exceeded() {
        let mut session = BrootliteSession::new();
        session.register_addon_json(fast_addon_json()).unwrap();
        session.register_addon_json(slow_addon_json()).unwrap();

        let query = MediaQuery::new("tt0133093", "movie", "The Matrix");
        let report = session
            .resolve_streams(&query, 5_000, 4, |target| {
                if target.request.addon_id == "org.brootlite.fast" {
                    // Exceeds 65536 byte manifest cap
                    AddonFetchOutcome::Ok {
                        payload_bytes: 100_000,
                        latency_ms: 40,
                        streams: vec![AddonRawStream::direct(
                            "https://cdn.example/matrix.mp4",
                            "Matrix 1080p x264",
                            "1080p",
                        )],
                    }
                } else {
                    // Exceeds 4000 ms manifest timeout
                    AddonFetchOutcome::Ok {
                        payload_bytes: 512,
                        latency_ms: 4_500,
                        streams: vec![AddonRawStream::direct(
                            "https://cdn.example/matrix-slow.mp4",
                            "Matrix 1080p x264",
                            "1080p",
                        )],
                    }
                }
            })
            .unwrap();

        assert!(report.streams.is_empty());
        assert_eq!(report.rejections.len(), 2);
        assert!(report.rejections.iter().any(|r| matches!(
            r.error,
            GateError::PayloadTooLarge {
                bytes: 100_000,
                max_bytes: 65_536
            }
        )));
        assert!(report.rejections.iter().any(|r| matches!(
            r.error,
            GateError::TimeoutExceeded {
                requested_ms: 4_500,
                max_ms: 4_000
            }
        )));
    }

    #[test]
    fn resolve_streams_rejects_path_traversal_query() {
        let mut session = BrootliteSession::new();
        session.register_addon_json(fast_addon_json()).unwrap();

        let evil_query = MediaQuery::new("../../etc/passwd", "movie", "Traversal");
        let err = session
            .resolve_streams(&evil_query, 1_000, 4, |_| AddonFetchOutcome::TransportError)
            .unwrap_err();
        assert_eq!(err, PipelineError::Sandbox(GateError::PathTraversal));
    }

    #[test]
    fn swarm_playback_prioritizes_sequential_head_moov_tail_then_rarest_first() {
        let mut session = BrootliteSession::new();
        let cfg = PieceSchedulerConfig {
            head_window: 4,
            tail_window: 2,
            endgame_threshold: 2,
        };
        let swarm = session
            .start_swarm_playback("aabbccddeeff00112233", 20, 262_144, cfg)
            .unwrap();

        // Peer 1 is a full seeder; Peer 2 has everything except piece 12 (making piece 12 rarest).
        swarm.add_seeder(1, 0);
        let peer2_pieces: Vec<usize> = (0..20).filter(|&p| p != 12).collect();
        swarm.set_peer_pieces(2, &peer2_pieces, 0);

        assert!(!swarm.is_playback_ready());

        // First 4 requests must be sequential playhead pieces 0, 1, 2, 3.
        for expected in 0..4 {
            let assign = swarm.next_piece_for_peer(1).unwrap();
            assert_eq!(assign.piece, expected);
            assert_eq!(assign.priority, PiecePriority::PlayheadWindow);
            swarm.mark_piece_complete(assign.piece, 1);
        }

        // Head buffer is ready, but moov tail pieces 18 & 19 are not yet fetched.
        assert_eq!(swarm.contiguous_head_pieces(), 4);
        assert_eq!(swarm.buffered_bytes_ahead(), 4 * 262_144);
        assert!(!swarm.is_moov_tail_ready());
        assert!(!swarm.is_playback_ready());

        // Next 2 requests must be moov-atom tail pieces 18, 19.
        for expected in [18usize, 19usize] {
            let assign = swarm.next_piece_for_peer(1).unwrap();
            assert_eq!(assign.piece, expected);
            assert_eq!(assign.priority, PiecePriority::MoovTail);
            swarm.mark_piece_complete(assign.piece, 1);
        }

        // Now both sequential head and moov-atom tail are complete -> instant playback ready!
        assert!(swarm.is_moov_tail_ready());
        assert!(swarm.is_playback_ready());

        // Next request must fall back to rarest-first (piece 12 has availability 1 vs 2).
        let rarest = swarm.next_piece_for_peer(1).unwrap();
        assert_eq!(rarest.piece, 12);
        assert_eq!(rarest.priority, PiecePriority::RarestFirst);
    }

    #[test]
    fn subtitle_attach_fps_resync_and_ologn_lookup() {
        let mut session = BrootliteSession::new();
        let srt = "\
1\n\
00:00:10,000 --> 00:00:12,000\n\
<i>Hello</i> &amp; welcome!\n\
\n\
2\n\
01:00:00,000 --> 01:00:03,000\n\
One hour mark\n";

        let count = session.attach_subtitles("en-us", "English", srt).unwrap();
        assert_eq!(count, 2);
        assert_eq!(session.attached_subtitle().unwrap().format, SubtitleFormat::Srt);

        // Style tags stripped and HTML entities decoded.
        assert_eq!(
            session.subtitle_cue_at(10_500).unwrap().text,
            "Hello & welcome!"
        );

        // Resync 23.976 -> 25.0 FPS: 3_600_000 ms * (24000/1001) / 25 = 3_452_547 ms.
        assert!(session.resync_subtitles(SubtitleSyncMode::Fps23976To25));
        assert!(session.subtitle_cue_at(3_600_500).is_none());
        let resynced = session.subtitle_cue_at(3_453_000).unwrap();
        assert_eq!(resynced.text, "One hour mark");
        assert_eq!(resynced.start_ms, 3_452_547);

        // Apply +500 ms offset shift and verify O(log N) lookup reflects it immediately.
        assert!(session.resync_subtitles(SubtitleSyncMode::OffsetMs(500)));
        assert_eq!(
            session.subtitle_cue_at(3_453_100).unwrap().start_ms,
            3_453_047
        );
    }

    #[test]
    fn end_to_end_qupid_sxch_v1_handoff_roundtrip_and_security() {
        let mut session = BrootliteSession::new();
        session.register_addon_json(fast_addon_json()).unwrap();

        let query = MediaQuery::new("tt0816692", "movie", "Interstellar");
        session
            .resolve_streams(&query, 10_000, 4, |_| AddonFetchOutcome::Ok {
                payload_bytes: 1024,
                latency_ms: 35,
                streams: vec![AddonRawStream {
                    stream_url: "https://media.sexos.local:8443/hls/interstellar.m3u8".to_string(),
                    title: "Interstellar 2160p HEVC Atmos".to_string(),
                    resolution_hint: "2160p".to_string(),
                    seeders: None,
                    is_direct: true,
                    is_external: false,
                    info_hash: None,
                    bitrate_bps: Some(22_000_000),
                    codecs: Some("hvc1.1.6.L150, ec-3+joc".to_string()),
                    audio_track: Some("en-atmos".to_string()),
                    format: None,
                }],
            })
            .unwrap();

        let vtt = "WEBVTT\n\n00:01:00.000 --> 00:01:05.000\nStay.\n";
        session.attach_subtitles("en-cc", "English", vtt).unwrap();

        let bundle = session
            .build_qupid_handoff(&HandoffRequest {
                display_mode: CinemaDisplayMode::PictureInPicture,
                position_ms: 60_500,
                duration_ms: Some(10_140_000),
                playback_rate_milli: NORMAL_PLAYBACK_RATE_MILLI,
                chapters: vec![
                    CinemaChapter::new("Dust", 0),
                    CinemaChapter::new("Wormhole", 2_700_000),
                ],
                security_scope: Some(HandoffSecurityScope::new(
                    "https://media.sexos.local:8443",
                    Some("https://media.sexos.local:8443/watch/interstellar".to_string()),
                    Some("sid=brootlite-tok".to_string()),
                )),
                ..HandoffRequest::default()
            })
            .unwrap();

        assert_eq!(bundle.display_mode, CinemaDisplayMode::PictureInPicture);
        assert_eq!(&bundle.wire_bytes[..4], b"SXCH");
        assert_eq!(bundle.wire_bytes[4], SXCH_VERSION_V1);

        // Decode and verify lossless round-trip.
        let decoded = decode_sxch_v1(&bundle.wire_bytes).unwrap();
        assert_eq!(decoded, bundle.packet);
        assert_eq!(decoded.format, StreamFormat::Hls);
        assert_eq!(decoded.title, "Interstellar");
        assert_eq!(decoded.active_subtitle_track.as_deref(), Some("en-cc"));
        assert_eq!(decoded.active_audio_track.as_deref(), Some("en-atmos"));
        assert_eq!(decoded.abr_variant.as_ref().unwrap().width, 3840);
        assert_eq!(decoded.abr_variant.as_ref().unwrap().height, 2160);
        assert_eq!(decoded.chapters.len(), 2);

        // Tampering any byte must fail FNV-1a checksum verification.
        let mut corrupted = bundle.wire_bytes.clone();
        corrupted[10] ^= 0x55;
        assert_eq!(
            decode_sxch_v1(&corrupted).unwrap_err(),
            PipelineError::ChecksumMismatch
        );

        // Forbidden non-HTTP(S) scheme must be rejected.
        let bad_scheme = session.build_qupid_handoff(&HandoffRequest {
            stream_url_override: Some("file:///etc/passwd".to_string()),
            ..HandoffRequest::default()
        });
        assert_eq!(bad_scheme.unwrap_err(), PipelineError::ForbiddenScheme);

        // Cross-origin cookie token leakage must be rejected.
        let cross_origin = session.build_qupid_handoff(&HandoffRequest {
            security_scope: Some(HandoffSecurityScope::new(
                "https://other.origin.example",
                None,
                Some("sid=secret".to_string()),
            )),
            ..HandoffRequest::default()
        });
        assert_eq!(
            cross_origin.unwrap_err(),
            PipelineError::CrossOriginTokenLeakage
        );
    }

    #[test]
    fn resolve_streams_circuit_breaker_trips_and_recovers() {
        let cfg = RouterConfig {
            failure_threshold: 2,
            cooldown_ms: 10_000,
            latency_ewma_alpha_permille: 300,
        };
        let mut session = BrootliteSession::with_configs(cfg, RankerConfig::default());
        session.register_addon_json(fast_addon_json()).unwrap();

        let query = MediaQuery::new("tt0468569", "movie", "The Dark Knight");
        // Two consecutive transport errors trip the circuit open.
        session
            .resolve_streams(&query, 1_000, 4, |_| AddonFetchOutcome::TransportError)
            .unwrap();
        session
            .resolve_streams(&query, 2_000, 4, |_| AddonFetchOutcome::TransportError)
            .unwrap();
        assert!(matches!(
            session
                .router()
                .effective_circuit_state("org.brootlite.fast", 5_000),
            Some(CircuitState::Open { .. })
        ));

        // During cooldown, failing addon is skipped (0 targets contacted).
        let skipped = session
            .resolve_streams(&query, 5_000, 4, |_| AddonFetchOutcome::TransportError)
            .unwrap();
        assert_eq!(skipped.targets_contacted, 0);

        // After cooldown elapses, half-open probe succeeds and closes the circuit.
        let recovered = session
            .resolve_streams(&query, 15_000, 4, |_| AddonFetchOutcome::Ok {
                payload_bytes: 512,
                latency_ms: 60,
                streams: vec![AddonRawStream::direct(
                    "https://fast.addons.example/tdk-1080p.mp4",
                    "The Dark Knight 1080p x264 5.1",
                    "1080p",
                )],
            })
            .unwrap();
        assert_eq!(recovered.targets_contacted, 1);
        assert_eq!(recovered.streams.len(), 1);
        assert_eq!(
            session
                .router()
                .effective_circuit_state("org.brootlite.fast", 15_000),
            Some(CircuitState::Closed)
        );
    }

    #[test]
    fn full_pipeline_discovery_swarm_ass_subs_to_qupid_cinema() {
        let mut session = BrootliteSession::new();
        session.register_addon_json(fast_addon_json()).unwrap();

        // 1. Resolve streams
        let query = MediaQuery::new("tt1160419", "movie", "Dune");
        let report = session
            .resolve_streams(&query, 1_000, 4, |_| AddonFetchOutcome::Ok {
                payload_bytes: 768,
                latency_ms: 40,
                streams: vec![AddonRawStream::swarm(
                    "http://127.0.0.1:11470/stream/dune-1080p.mkv",
                    "Dune 1080p x264 5.1 3.8GB",
                    "1080p",
                    250,
                    "11223344556677889900",
                )],
            })
            .unwrap();
        assert_eq!(report.streams.len(), 1);

        // 2. Start swarm playback & complete sequential head + moov tail
        let swarm = session
            .start_swarm_playback(
                "11223344556677889900",
                12,
                524_288,
                PieceSchedulerConfig {
                    head_window: 3,
                    tail_window: 1,
                    endgame_threshold: 2,
                },
            )
            .unwrap();
        swarm.add_seeder(7, 1_000);
        for _ in 0..4 {
            let a = swarm.next_piece_for_peer(7).unwrap();
            swarm.mark_piece_complete(a.piece, 7);
        }
        assert!(swarm.is_playback_ready());

        // Seek mid-file and verify new playhead pieces are prioritized next.
        swarm.seek_to_byte_offset(6 * 524_288);
        assert_eq!(swarm.playhead(), 6);
        let seek_assign = swarm.next_piece_for_peer(7).unwrap();
        assert_eq!(seek_assign.piece, 6);
        assert_eq!(seek_assign.priority, PiecePriority::PlayheadWindow);

        // 3. Attach ASS subtitles and resync 25.0 -> 23.976 FPS
        let ass = "\
[Script Info]\n\
Title: Dune\n\
[Events]\n\
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
Dialogue: 0,0:10:00.00,0:10:02.00,Default,,0,0,0,,{\\i1}Fear is the mind-killer{\\i0}\n";
        assert_eq!(session.attach_subtitles("en-ass", "English", ass).unwrap(), 1);
        assert_eq!(session.attached_subtitle().unwrap().format, SubtitleFormat::Ass);
        assert!(session.resync_subtitles(SubtitleSyncMode::Fps25To23976));
        // 600_000 ms * 25 / (24000/1001) = 625_625 ms
        let cue = session.subtitle_cue_at(626_000).unwrap();
        assert_eq!(cue.text, "Fear is the mind-killer");
        assert_eq!(cue.start_ms, 625_625);

        // 4. Build Qupid Cinema Fullscreen SXCH v1 handoff packet
        let bundle = session
            .build_qupid_handoff(&HandoffRequest {
                display_mode: CinemaDisplayMode::CinemaFullscreen,
                position_ms: 626_000,
                duration_ms: Some(9_300_000),
                ..HandoffRequest::default()
            })
            .unwrap();
        let decoded = decode_sxch_v1(&bundle.wire_bytes).unwrap();
        assert_eq!(decoded.title, "Dune");
        assert_eq!(decoded.format, StreamFormat::Progressive);
        assert_eq!(decoded.active_subtitle_track.as_deref(), Some("en-ass"));
        assert_eq!(decoded.active_audio_track.as_deref(), Some("en-5.1"));
        assert_eq!(decoded.position_ms, 626_000);
        assert_eq!(decoded.security_scope.origin, "http://127.0.0.1:11470");
    }
}
