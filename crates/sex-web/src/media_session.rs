// SPDX-License-Identifier: GPL-3.0-only
//! W3C MediaSession API core (`#![no_std]` + `alloc`) for Kaleidoscope.
//!
//! Provides OS media-key, system tray, and lock-screen integration across
//! browser tabs without heap bloat or `unsafe` code:
//!
//! - [`MediaSession`], [`MediaMetadata`], [`MediaArtwork`], [`PlaybackState`],
//!   [`MediaPositionState`], and [`MediaSessionAction`] implementing the W3C
//!   Media Session Standard core state model.
//! - Live playback position extrapolation from the last reported
//!   [`MediaPositionState`] using exact integer millisecond arithmetic with
//!   playback-rate scaling and duration clamping.
//! - DPI-aware artwork selection (`select_best_artwork`) for OS tray icons,
//!   media notifications, and HiDPI lock-screen surfaces.
//! - Action handler registration and OS media-key dispatch with structured
//!   [`MediaSessionActionDetails`] payloads.
//! - Multi-tab active media ownership arbitration via [`MediaSessionHub`],
//!   automatically routing OS media keys to the active playing or most recently
//!   paused tab and falling back cleanly when tabs stop or close.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Default seek offset (10 seconds) used by `SeekBackward` / `SeekForward`
/// when no explicit offset is supplied by the OS media key.
pub const DEFAULT_SEEK_OFFSET_MS: u64 = 10_000;

/// Sentinel duration representing an unbounded / live media stream.
pub const LIVE_DURATION_MS: u64 = u64::MAX;

/// Normal 1.0x playback rate expressed in thousandths (`1000` = `1.0x`).
pub const NORMAL_PLAYBACK_RATE_MILLI: u32 = 1_000;

/// Unique identifier for a registered MediaSession action handler callback.
pub type ActionHandlerId = u64;

/// Playback state reported by a tab's [`MediaSession`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlaybackState {
    /// Tab is not currently presenting active media.
    #[default]
    None,
    /// Tab is actively playing audio or video.
    Playing,
    /// Tab has paused media that can be resumed via OS media keys.
    Paused,
}

impl PlaybackState {
    /// Canonical W3C string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Playing => "playing",
            Self::Paused => "paused",
        }
    }

    /// Parses a W3C `MediaSessionPlaybackState` string (case-insensitive ASCII).
    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("none") {
            Some(Self::None)
        } else if trimmed.eq_ignore_ascii_case("playing") {
            Some(Self::Playing)
        } else if trimmed.eq_ignore_ascii_case("paused") {
            Some(Self::Paused)
        } else {
            None
        }
    }
}

/// W3C `MediaSessionAction` enum representing OS media-key and transport actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MediaSessionAction {
    Play = 0,
    Pause = 1,
    SeekBackward = 2,
    SeekForward = 3,
    PreviousTrack = 4,
    NextTrack = 5,
    SeekTo = 6,
    Stop = 7,
}

impl MediaSessionAction {
    /// Total number of supported action variants.
    pub const COUNT: usize = 8;

    /// All supported actions in canonical order.
    pub const ALL: [MediaSessionAction; Self::COUNT] = [
        Self::Play,
        Self::Pause,
        Self::SeekBackward,
        Self::SeekForward,
        Self::PreviousTrack,
        Self::NextTrack,
        Self::SeekTo,
        Self::Stop,
    ];

    /// Compact array index in `0..Self::COUNT`.
    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Canonical W3C action name string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Pause => "pause",
            Self::SeekBackward => "seekbackward",
            Self::SeekForward => "seekforward",
            Self::PreviousTrack => "previoustrack",
            Self::NextTrack => "nexttrack",
            Self::SeekTo => "seekto",
            Self::Stop => "stop",
        }
    }

    /// Parses a W3C `MediaSessionAction` token (case-insensitive ASCII).
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("play") {
            Some(Self::Play)
        } else if t.eq_ignore_ascii_case("pause") {
            Some(Self::Pause)
        } else if t.eq_ignore_ascii_case("seekbackward") {
            Some(Self::SeekBackward)
        } else if t.eq_ignore_ascii_case("seekforward") {
            Some(Self::SeekForward)
        } else if t.eq_ignore_ascii_case("previoustrack") {
            Some(Self::PreviousTrack)
        } else if t.eq_ignore_ascii_case("nexttrack") {
            Some(Self::NextTrack)
        } else if t.eq_ignore_ascii_case("seekto") {
            Some(Self::SeekTo)
        } else if t.eq_ignore_ascii_case("stop") {
            Some(Self::Stop)
        } else {
            None
        }
    }
}

/// Details passed to a MediaSession action handler when an OS media key fires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaSessionActionDetails {
    pub action: MediaSessionAction,
    /// Relative seek offset in milliseconds for `SeekBackward` / `SeekForward`.
    pub seek_offset_ms: Option<u64>,
    /// Target absolute timestamp in milliseconds for `SeekTo`.
    pub seek_time_ms: Option<u64>,
    /// Hint that the user is actively scrubbing (`SeekTo` fast-seek).
    pub fast_seek: bool,
}

impl MediaSessionActionDetails {
    /// Creates a simple action payload with no seek parameters.
    pub const fn simple(action: MediaSessionAction) -> Self {
        Self {
            action,
            seek_offset_ms: None,
            seek_time_ms: None,
            fast_seek: false,
        }
    }

    /// Creates a `SeekBackward` action payload.
    pub const fn seek_backward(offset_ms: Option<u64>) -> Self {
        Self {
            action: MediaSessionAction::SeekBackward,
            seek_offset_ms: offset_ms,
            seek_time_ms: None,
            fast_seek: false,
        }
    }

    /// Creates a `SeekForward` action payload.
    pub const fn seek_forward(offset_ms: Option<u64>) -> Self {
        Self {
            action: MediaSessionAction::SeekForward,
            seek_offset_ms: offset_ms,
            seek_time_ms: None,
            fast_seek: false,
        }
    }

    /// Creates a `SeekTo` action payload.
    pub const fn seek_to(seek_time_ms: u64, fast_seek: bool) -> Self {
        Self {
            action: MediaSessionAction::SeekTo,
            seek_offset_ms: None,
            seek_time_ms: Some(seek_time_ms),
            fast_seek,
        }
    }

    /// Returns the effective seek offset in milliseconds, falling back to
    /// [`DEFAULT_SEEK_OFFSET_MS`].
    pub const fn effective_seek_offset_ms(&self) -> u64 {
        match self.seek_offset_ms {
            Some(ms) if ms > 0 => ms,
            _ => DEFAULT_SEEK_OFFSET_MS,
        }
    }
}

/// Parsed size token from [`MediaArtwork::sizes`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtworkSize {
    /// Scalable vector artwork (`"any"`).
    Any,
    /// Fixed raster dimensions in pixels (`width x height`).
    Dimensions { width: u32, height: u32 },
}

/// A single artwork candidate in [`MediaMetadata::artwork`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaArtwork {
    /// Image URL (HTTP(S), data, or resolved resource URI).
    pub src: String,
    /// Space-separated W3C `sizes` attribute (e.g. `"96x96 128x128"`, `"512x512"`, or `"any"`).
    pub sizes: String,
    /// Optional MIME type (e.g. `"image/png"`, `"image/webp"`, `"image/svg+xml"`).
    pub mime_type: String,
}

impl MediaArtwork {
    /// Constructs a new [`MediaArtwork`] descriptor.
    pub fn new(src: impl Into<String>, sizes: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            sizes: sizes.into(),
            mime_type: mime_type.into(),
        }
    }

    /// Parses all valid W3C `sizes` tokens (e.g. `"96x96 192x192"` or `"any"`).
    pub fn parsed_sizes(&self) -> Vec<ArtworkSize> {
        let mut out = Vec::new();
        for token in self.sizes.split_ascii_whitespace() {
            if token.eq_ignore_ascii_case("any") {
                out.push(ArtworkSize::Any);
                continue;
            }
            if let Some(sep) = token.find(['x', 'X']) {
                let w_str = &token[..sep];
                let h_str = &token[sep + 1..];
                if let (Ok(width), Ok(height)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                    if width > 0 && height > 0 {
                        out.push(ArtworkSize::Dimensions { width, height });
                    }
                }
            }
        }
        out
    }

    /// Returns `true` if this artwork is declared as SVG or `"any"` scalable size.
    pub fn is_vector(&self) -> bool {
        self.mime_type.trim().eq_ignore_ascii_case("image/svg+xml")
            || self
                .parsed_sizes()
                .iter()
                .any(|s| matches!(s, ArtworkSize::Any))
    }

    /// Format preference rank (higher is preferred when dimensions tie).
    fn format_rank(&self) -> u8 {
        let mime = self.mime_type.trim();
        if mime.eq_ignore_ascii_case("image/png") {
            4
        } else if mime.eq_ignore_ascii_case("image/webp") {
            3
        } else if mime.eq_ignore_ascii_case("image/jpeg") || mime.eq_ignore_ascii_case("image/jpg")
        {
            2
        } else if mime.eq_ignore_ascii_case("image/svg+xml") {
            3
        } else if mime.is_empty() {
            1
        } else {
            1
        }
    }
}

/// W3C `MediaMetadata` describing the currently playing media item.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork: Vec<MediaArtwork>,
}

impl MediaMetadata {
    /// Creates metadata with title, artist, album, and artwork candidates.
    pub fn new(
        title: impl Into<String>,
        artist: impl Into<String>,
        album: impl Into<String>,
        artwork: Vec<MediaArtwork>,
    ) -> Self {
        Self {
            title: title.into(),
            artist: artist.into(),
            album: album.into(),
            artwork,
        }
    }

    /// Selects the sharpest artwork candidate for an OS surface of
    /// `target_logical_px` rendered at `dpi_scale_percent` (e.g. `100` for 1x,
    /// `150` for 1.5x, `200` for 2x HiDPI).
    ///
    /// Preference hierarchy:
    /// 1. Exact raster match (`min(w, h) == target_physical_px`), preferring square & PNG/WebP.
    /// 2. Scalable vector artwork (`"any"` or `image/svg+xml`).
    /// 3. Smallest raster artwork with `min(w, h) > target_physical_px` (crisp downscale).
    /// 4. Largest raster artwork with `min(w, h) < target_physical_px` (least blur).
    /// 5. First non-empty unsized artwork fallback.
    pub fn select_best_artwork(
        &self,
        target_logical_px: u32,
        dpi_scale_percent: u32,
    ) -> Option<&MediaArtwork> {
        let scale = dpi_scale_percent.max(50) as u64;
        let logical = target_logical_px.max(1) as u64;
        let target_physical_px = ((logical * scale + 50) / 100).max(1) as u32;
        self.select_best_artwork_for_px(target_physical_px)
    }

    /// Selects the best artwork candidate for an exact physical pixel target.
    pub fn select_best_artwork_for_px(&self, target_physical_px: u32) -> Option<&MediaArtwork> {
        let target = target_physical_px.max(1);

        // Lower tuple key wins: (tier, primary_distance, aspect_penalty, neg_format_rank, index)
        let mut best: Option<((u8, u32, u32, u8, usize), &MediaArtwork)> = None;

        for (idx, art) in self.artwork.iter().enumerate() {
            if art.src.trim().is_empty() {
                continue;
            }
            let sizes = art.parsed_sizes();
            let neg_fmt = u8::MAX - art.format_rank();

            if sizes.is_empty() {
                let tier = if art.is_vector() { 1 } else { 4 };
                let key = (tier, 0, 0, neg_fmt, idx);
                if best.is_none() || key < best.unwrap().0 {
                    best = Some((key, art));
                }
                continue;
            }

            for sz in sizes {
                let key = match sz {
                    ArtworkSize::Any => (1, 0, 0, neg_fmt, idx),
                    ArtworkSize::Dimensions { width, height } => {
                        let min_dim = width.min(height);
                        let aspect_penalty = width.abs_diff(height);
                        if min_dim == target {
                            (0, 0, aspect_penalty, neg_fmt, idx)
                        } else if min_dim > target {
                            (2, min_dim - target, aspect_penalty, neg_fmt, idx)
                        } else {
                            // Prefer the largest under-sized image (smallest deficit).
                            (3, target - min_dim, aspect_penalty, neg_fmt, idx)
                        }
                    }
                };
                if best.is_none() || key < best.unwrap().0 {
                    best = Some((key, art));
                }
            }
        }

        best.map(|(_, art)| art)
    }
}

/// Errors returned when validating [`MediaPositionState`] or mutating a [`MediaSession`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaSessionError {
    /// `playback_rate_milli` must be strictly positive (`> 0`).
    InvalidPlaybackRate,
    /// `position_ms` exceeded `duration_ms` for a finite stream.
    PositionExceedsDuration { position_ms: u64, duration_ms: u64 },
}

impl fmt::Display for MediaSessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPlaybackRate => write!(f, "playback rate must be positive"),
            Self::PositionExceedsDuration {
                position_ms,
                duration_ms,
            } => write!(
                f,
                "position {position_ms}ms exceeds duration {duration_ms}ms"
            ),
        }
    }
}

/// W3C `MediaPositionState` snapshot anchored to a monotonic clock timestamp.
///
/// All timestamps are integer milliseconds and playback rate is represented in
/// thousandths (`playback_rate_milli`, where `1000` = `1.0x`) for exact
/// deterministic `#![no_std]` extrapolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaPositionState {
    /// Total duration in milliseconds, or [`LIVE_DURATION_MS`] for live streams.
    pub duration_ms: u64,
    /// Playback position in milliseconds at `reported_at_ms`.
    pub position_ms: u64,
    /// Playback rate in thousandths (`1000` = `1.0x`, `1500` = `1.5x`, `2000` = `2.0x`).
    pub playback_rate_milli: u32,
    /// Monotonic clock timestamp (ms) when this position state was reported.
    pub reported_at_ms: u64,
}

impl MediaPositionState {
    /// Constructs a validated [`MediaPositionState`].
    pub fn new(
        duration_ms: u64,
        position_ms: u64,
        playback_rate_milli: u32,
        reported_at_ms: u64,
    ) -> Result<Self, MediaSessionError> {
        if playback_rate_milli == 0 {
            return Err(MediaSessionError::InvalidPlaybackRate);
        }
        if duration_ms != LIVE_DURATION_MS && position_ms > duration_ms {
            return Err(MediaSessionError::PositionExceedsDuration {
                position_ms,
                duration_ms,
            });
        }
        Ok(Self {
            duration_ms,
            position_ms,
            playback_rate_milli,
            reported_at_ms,
        })
    }

    /// Returns `true` if this state represents an unbounded live stream.
    #[inline]
    pub const fn is_live(&self) -> bool {
        self.duration_ms == LIVE_DURATION_MS
    }

    /// Extrapolates the live playback position at monotonic timestamp `now_ms`.
    ///
    /// - When `state == PlaybackState::Playing`, advances `position_ms` by
    ///   `floor((now_ms - reported_at_ms) * playback_rate_milli / 1000)`, clamped
    ///   to `duration_ms`.
    /// - When `state != PlaybackState::Playing` (or `now_ms <= reported_at_ms`),
    ///   returns `position_ms` (clamped to `duration_ms`).
    pub const fn extrapolate_position_ms(&self, state: PlaybackState, now_ms: u64) -> u64 {
        let clamped_base = if self.position_ms > self.duration_ms {
            self.duration_ms
        } else {
            self.position_ms
        };
        if !matches!(state, PlaybackState::Playing) {
            return clamped_base;
        }
        let elapsed_ms = now_ms.saturating_sub(self.reported_at_ms);
        let scaled = ((elapsed_ms as u128) * (self.playback_rate_milli as u128)) / 1_000u128;
        let delta_ms = if scaled > u64::MAX as u128 {
            u64::MAX
        } else {
            scaled as u64
        };
        let advanced = clamped_base.saturating_add(delta_ms);
        if advanced > self.duration_ms {
            self.duration_ms
        } else {
            advanced
        }
    }

    /// Produces a new snapshot re-anchored at `now_ms` with the extrapolated
    /// position, useful right before pausing or changing playback rate.
    pub const fn snapshot_at(&self, state: PlaybackState, now_ms: u64) -> Self {
        Self {
            duration_ms: self.duration_ms,
            position_ms: self.extrapolate_position_ms(state, now_ms),
            playback_rate_milli: self.playback_rate_milli,
            reported_at_ms: now_ms,
        }
    }
}

/// Result of dispatching an OS media-key action to a [`MediaSession`] or [`MediaSessionHub`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionDispatchResult {
    /// Action matched a registered handler on `tab_id`.
    Dispatched {
        tab_id: u64,
        handler_id: ActionHandlerId,
        details: MediaSessionActionDetails,
    },
    /// Active tab had no handler registered for `action`.
    Unhandled {
        tab_id: u64,
        action: MediaSessionAction,
    },
    /// No tab currently owns active media playback.
    NoActiveSession,
}

/// Per-tab W3C `navigator.mediaSession` state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaSession {
    tab_id: u64,
    metadata: Option<MediaMetadata>,
    playback_state: PlaybackState,
    position_state: Option<MediaPositionState>,
    handlers: [Option<ActionHandlerId>; MediaSessionAction::COUNT],
    dispatched_count: u64,
}

impl MediaSession {
    /// Creates a fresh [`MediaSession`] bound to `tab_id`.
    pub const fn new(tab_id: u64) -> Self {
        Self {
            tab_id,
            metadata: None,
            playback_state: PlaybackState::None,
            position_state: None,
            handlers: [None; MediaSessionAction::COUNT],
            dispatched_count: 0,
        }
    }

    /// Returns the owning tab's identifier.
    #[inline]
    pub const fn tab_id(&self) -> u64 {
        self.tab_id
    }

    /// Returns the current [`MediaMetadata`], if set.
    #[inline]
    pub fn metadata(&self) -> Option<&MediaMetadata> {
        self.metadata.as_ref()
    }

    /// Sets or clears (`None`) the tab's [`MediaMetadata`].
    pub fn set_metadata(&mut self, metadata: Option<MediaMetadata>) {
        self.metadata = metadata;
    }

    /// Returns the current [`PlaybackState`].
    #[inline]
    pub const fn playback_state(&self) -> PlaybackState {
        self.playback_state
    }

    /// Updates [`PlaybackState`]. If transitioning out of `Playing` while a
    /// [`MediaPositionState`] is present, callers who know the current clock
    /// can use [`Self::set_playback_state_at`] to freeze the extrapolated
    /// position accurately.
    pub fn set_playback_state(&mut self, state: PlaybackState) {
        self.playback_state = state;
    }

    /// Updates [`PlaybackState`] at monotonic timestamp `now_ms`, automatically
    /// snapshotting the extrapolated position when transitioning between
    /// `Playing` and `Paused`/`None` so resuming starts from the exact ms.
    pub fn set_playback_state_at(&mut self, state: PlaybackState, now_ms: u64) {
        if let Some(pos) = self.position_state {
            self.position_state = Some(pos.snapshot_at(self.playback_state, now_ms));
        }
        self.playback_state = state;
    }

    /// Returns the last reported [`MediaPositionState`], if any.
    #[inline]
    pub const fn position_state(&self) -> Option<MediaPositionState> {
        self.position_state
    }

    /// Sets or clears (`None`) the [`MediaPositionState`].
    pub fn set_position_state(
        &mut self,
        state: Option<MediaPositionState>,
    ) -> Result<(), MediaSessionError> {
        if let Some(s) = state {
            if s.playback_rate_milli == 0 {
                return Err(MediaSessionError::InvalidPlaybackRate);
            }
            if s.duration_ms != LIVE_DURATION_MS && s.position_ms > s.duration_ms {
                return Err(MediaSessionError::PositionExceedsDuration {
                    position_ms: s.position_ms,
                    duration_ms: s.duration_ms,
                });
            }
        }
        self.position_state = state;
        Ok(())
    }

    /// Extrapolates the live playback position in milliseconds at `now_ms`.
    pub const fn extrapolate_position_ms(&self, now_ms: u64) -> Option<u64> {
        match self.position_state {
            Some(pos) => Some(pos.extrapolate_position_ms(self.playback_state, now_ms)),
            None => None,
        }
    }

    /// Selects the best artwork from the current [`MediaMetadata`] for an OS
    /// tray/lock-screen surface of `target_logical_px` at `dpi_scale_percent`.
    pub fn select_best_artwork(
        &self,
        target_logical_px: u32,
        dpi_scale_percent: u32,
    ) -> Option<&MediaArtwork> {
        self.metadata
            .as_ref()
            .and_then(|m| m.select_best_artwork(target_logical_px, dpi_scale_percent))
    }

    /// Registers or clears (`None`) an action handler for `action`.
    pub fn set_action_handler(
        &mut self,
        action: MediaSessionAction,
        handler_id: Option<ActionHandlerId>,
    ) {
        self.handlers[action.index()] = handler_id;
    }

    /// Returns the registered handler ID for `action`, if any.
    #[inline]
    pub const fn action_handler(&self, action: MediaSessionAction) -> Option<ActionHandlerId> {
        self.handlers[action.index()]
    }

    /// Lists all actions that currently have a registered handler.
    pub fn supported_actions(&self) -> Vec<MediaSessionAction> {
        let mut out = Vec::new();
        for action in MediaSessionAction::ALL {
            if self.handlers[action.index()].is_some() {
                out.push(action);
            }
        }
        out
    }

    /// Dispatches an OS media-key action against this session's registered handlers.
    pub fn dispatch_action(&mut self, details: MediaSessionActionDetails) -> ActionDispatchResult {
        if let Some(handler_id) = self.handlers[details.action.index()] {
            self.dispatched_count = self.dispatched_count.saturating_add(1);
            ActionDispatchResult::Dispatched {
                tab_id: self.tab_id,
                handler_id,
                details,
            }
        } else {
            ActionDispatchResult::Unhandled {
                tab_id: self.tab_id,
                action: details.action,
            }
        }
    }

    /// Total number of actions successfully dispatched to this session.
    #[inline]
    pub const fn dispatched_count(&self) -> u64 {
        self.dispatched_count
    }
}

/// Multi-tab coordinator tracking active media ownership across browser tabs
/// for OS tray, lock-screen, and hardware media-key routing.
#[derive(Clone, Debug, Default)]
pub struct MediaSessionHub {
    sessions: Vec<MediaSession>,
    /// Tab IDs ordered from least-recently-active (front) to most-recently-active (back).
    mru_order: Vec<u64>,
    active_tab: Option<u64>,
}

impl MediaSessionHub {
    /// Creates an empty [`MediaSessionHub`].
    pub const fn new() -> Self {
        Self {
            sessions: Vec::new(),
            mru_order: Vec::new(),
            active_tab: None,
        }
    }

    /// Returns the currently active media owner tab ID, if any.
    #[inline]
    pub const fn active_tab(&self) -> Option<u64> {
        self.active_tab
    }

    /// Returns a reference to the active tab's [`MediaSession`], if any.
    pub fn active_session(&self) -> Option<&MediaSession> {
        let id = self.active_tab?;
        self.session(id)
    }

    /// Returns a mutable reference to the active tab's [`MediaSession`], if any.
    pub fn active_session_mut(&mut self) -> Option<&mut MediaSession> {
        let id = self.active_tab?;
        self.session_mut(id)
    }

    /// Looks up a tab's [`MediaSession`] by `tab_id`.
    pub fn session(&self, tab_id: u64) -> Option<&MediaSession> {
        self.sessions.iter().find(|s| s.tab_id == tab_id)
    }

    /// Looks up a tab's [`MediaSession`] mutably by `tab_id`.
    pub fn session_mut(&mut self, tab_id: u64) -> Option<&mut MediaSession> {
        self.sessions.iter_mut().find(|s| s.tab_id == tab_id)
    }

    /// Ensures a [`MediaSession`] exists for `tab_id` and returns a mutable reference.
    pub fn get_or_create_session(&mut self, tab_id: u64) -> &mut MediaSession {
        if let Some(pos) = self.sessions.iter().position(|s| s.tab_id == tab_id) {
            return &mut self.sessions[pos];
        }
        self.sessions.push(MediaSession::new(tab_id));
        let last = self.sessions.len() - 1;
        &mut self.sessions[last]
    }

    /// Updates a tab's [`PlaybackState`] and recalculates active media ownership.
    ///
    /// Ownership rules:
    /// - Transitioning to `Playing` immediately claims active media ownership.
    /// - Transitioning to `Paused` retains ownership if the tab is already active
    ///   (so hardware Play resumes it), or claims ownership if no other tab is active.
    /// - Transitioning to `None` releases ownership if the tab was active, falling
    ///   back to the most recently active `Playing` tab, then `Paused` tab.
    pub fn set_tab_playback_state(&mut self, tab_id: u64, state: PlaybackState, now_ms: u64) {
        self.get_or_create_session(tab_id)
            .set_playback_state_at(state, now_ms);

        match state {
            PlaybackState::Playing => {
                self.touch_mru(tab_id);
                self.active_tab = Some(tab_id);
            }
            PlaybackState::Paused => {
                self.touch_mru(tab_id);
                if self.active_tab.is_none() {
                    self.active_tab = Some(tab_id);
                }
            }
            PlaybackState::None => {
                self.remove_from_mru(tab_id);
                if self.active_tab == Some(tab_id) {
                    self.active_tab = self.pick_fallback_owner();
                }
            }
        }
    }

    /// Removes a closed tab and transfers active media ownership to the next
    /// eligible tab if the closed tab was the active owner.
    pub fn unregister_tab(&mut self, tab_id: u64) {
        self.sessions.retain(|s| s.tab_id != tab_id);
        self.remove_from_mru(tab_id);
        if self.active_tab == Some(tab_id) {
            self.active_tab = self.pick_fallback_owner();
        }
    }

    /// Dispatches an OS media-key action to the currently active media owner tab.
    pub fn dispatch_os_action(&mut self, details: MediaSessionActionDetails) -> ActionDispatchResult {
        let Some(active_id) = self.active_tab else {
            return ActionDispatchResult::NoActiveSession;
        };
        if let Some(session) = self.session_mut(active_id) {
            session.dispatch_action(details)
        } else {
            self.active_tab = self.pick_fallback_owner();
            ActionDispatchResult::NoActiveSession
        }
    }

    /// Extrapolates the active tab's live playback position at `now_ms`.
    pub fn active_position_ms(&self, now_ms: u64) -> Option<u64> {
        self.active_session()
            .and_then(|s| s.extrapolate_position_ms(now_ms))
    }

    /// Selects the best artwork from the active tab for an OS tray/lock-screen surface.
    pub fn active_artwork(
        &self,
        target_logical_px: u32,
        dpi_scale_percent: u32,
    ) -> Option<&MediaArtwork> {
        self.active_session()
            .and_then(|s| s.select_best_artwork(target_logical_px, dpi_scale_percent))
    }

    /// Total number of tracked tab sessions.
    #[inline]
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    fn touch_mru(&mut self, tab_id: u64) {
        self.mru_order.retain(|&id| id != tab_id);
        self.mru_order.push(tab_id);
    }

    fn remove_from_mru(&mut self, tab_id: u64) {
        self.mru_order.retain(|&id| id != tab_id);
    }

    fn pick_fallback_owner(&self) -> Option<u64> {
        // Prefer the most recently active tab that is still Playing.
        for &id in self.mru_order.iter().rev() {
            if let Some(s) = self.session(id) {
                if s.playback_state == PlaybackState::Playing {
                    return Some(id);
                }
            }
        }
        // Otherwise fall back to the most recently active Paused tab.
        for &id in self.mru_order.iter().rev() {
            if let Some(s) = self.session(id) {
                if s.playback_state == PlaybackState::Paused {
                    return Some(id);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn position_extrapolation_scales_with_rate_and_clamps_to_duration() {
        let pos = MediaPositionState::new(120_000, 10_000, 1_500, 1_000).unwrap();

        // Playing at 1.5x for 4_000ms -> +6_000ms => 16_000ms.
        assert_eq!(
            pos.extrapolate_position_ms(PlaybackState::Playing, 5_000),
            16_000
        );

        // Paused does not advance.
        assert_eq!(
            pos.extrapolate_position_ms(PlaybackState::Paused, 50_000),
            10_000
        );

        // Monotonic clock earlier than reported_at_ms never underflows.
        assert_eq!(
            pos.extrapolate_position_ms(PlaybackState::Playing, 500),
            10_000
        );

        // Clamps cleanly at duration_ms (120_000ms).
        assert_eq!(
            pos.extrapolate_position_ms(PlaybackState::Playing, 500_000),
            120_000
        );

        // Validation rejects zero rate and out-of-range position.
        assert_eq!(
            MediaPositionState::new(100_000, 0, 0, 0),
            Err(MediaSessionError::InvalidPlaybackRate)
        );
        assert_eq!(
            MediaPositionState::new(60_000, 61_000, 1_000, 0),
            Err(MediaSessionError::PositionExceedsDuration {
                position_ms: 61_000,
                duration_ms: 60_000,
            })
        );
    }

    #[test]
    fn position_extrapolation_live_stream_and_pause_resume_snapshot() {
        let mut session = MediaSession::new(7);
        let live = MediaPositionState::new(LIVE_DURATION_MS, 50_000, 1_000, 10_000).unwrap();
        assert!(live.is_live());
        session.set_position_state(Some(live)).unwrap();
        session.set_playback_state_at(PlaybackState::Playing, 10_000);

        // Advance 30s while playing -> 80_000ms.
        assert_eq!(session.extrapolate_position_ms(40_000), Some(80_000));

        // Pause at t=40_000ms freezes position at 80_000ms.
        session.set_playback_state_at(PlaybackState::Paused, 40_000);
        assert_eq!(session.extrapolate_position_ms(90_000), Some(80_000));

        // Resume at t=90_000ms and advance 5s -> 85_000ms.
        session.set_playback_state_at(PlaybackState::Playing, 90_000);
        assert_eq!(session.extrapolate_position_ms(95_000), Some(85_000));
    }

    #[test]
    fn artwork_dpi_selection_prefers_exact_then_vector_then_smallest_larger() {
        let meta = MediaMetadata::new(
            "Interstellar OST",
            "Hans Zimmer",
            "OST",
            vec![
                MediaArtwork::new("https://cdn.example.com/art-64.jpg", "64x64", "image/jpeg"),
                MediaArtwork::new("https://cdn.example.com/art-128.jpg", "128x128", "image/jpeg"),
                MediaArtwork::new("https://cdn.example.com/art-128.png", "128x128", "image/png"),
                MediaArtwork::new("https://cdn.example.com/art-256.webp", "256x256", "image/webp"),
                MediaArtwork::new("https://cdn.example.com/art-512.png", "512x512", "image/png"),
            ],
        );

        // 64 logical px @ 200% DPI = 128px exact -> chooses PNG over JPEG on tie.
        assert_eq!(
            meta.select_best_artwork(64, 200).unwrap().src,
            "https://cdn.example.com/art-128.png"
        );

        // 96 logical px @ 200% DPI = 192px -> no exact match, picks smallest larger (256px).
        assert_eq!(
            meta.select_best_artwork(96, 200).unwrap().src,
            "https://cdn.example.com/art-256.webp"
        );

        // 400 logical px @ 200% DPI = 800px -> larger than all candidates, picks largest (512px).
        assert_eq!(
            meta.select_best_artwork(400, 200).unwrap().src,
            "https://cdn.example.com/art-512.png"
        );

        // Vector ("any") beats downscaling when no exact raster match exists.
        let mut with_svg = meta.clone();
        with_svg.artwork.push(MediaArtwork::new(
            "https://cdn.example.com/art.svg",
            "any",
            "image/svg+xml",
        ));
        assert_eq!(
            with_svg.select_best_artwork(96, 200).unwrap().src,
            "https://cdn.example.com/art.svg"
        );
        // Exact raster (128x128 PNG) still beats vector for 128px physical target.
        assert_eq!(
            with_svg.select_best_artwork(64, 200).unwrap().src,
            "https://cdn.example.com/art-128.png"
        );
    }

    #[test]
    fn action_handler_registration_dispatch_and_clear() {
        let mut session = MediaSession::new(42);
        session.set_action_handler(MediaSessionAction::Play, Some(101));
        session.set_action_handler(MediaSessionAction::SeekTo, Some(102));
        session.set_action_handler(MediaSessionAction::NextTrack, Some(103));

        assert_eq!(
            session.supported_actions(),
            vec![
                MediaSessionAction::Play,
                MediaSessionAction::NextTrack,
                MediaSessionAction::SeekTo,
            ]
        );

        let seek_details = MediaSessionActionDetails::seek_to(45_500, true);
        assert_eq!(
            session.dispatch_action(seek_details),
            ActionDispatchResult::Dispatched {
                tab_id: 42,
                handler_id: 102,
                details: seek_details,
            }
        );
        assert_eq!(session.dispatched_count(), 1);

        // Unregistered action returns Unhandled.
        assert_eq!(
            session.dispatch_action(MediaSessionActionDetails::simple(MediaSessionAction::Stop)),
            ActionDispatchResult::Unhandled {
                tab_id: 42,
                action: MediaSessionAction::Stop,
            }
        );

        // Clearing handler makes subsequent dispatches Unhandled.
        session.set_action_handler(MediaSessionAction::Play, None);
        assert_eq!(
            session.dispatch_action(MediaSessionActionDetails::simple(MediaSessionAction::Play)),
            ActionDispatchResult::Unhandled {
                tab_id: 42,
                action: MediaSessionAction::Play,
            }
        );
    }

    #[test]
    fn hub_tracks_active_tab_ownership_and_fallbacks_cleanly() {
        let mut hub = MediaSessionHub::new();

        // No active tab yet.
        assert_eq!(
            hub.dispatch_os_action(MediaSessionActionDetails::simple(MediaSessionAction::Pause)),
            ActionDispatchResult::NoActiveSession
        );

        // Tab 1 starts playing and registers Pause handler.
        hub.get_or_create_session(1)
            .set_action_handler(MediaSessionAction::Pause, Some(11));
        hub.set_tab_playback_state(1, PlaybackState::Playing, 1_000);
        assert_eq!(hub.active_tab(), Some(1));

        // Tab 2 starts playing -> steals ownership from Tab 1.
        hub.get_or_create_session(2)
            .set_action_handler(MediaSessionAction::Pause, Some(22));
        hub.set_tab_playback_state(2, PlaybackState::Playing, 2_000);
        assert_eq!(hub.active_tab(), Some(2));

        // OS Pause key routes to Tab 2.
        let pause = MediaSessionActionDetails::simple(MediaSessionAction::Pause);
        assert_eq!(
            hub.dispatch_os_action(pause),
            ActionDispatchResult::Dispatched {
                tab_id: 2,
                handler_id: 22,
                details: pause,
            }
        );

        // Tab 2 pauses -> retains ownership so pressing Play resumes Tab 2.
        hub.set_tab_playback_state(2, PlaybackState::Paused, 3_000);
        assert_eq!(hub.active_tab(), Some(2));

        // Tab 2 closes -> ownership falls back to Tab 1 (still Playing).
        hub.unregister_tab(2);
        assert_eq!(hub.active_tab(), Some(1));

        // Tab 1 transitions to None -> no active owner left.
        hub.set_tab_playback_state(1, PlaybackState::None, 4_000);
        assert_eq!(hub.active_tab(), None);
    }
}
