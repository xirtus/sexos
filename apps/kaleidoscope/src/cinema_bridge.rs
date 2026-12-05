// SPDX-License-Identifier: GPL-3.0-only
//! 1-Click Cinema Mode handoff controller (`#![no_std]` + `alloc`).
//!
//! Bridges Kaleidoscope's live [`BrowserSession`] (`PagePipeline` + `MediaSessionHub`)
//! to Qupid (`apps/play`) over the validated `SXCH` v1 binary handoff protocol:
//! 1. Extracts active video stream metadata (`YtVideoInfo` from `PagePipeline` or
//!    an explicit stream URL) and extrapolates exact millisecond playback position
//!    from the tab's [`sex_web::MediaSession`].
//! 2. Constructs and validates a [`CinemaHandoffPayload`] enforcing strict
//!    same-origin token & referrer scoping via [`HandoffSecurityScope`].
//! 3. Cleanly pauses the browser tab (`PlaybackState::Paused`) and reclaims its
//!    L1/L2 caches in [`sex_web::TabMemoryCompactor`] to save RAM while Qupid plays.
//! 4. Encodes and emits the compact `SXCH` v1 packet for Qupid (`apps/play`).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use sex_web::{
    decode_cinema_handoff, encode_cinema_handoff, AbrVariant, CinemaChapter, CinemaHandoffPayload,
    HandoffError, HandoffSecurityScope, PlaybackState, StreamFormat, YtFormat, YtVideoInfo,
    LIVE_DURATION_MS, NORMAL_PLAYBACK_RATE_MILLI,
};

use crate::browser_session::BrowserSession;

/// Default maximum queued `SXCH` handoff packets awaiting Qupid pickup.
pub const DEFAULT_MAX_PENDING_HANDOFFS: usize = 16;

/// Request parameters for a 1-Click Cinema Mode handoff from a browser tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaHandoffRequest {
    pub tab_id: u64,
    pub now_ms: u64,
    /// Optional maximum video height (e.g. `1080` or `2160`) for ABR selection.
    pub max_height: Option<u32>,
    /// Preferred subtitle language code (e.g. `"en"`).
    pub preferred_subtitle_lang: Option<String>,
    /// Active audio track identifier (e.g. `"en-5.1"`).
    pub preferred_audio_track: Option<String>,
    /// Optional explicit stream URL when handing off a non-YouTube HLS/DASH/MP4 stream.
    pub override_stream_url: Option<String>,
    /// Optional explicit [`StreamFormat`] when `override_stream_url` is provided.
    pub override_format: Option<StreamFormat>,
    /// Optional HTTP `Referer` header, strictly validated against the stream's origin.
    pub referrer: Option<String>,
    /// Optional origin-scoped cookie/session token, strictly validated against the stream's origin.
    pub cookie_token: Option<String>,
    /// If `true`, clears the paused tab's L1/L2 caches in `TabMemoryCompactor` to save RAM.
    pub release_tab_caches_on_pause: bool,
}

impl CinemaHandoffRequest {
    /// Creates a standard 1-click handoff request for `tab_id` at `now_ms`.
    pub const fn for_tab(tab_id: u64, now_ms: u64) -> Self {
        Self {
            tab_id,
            now_ms,
            max_height: Some(2160),
            preferred_subtitle_lang: None,
            preferred_audio_track: None,
            override_stream_url: None,
            override_format: None,
            referrer: None,
            cookie_token: None,
            release_tab_caches_on_pause: true,
        }
    }
}

/// Errors returned by [`CinemaBridge`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CinemaBridgeError {
    TabNotFound,
    NoActiveVideoStream,
    Handoff(HandoffError),
}

impl From<HandoffError> for CinemaBridgeError {
    fn from(err: HandoffError) -> Self {
        Self::Handoff(err)
    }
}

/// Emitted 1-Click Cinema Mode handoff result ready for Qupid (`apps/play`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CinemaHandoffEmission {
    pub tab_id: u64,
    pub payload: CinemaHandoffPayload,
    /// Validated `SXCH` v1 binary packet for Qupid IPC/PDX delivery.
    pub packet: Vec<u8>,
    /// Whether the source browser tab was cleanly paused.
    pub tab_paused: bool,
    /// Bytes reclaimed from the tab's L1/L2 caches upon handoff pause.
    pub ram_reclaimed_bytes: u64,
}

/// Telemetry counters for [`CinemaBridge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CinemaBridgeStats {
    pub handoffs_emitted: u64,
    pub handoffs_rejected: u64,
    pub total_ram_reclaimed_bytes: u64,
}

/// Controller coordinating 1-Click Cinema Mode handoff from Kaleidoscope to Qupid.
#[derive(Clone, Debug)]
pub struct CinemaBridge {
    pending_qupid_packets: VecDeque<(u64, Vec<u8>)>,
    max_pending: usize,
    last_emitted_tab: Option<u64>,
    stats: CinemaBridgeStats,
}

impl Default for CinemaBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl CinemaBridge {
    /// Creates a new [`CinemaBridge`] with default bounded outbox capacity.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_PENDING_HANDOFFS)
    }

    /// Creates a new [`CinemaBridge`] with a custom bounded Qupid outbox capacity.
    pub fn with_capacity(max_pending: usize) -> Self {
        Self {
            pending_qupid_packets: VecDeque::new(),
            max_pending: max_pending.max(1),
            last_emitted_tab: None,
            stats: CinemaBridgeStats::default(),
        }
    }

    #[inline]
    pub const fn stats(&self) -> CinemaBridgeStats {
        self.stats
    }

    #[inline]
    pub const fn last_emitted_tab(&self) -> Option<u64> {
        self.last_emitted_tab
    }

    #[inline]
    pub fn pending_packet_count(&self) -> usize {
        self.pending_qupid_packets.len()
    }

    /// Pops the next queued `(tab_id, sxch_packet)` destined for Qupid (`apps/play`).
    pub fn take_next_qupid_packet(&mut self) -> Option<(u64, Vec<u8>)> {
        self.pending_qupid_packets.pop_front()
    }

    /// Verifies and decodes an `SXCH` v1 packet (mirrors Qupid receiver validation).
    pub fn verify_packet_for_qupid(packet: &[u8]) -> Result<CinemaHandoffPayload, HandoffError> {
        decode_cinema_handoff(packet)
    }

    /// Extracts active video stream metadata from `session`'s tab (`PagePipeline`
    /// native media metadata + `MediaSession` live position/rate) and builds a
    /// validated [`CinemaHandoffPayload`] with same-origin token scoping.
    pub fn build_payload(
        session: &BrowserSession,
        req: &CinemaHandoffRequest,
    ) -> Result<CinemaHandoffPayload, CinemaBridgeError> {
        let tab = session
            .tab(req.tab_id)
            .ok_or(CinemaBridgeError::TabNotFound)?;
        let media_session = session.media_hub().session(req.tab_id);

        let (stream_url, format, abr_variant, fallback_title, chapters, subtitle, yt_dur_ms) =
            if let Some(ref explicit_url) = req.override_stream_url {
                let fmt = req
                    .override_format
                    .unwrap_or_else(|| infer_stream_format(explicit_url));
                (
                    explicit_url.clone(),
                    fmt,
                    None,
                    tab.title.clone(),
                    Vec::new(),
                    req.preferred_subtitle_lang.clone(),
                    None,
                )
            } else if let Some(ref yt) = tab.native_media {
                extract_from_yt_info(yt, req)?
            } else {
                return Err(CinemaBridgeError::NoActiveVideoStream);
            };

        let position_ms = media_session
            .and_then(|ms| ms.extrapolate_position_ms(req.now_ms))
            .unwrap_or(0);

        let duration_ms = media_session
            .and_then(|ms| ms.position_state())
            .map(|ps| ps.duration_ms)
            .filter(|&d| d != LIVE_DURATION_MS && d > 0)
            .or(yt_dur_ms);

        let playback_rate_milli = media_session
            .and_then(|ms| ms.position_state())
            .map(|ps| ps.playback_rate_milli)
            .unwrap_or(NORMAL_PLAYBACK_RATE_MILLI);

        let title = media_session
            .and_then(|ms| ms.metadata())
            .map(|m| m.title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or(fallback_title);

        let mut payload = CinemaHandoffPayload::new(stream_url.clone(), format, position_ms)?;
        payload.title = title;
        payload.abr_variant = abr_variant;
        payload.duration_ms = duration_ms;
        payload.playback_rate_milli = playback_rate_milli;
        payload.active_subtitle_track = subtitle;
        payload.active_audio_track = req.preferred_audio_track.clone();
        payload.chapters = chapters;

        // Enforce same-origin token scoping: when a cookie token or referrer is
        // supplied, bind the security scope to the stream's canonical origin (or
        // tab origin if explicitly cross-checked) so cross-origin leaks fail hard.
        let mut scope = HandoffSecurityScope::for_stream_url(&stream_url)?;
        if let Some(ref tab_origin) = tab.origin {
            if req.cookie_token.is_some() {
                // Scope cookie tokens to the tab's origin so a tab can never
                // attach its session token to a third-party CDN/stream origin.
                scope.origin = tab_origin.clone();
            }
        }
        scope.referrer = req.referrer.clone();
        scope.cookie_token = req.cookie_token.clone();
        payload.security_scope = scope;

        payload.validate()?;
        Ok(payload)
    }

    /// Executes 1-Click Cinema Mode handoff:
    /// 1. Extracts & validates the [`CinemaHandoffPayload`].
    /// 2. Encodes the `SXCH` v1 binary packet.
    /// 3. Pauses the browser tab cleanly in [`BrowserSession`] (`MediaSessionHub`)
    ///    and reclaims its L1/L2 caches in `TabMemoryCompactor` to save RAM.
    /// 4. Enqueues the packet for Qupid (`apps/play`).
    pub fn trigger_cinema_handoff(
        &mut self,
        session: &mut BrowserSession,
        req: &CinemaHandoffRequest,
    ) -> Result<CinemaHandoffEmission, CinemaBridgeError> {
        let payload = match Self::build_payload(session, req) {
            Ok(p) => p,
            Err(err) => {
                self.stats.handoffs_rejected = self.stats.handoffs_rejected.saturating_add(1);
                return Err(err);
            }
        };

        let packet = match encode_cinema_handoff(&payload) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.stats.handoffs_rejected = self.stats.handoffs_rejected.saturating_add(1);
                return Err(CinemaBridgeError::Handoff(err));
            }
        };

        // Pause the browser tab cleanly so it stops decoding/playing audio
        // and freezes its exact playback position in MediaSessionHub.
        let tab_paused = session.set_tab_media_playback(
            req.tab_id,
            PlaybackState::Paused,
            None,
            None,
            req.now_ms,
        );

        // Reclaim the tab's L1/L2 caches to save RAM while Qupid owns playback.
        let mut ram_reclaimed_bytes = 0u64;
        if req.release_tab_caches_on_pause {
            if let Some(mut profile) = session.compactor().tab(req.tab_id).copied() {
                let reclaimable = profile
                    .offscreen_image_bytes
                    .saturating_add(profile.font_glyph_cache_bytes)
                    .saturating_add(profile.js_cache_bytes)
                    .saturating_add(profile.css_cache_bytes)
                    .saturating_add(profile.bfcache_bytes);
                profile.offscreen_image_bytes = 0;
                profile.font_glyph_cache_bytes = 0;
                profile.js_cache_bytes = 0;
                profile.css_cache_bytes = 0;
                profile.bfcache_bytes = 0;
                session.update_tab_memory(req.tab_id, profile);
                ram_reclaimed_bytes = reclaimable;
            }
        }

        if self.pending_qupid_packets.len() >= self.max_pending {
            self.pending_qupid_packets.pop_front();
        }
        self.pending_qupid_packets
            .push_back((req.tab_id, packet.clone()));
        self.last_emitted_tab = Some(req.tab_id);
        self.stats.handoffs_emitted = self.stats.handoffs_emitted.saturating_add(1);
        self.stats.total_ram_reclaimed_bytes = self
            .stats
            .total_ram_reclaimed_bytes
            .saturating_add(ram_reclaimed_bytes);

        Ok(CinemaHandoffEmission {
            tab_id: req.tab_id,
            payload,
            packet,
            tab_paused,
            ram_reclaimed_bytes,
        })
    }
}

#[allow(clippy::type_complexity)]
fn extract_from_yt_info(
    yt: &YtVideoInfo,
    req: &CinemaHandoffRequest,
) -> Result<
    (
        String,
        StreamFormat,
        Option<AbrVariant>,
        String,
        Vec<CinemaChapter>,
        Option<String>,
        Option<u64>,
    ),
    CinemaBridgeError,
> {
    let max_h = req.max_height.unwrap_or(u32::MAX);
    let chosen: &YtFormat = yt
        .best_video_format(max_h)
        .or_else(|| yt.video_formats().next())
        .or_else(|| yt.formats.first())
        .ok_or(CinemaBridgeError::NoActiveVideoStream)?;

    let stream_url = chosen.url.clone();
    let format = req
        .override_format
        .unwrap_or_else(|| infer_stream_format(&stream_url));
    let abr = AbrVariant::new(
        chosen.itag,
        chosen.width.unwrap_or(0),
        chosen.height.unwrap_or(0),
        chosen.bitrate,
        chosen.codecs().unwrap_or(""),
    );
    let chapters: Vec<CinemaChapter> = yt.chapters.iter().map(CinemaChapter::from).collect();
    let subtitle = req
        .preferred_subtitle_lang
        .as_deref()
        .and_then(|lang| yt.caption_for_lang(lang))
        .or_else(|| yt.captions.first())
        .map(|c| c.language_code.clone());
    let dur_ms = if yt.is_live || yt.duration_secs == 0 {
        None
    } else {
        Some(yt.duration_secs.saturating_mul(1_000))
    };

    Ok((
        stream_url,
        format,
        Some(abr),
        yt.title.clone(),
        chapters,
        subtitle,
        dur_ms,
    ))
}

fn infer_stream_format(url: &str) -> StreamFormat {
    let path_only = url.split(['?', '#']).next().unwrap_or(url);
    if path_only.len() >= 5 && path_only.as_bytes()[path_only.len() - 5..].eq_ignore_ascii_case(b".m3u8") {
        StreamFormat::Hls
    } else if path_only.len() >= 4 && path_only.as_bytes()[path_only.len() - 4..].eq_ignore_ascii_case(b".mpd")
    {
        StreamFormat::Dash
    } else {
        StreamFormat::Progressive
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use sex_web::{
        DocumentOutcome, MediaPositionState, ShieldLevel, TabMemoryProfile, SXCH_MAGIC,
        SXCH_VERSION_V1,
    };

    const SAMPLE_YT_HTML: &str = r#"
    <html><head><title>SexOS Cinema Demo</title></head><body>
    <script>
    var ytInitialPlayerResponse = {
      "videoDetails": {
        "videoId": "demo123",
        "title": "SexOS 240Hz Cinema Demo",
        "author": "SexOS Media",
        "lengthSeconds": "600",
        "isLiveContent": false,
        "shortDescription": "0:00 Intro\n1:30 Architecture\n5:00 Demo"
      },
      "streamingData": {
        "formats": [
          {
            "itag": 22,
            "mimeType": "video/mp4; codecs=\"avc1.64001F, mp4a.40.2\"",
            "width": 1280,
            "height": 720,
            "bitrate": 2500000,
            "url": "https://cdn.video.example/streams/demo-720p.mp4"
          }
        ],
        "adaptiveFormats": [
          {
            "itag": 248,
            "mimeType": "video/webm; codecs=\"vp9\"",
            "width": 1920,
            "height": 1080,
            "bitrate": 4800000,
            "url": "https://cdn.video.example/streams/demo-1080p.m3u8"
          }
        ]
      },
      "captions": {
        "playerCaptionsTracklistRenderer": {
          "captionTracks": [
            {
              "baseUrl": "https://cdn.video.example/cc/en.vtt",
              "name": { "simpleText": "English" },
              "languageCode": "en"
            }
          ]
        }
      }
    };
    </script>
    </body></html>
    "#;

    #[test]
    fn one_click_sxch_cinema_handoff_round_trip_pauses_tab_and_reclaims_ram() {
        let mut session = BrowserSession::new(240, ShieldLevel::Standard, [0x77; 32]);
        let tab = session.open_tab("https://cdn.video.example/watch?v=demo123", true, 1_000);

        // Commit YouTube-style HTML via PagePipeline -> NativeMedia.
        let outcome = session
            .commit_document(
                tab,
                "https://cdn.video.example/watch?v=demo123",
                SAMPLE_YT_HTML,
                false,
                1_000,
            )
            .unwrap();
        assert!(matches!(outcome, DocumentOutcome::NativeMedia(_)));

        // Start playback at 42_000 ms (1.25x speed) at t = 1_000 ms.
        let pos = MediaPositionState::new(600_000, 42_000, 1_250, 1_000).unwrap();
        assert!(session.set_tab_media_playback(
            tab,
            PlaybackState::Playing,
            Some(pos),
            None,
            1_000,
        ));
        assert!(session.tab(tab).unwrap().playing_audio);

        // Populate tab L1/L2 caches so we verify RAM reclamation on handoff.
        let mut mem = TabMemoryProfile::active(tab, 1_000);
        mem.offscreen_image_bytes = 8 * 1024 * 1024;
        mem.js_cache_bytes = 6 * 1024 * 1024;
        mem.css_cache_bytes = 2 * 1024 * 1024;
        mem.dom_and_heap_bytes = 32 * 1024 * 1024;
        assert!(session.update_tab_memory(tab, mem));

        // Trigger 1-Click Cinema Mode at t = 5_000 ms (+4_000 ms at 1.25x => +5_000 ms => 47_000 ms).
        let mut bridge = CinemaBridge::new();
        let mut req = CinemaHandoffRequest::for_tab(tab, 5_000);
        req.max_height = Some(1080);
        req.preferred_subtitle_lang = Some("en".to_string());
        req.preferred_audio_track = Some("en-5.1".to_string());
        req.referrer = Some("https://cdn.video.example/watch?v=demo123".to_string());
        req.cookie_token = Some("sess=abc123".to_string());

        let emitted = bridge.trigger_cinema_handoff(&mut session, &req).unwrap();
        assert!(emitted.tab_paused);
        assert_eq!(emitted.ram_reclaimed_bytes, 16 * 1024 * 1024);
        assert_eq!(&emitted.packet[..4], &SXCH_MAGIC);
        assert_eq!(emitted.packet[4], SXCH_VERSION_V1);

        // Browser tab is cleanly paused and no longer audible.
        assert!(!session.tab(tab).unwrap().playing_audio);
        assert_eq!(
            session.media_hub().session(tab).unwrap().playback_state(),
            PlaybackState::Paused
        );

        // Qupid receives and decodes the exact SXCH v1 packet.
        let (pkt_tab, pkt_bytes) = bridge.take_next_qupid_packet().unwrap();
        assert_eq!(pkt_tab, tab);
        let decoded = CinemaBridge::verify_packet_for_qupid(&pkt_bytes).unwrap();
        assert_eq!(decoded, emitted.payload);
        assert_eq!(decoded.position_ms, 47_000);
        assert_eq!(decoded.duration_ms, Some(600_000));
        assert_eq!(decoded.playback_rate_milli, 1_250);
        assert_eq!(decoded.format, StreamFormat::Hls);
        assert_eq!(decoded.title, "SexOS 240Hz Cinema Demo");
        assert_eq!(decoded.abr_variant.as_ref().unwrap().height, 1080);
        assert_eq!(decoded.active_subtitle_track.as_deref(), Some("en"));
        assert_eq!(decoded.active_audio_track.as_deref(), Some("en-5.1"));
        assert_eq!(
            decoded.security_scope.cookie_token.as_deref(),
            Some("sess=abc123")
        );
        assert_eq!(bridge.stats().handoffs_emitted, 1);
    }

    #[test]
    fn cinema_bridge_enforces_same_origin_token_and_referrer_scoping() {
        let mut session = BrowserSession::new(240, ShieldLevel::Standard, [0x99; 32]);
        let tab = session.open_tab("https://site-a.example/player", true, 1_000);
        let pos = MediaPositionState::new(120_000, 10_000, 1_000, 1_000).unwrap();
        session.set_tab_media_playback(tab, PlaybackState::Playing, Some(pos), None, 1_000);

        let mut bridge = CinemaBridge::new();

        // Cross-origin cookie token leakage (tab is site-a.example, stream is cdn-b.example) MUST fail.
        let mut leaky_token_req = CinemaHandoffRequest::for_tab(tab, 2_000);
        leaky_token_req.override_stream_url =
            Some("https://cdn-b.example/video/master.m3u8".to_string());
        leaky_token_req.cookie_token = Some("secret_site_a_cookie=1".to_string());

        assert_eq!(
            bridge.trigger_cinema_handoff(&mut session, &leaky_token_req),
            Err(CinemaBridgeError::Handoff(
                HandoffError::CrossOriginTokenLeakage
            ))
        );
        // Tab must remain playing because handoff was rejected.
        assert_eq!(
            session.media_hub().session(tab).unwrap().playback_state(),
            PlaybackState::Playing
        );

        // Cross-origin referrer MUST also fail.
        let mut leaky_ref_req = CinemaHandoffRequest::for_tab(tab, 2_000);
        leaky_ref_req.override_stream_url =
            Some("https://cdn-b.example/video/master.m3u8".to_string());
        leaky_ref_req.referrer = Some("https://site-a.example/private".to_string());

        assert_eq!(
            bridge.trigger_cinema_handoff(&mut session, &leaky_ref_req),
            Err(CinemaBridgeError::Handoff(
                HandoffError::CrossOriginReferrer
            ))
        );
        assert_eq!(bridge.stats().handoffs_rejected, 2);
        assert_eq!(bridge.pending_packet_count(), 0);
    }
}
