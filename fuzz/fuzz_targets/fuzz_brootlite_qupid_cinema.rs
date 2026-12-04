// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

/// The longest prefix of `s` that is at most `max` bytes and ends on a character boundary.
fn prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[allow(dead_code)]
#[path = "../../apps/brootlite/src/addon_sandbox.rs"]
mod addon_sandbox;

#[allow(dead_code)]
#[path = "../../apps/brootlite/src/catalog_rank.rs"]
mod catalog_rank;

#[allow(dead_code)]
#[path = "../../apps/brootlite/src/smart_subs.rs"]
mod smart_subs;

#[allow(dead_code)]
#[path = "../../apps/brootlite/src/swarm_sched.rs"]
mod swarm_sched;

#[allow(dead_code)]
#[path = "../../apps/brootlite/src/cinema_pipeline.rs"]
mod cinema_pipeline;

#[allow(dead_code)]
#[path = "../../apps/play/src/hls_dash.rs"]
mod hls_dash;

#[allow(dead_code)]
#[path = "../../apps/play/src/spatial_audio.rs"]
mod spatial_audio;

#[allow(dead_code)]
#[path = "../../apps/play/src/cinema_receiver.rs"]
mod cinema_receiver;

use addon_sandbox::{
    has_path_traversal, parse_manifest_json, AddonManifest, AddonRouter, ResourceKind,
    RouterConfig, SandboxGate,
};
use cinema_pipeline::{
    AddonFetchOutcome, AddonRawStream, BrootliteSession, CinemaDisplayMode as BrootDisplayMode,
    HandoffRequest, MediaQuery, SubtitleSyncMode,
};
use cinema_receiver::{
    decode_sxch_v1 as recv_decode_sxch_v1, infer_channel_layout, CinemaChapter, CinemaDisplayMode,
    CinemaReceiverOptions, HandoffAbrVariant, HandoffSecurityScope, QupidCinemaSession,
    StreamFormat, SxchPacket, LIVE_DURATION_MS, NORMAL_PLAYBACK_RATE_MILLI,
};
use hls_dash::{
    parse_hls, parse_iso8601_duration_ms, parse_mpd, resolve_uri, AbrConfig, AbrController,
    AbrVariant, HlsPlaylist,
};
use smart_subs::{
    detect_format, parse_ass, parse_srt, parse_timestamp_ms, parse_vtt, strip_style_tags,
    SubtitleTrack,
};
use spatial_audio::{
    soft_clip, BauerCrossfeed, ChannelLayout, CrossfeedPreset, SpatialConfig, SpatialDownmixer,
};
use swarm_sched::{
    ewma_u64, PieceSchedulerConfig, SwarmPieceScheduler, TitForTatConfig, TitForTatScheduler,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_f32_unit(&mut self) -> f32 {
        let raw = self.next_u16() as i16;
        (raw as f32) / 16384.0
    }

    fn next_ascii(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len.max(1) + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            s.push((b'a' + (b % 26)) as char);
        }
        s
    }
}

fn pick_resource_kind(b: u8) -> ResourceKind {
    match b % 4 {
        0 => ResourceKind::Catalog,
        1 => ResourceKind::Meta,
        2 => ResourceKind::Stream,
        _ => ResourceKind::Subtitles,
    }
}

fn pick_channel_layout(b: u8) -> ChannelLayout {
    match b % 3 {
        0 => ChannelLayout::Stereo,
        1 => ChannelLayout::Surround51,
        _ => ChannelLayout::Surround71,
    }
}

fn pick_crossfeed(cur: &mut ByteCursor<'_>) -> CrossfeedPreset {
    match cur.next_u8() % 5 {
        0 => CrossfeedPreset::Off,
        1 => CrossfeedPreset::Default,
        2 => CrossfeedPreset::Cmoy,
        3 => CrossfeedPreset::JanMeier,
        _ => CrossfeedPreset::Custom {
            cutoff_hz: 100.0 + (cur.next_u16() as f32 % 4500.0),
            feed_level: (cur.next_u8() as f32) / 255.0,
            delay_us: (cur.next_u16() as f32) % 800.0,
        },
    }
}

fn pick_stream_format(b: u8) -> StreamFormat {
    match b % 3 {
        0 => StreamFormat::Hls,
        1 => StreamFormat::Dash,
        _ => StreamFormat::Progressive,
    }
}

fn fuzz_addon_sandbox(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let text = String::from_utf8_lossy(raw);
    let _ = has_path_traversal(&text);

    let mut gate = SandboxGate::new();
    let mut router = AddonRouter::new(RouterConfig::default());

    if let Ok(manifest) = parse_manifest_json(&text) {
        gate.register(manifest.clone());
        router.register_addon(manifest);
    }

    let fallback = AddonManifest {
        id: "org.sexos.fuzz.addon".to_string(),
        name: "Fuzz Addon".to_string(),
        version: "1.0.0".to_string(),
        base_url: Some("https://cdn.sexos.org/addon".to_string()),
        allowed_domains: vec!["*.sexos.org".to_string(), "api.example.com".to_string()],
        resources: vec![
            ResourceKind::Catalog,
            ResourceKind::Meta,
            ResourceKind::Stream,
            ResourceKind::Subtitles,
        ],
        max_timeout_ms: 5_000,
        max_response_bytes: 512 * 1024,
        allow_http: cur.next_bool(),
    };
    gate.register(fallback.clone());
    router.register_addon(fallback);

    let _ = gate.check_request(
        "org.sexos.fuzz.addon",
        pick_resource_kind(cur.next_u8()),
        prefix(&text, 256),
        cur.next_u32(),
    );
    let _ = gate.check_response_size("org.sexos.fuzz.addon", cur.next_u32() as usize);

    let mut now_ms: u64 = 1_000;
    let ops = 1 + ((cur.next_u8() as usize) % 16);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 15_000);
        match cur.next_u8() % 4 {
            0 => router.record_success("org.sexos.fuzz.addon", cur.next_u16() as u32),
            1 => router.record_failure("org.sexos.fuzz.addon", now_ms),
            2 => {
                let suffix = if cur.next_bool() {
                    prefix(&text, 64).to_string()
                } else {
                    format!("stream/movie/{}.json", cur.next_ascii(8))
                };
                let _ = router.plan_fanout(
                    pick_resource_kind(cur.next_u8()),
                    &suffix,
                    now_ms,
                    1 + ((cur.next_u8() as usize) % 4),
                );
            }
            _ => {
                let _ = (
                    router.effective_circuit_state("org.sexos.fuzz.addon", now_ms),
                    router.ewma_latency_ms("org.sexos.fuzz.addon"),
                );
            }
        }
    }
}

fn fuzz_swarm_sched(cur: &mut ByteCursor<'_>) {
    let total_pieces = (cur.next_u8() as usize) % 64;
    let cfg = PieceSchedulerConfig {
        head_window: (cur.next_u8() as usize) % 12,
        tail_window: (cur.next_u8() as usize) % 6,
        endgame_threshold: (cur.next_u8() as usize) % 8,
    };
    let mut sched = SwarmPieceScheduler::new(total_pieces, cfg);
    let mut tft = TitForTatScheduler::new(TitForTatConfig::default());

    let peer_count = 1 + ((cur.next_u8() as u32) % 8);
    let mut now_ms: u64 = 1_000;
    for p in 1..=peer_count {
        tft.add_peer(p, now_ms);
        if cur.next_bool() {
            sched.set_peer_seeder(p);
        } else {
            let n = (cur.next_u8() as usize) % 16;
            let mut pieces = Vec::with_capacity(n);
            for _ in 0..n {
                pieces.push((cur.next_u8() as usize) % total_pieces.max(1));
            }
            sched.set_peer_pieces(p, &pieces);
        }
    }

    let ops = 1 + ((cur.next_u8() as usize) % 32);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 12_000);
        let peer_id = 1 + ((cur.next_u8() as u32) % (peer_count + 1));
        match cur.next_u8() % 10 {
            0 => {
                let _ = sched.next_piece_for_peer(peer_id);
            }
            1 => {
                let piece = (cur.next_u8() as usize) % (total_pieces + 2);
                let _ = sched.mark_piece_complete(piece, peer_id);
            }
            2 => {
                sched.set_playhead(cur.next_u8() as usize);
            }
            3 => {
                sched.record_peer_have(peer_id, cur.next_u8() as usize);
            }
            4 => {
                sched.cancel_peer_requests(peer_id);
            }
            5 => {
                sched.remove_peer(peer_id);
                tft.remove_peer(peer_id);
            }
            6 => {
                tft.set_peer_flags(peer_id, cur.next_bool(), cur.next_bool(), cur.next_bool());
                tft.record_download_sample(peer_id, cur.next_u32() as u64, now_ms);
                tft.record_upload_sample(peer_id, cur.next_u32() as u64, now_ms);
            }
            7 => {
                let _ = tft.detect_snubs(now_ms);
            }
            8 => {
                let _ = tft.tick_rechoke(now_ms);
            }
            _ => {
                let _ = (
                    sched.completed_count(),
                    sched.remaining_count(),
                    sched.completion_permille(),
                    sched.contiguous_buffer_from_playhead(),
                    sched.in_endgame(),
                    ewma_u64(cur.next_u32() as u64, cur.next_u32() as u64, 300),
                );
            }
        }
    }
}

fn fuzz_smart_subs(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let text = String::from_utf8_lossy(raw);
    let _ = detect_format(&text);
    let _ = strip_style_tags(prefix(&text, 512));
    let _ = parse_timestamp_ms(prefix(&text, 64));
    let _ = parse_srt(&text);
    let _ = parse_vtt(&text);
    let _ = parse_ass(&text);

    let mut track = SubtitleTrack::parse(&text);
    let probe_ms = cur.next_u32() as u64;
    let _ = track.cue_at(probe_ms);
    let _ = track.active_cues_at(probe_ms);
    let _ = track.next_cue_after(probe_ms);

    let delta = (cur.next_u32() as i32) as i64;
    track.shift_offset_ms(delta);
    track.resync_23976_to_25();
    track.resync_25_to_23976();
    track.resync_fps_rational(
        1 + ((cur.next_u16() as u64) % 60_000),
        1 + ((cur.next_u16() as u64) % 1_001),
        1 + ((cur.next_u16() as u64) % 60_000),
        1 + ((cur.next_u16() as u64) % 1_001),
    );
    let _ = track.cue_at(probe_ms);
}

fn fuzz_cinema_pipeline(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw SXCH v1 wire decode on Brootlite side.
    let _ = cinema_pipeline::decode_sxch_v1(raw);
    let _ = cinema_pipeline::fnv1a_32(raw);

    // 2. BrootliteSession end-to-end flow.
    let text = String::from_utf8_lossy(raw);
    let mut session = BrootliteSession::new();
    let _ = session.register_addon_json(&text);

    let manifest = AddonManifest {
        id: "org.sexos.cinema.addon".to_string(),
        name: "Cinema Addon".to_string(),
        version: "1.0.0".to_string(),
        base_url: Some("https://stream.sexos.org/api".to_string()),
        allowed_domains: vec!["*.sexos.org".to_string()],
        resources: vec![ResourceKind::Stream, ResourceKind::Subtitles],
        max_timeout_ms: 5_000,
        max_response_bytes: 256 * 1024,
        allow_http: false,
    };
    session.register_addon(manifest);

    let query = MediaQuery::new("tt1375666", "movie", "Fuzz Cinema");
    let use_transport_err = cur.next_u8() % 5 == 0;
    let payload_sz = (cur.next_u32() as usize) % (300 * 1024);
    let latency = (cur.next_u16() as u32) % 2_000;
    let _ = session.resolve_streams(&query, 1_000, 4, |_target| {
        if use_transport_err {
            AddonFetchOutcome::TransportError
        } else {
            AddonFetchOutcome::Ok {
                payload_bytes: payload_sz,
                latency_ms: latency,
                streams: vec![
                    AddonRawStream::direct(
                        "https://stream.sexos.org/hls/master.m3u8",
                        "Fuzz 4K HDR",
                        "2160p HEVC 5.1",
                    ),
                    AddonRawStream::swarm(
                        "https://stream.sexos.org/swarm/movie.mkv",
                        "Fuzz Swarm 1080p",
                        "1080p",
                        42,
                        "deadbeef",
                    ),
                ],
            }
        }
    });

    let _ = session.select_stream(0);
    if let Ok(swarm) = session.start_swarm_playback(
        "deadbeef",
        1 + ((cur.next_u8() as usize) % 24),
        1 + ((cur.next_u16() as u64) % 65_536),
        PieceSchedulerConfig::default(),
    ) {
        swarm.add_seeder(1, 1_000);
        if let Some(assign) = swarm.next_piece_for_peer(1) {
            let _ = swarm.mark_piece_complete(assign.piece, 1);
        }
        swarm.seek_to_piece(cur.next_u8() as usize);
        let _ = (swarm.is_playback_ready(), swarm.completion_permille());
    }

    if session.attach_subtitles("en", "English", &text).is_ok() {
        let mode = match cur.next_u8() % 3 {
            0 => SubtitleSyncMode::OffsetMs((cur.next_u16() as i16) as i64),
            1 => SubtitleSyncMode::Fps23976To25,
            _ => SubtitleSyncMode::Fps25To23976,
        };
        let _ = session.resync_subtitles(mode);
        let _ = session.subtitle_cue_at(cur.next_u32() as u64);
    }

    let req = HandoffRequest {
        display_mode: if cur.next_bool() {
            BrootDisplayMode::CinemaFullscreen
        } else {
            BrootDisplayMode::PictureInPicture
        },
        position_ms: (cur.next_u32() as u64) % 100_000,
        duration_ms: Some(120_000),
        playback_rate_milli: NORMAL_PLAYBACK_RATE_MILLI,
        ..HandoffRequest::default()
    };

    // Cross-crate wire compatibility check: Brootlite SXCH v1 -> Qupid CinemaReceiver.
    if let Ok(bundle) = session.build_qupid_handoff(&req) {
        let decoded = recv_decode_sxch_v1(&bundle.wire_bytes)
            .expect("Brootlite SXCH v1 packet must decode in Qupid cinema_receiver");
        assert_eq!(decoded.stream_url, bundle.packet.stream_url);
        let _ = QupidCinemaSession::from_sxch_bytes(
            &bundle.wire_bytes,
            CinemaReceiverOptions::default(),
        );
    }
}

fn fuzz_qupid_hls_dash(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let text = String::from_utf8_lossy(raw);
    let _ = parse_iso8601_duration_ms(prefix(&text, 64));
    let _ = resolve_uri("https://cdn.sexos.org/live/master.m3u8", prefix(&text, 128));

    if let Ok(playlist) = parse_hls(&text) {
        match playlist {
            HlsPlaylist::Master(master) => {
                if let Some(mut abr) = AbrController::from_hls_master(&master, AbrConfig::default())
                {
                    for _ in 0..6 {
                        abr.record_sample(cur.next_u32() as u64, 1 + (cur.next_u16() as u64));
                        let _ = abr.select(cur.next_u16() as u64);
                    }
                }
            }
            HlsPlaylist::Media(media) => {
                let _ = (media.total_duration_ms(), media.is_live());
            }
        }
    }

    if let Ok(mpd) = parse_mpd(&text) {
        let _ = mpd.video_representations();
        if let Some(mut abr) = AbrController::from_dash_manifest(&mpd, AbrConfig::default()) {
            for _ in 0..6 {
                abr.record_sample(cur.next_u32() as u64, 1 + (cur.next_u16() as u64));
                let _ = abr.select(cur.next_u16() as u64);
            }
        }
    }

    // Synthetic ABR controller stress.
    let rungs = [
        AbrVariant {
            original_index: 0,
            bandwidth_bps: 500_000,
            width: 640,
            height: 360,
        },
        AbrVariant {
            original_index: 1,
            bandwidth_bps: 2_500_000,
            width: 1280,
            height: 720,
        },
        AbrVariant {
            original_index: 2,
            bandwidth_bps: 8_000_000,
            width: 1920,
            height: 1080,
        },
    ];
    if let Some(mut abr) = AbrController::new(&rungs, AbrConfig::default()) {
        let steps = 1 + ((cur.next_u8() as usize) % 16);
        for _ in 0..steps {
            abr.record_sample(cur.next_u32() as u64, cur.next_u16() as u64);
            let _ = abr.select(cur.next_u16() as u64);
        }
        let _ = (abr.estimated_bandwidth_bps(), abr.current_variant(), abr.rung_count());
    }
}

fn fuzz_qupid_spatial_audio(cur: &mut ByteCursor<'_>) {
    let sample_rate = match cur.next_u8() % 4 {
        0 => 44_100,
        1 => 48_000,
        2 => 96_000,
        _ => 192_000,
    };
    let layout = pick_channel_layout(cur.next_u8());
    let crossfeed = pick_crossfeed(cur);
    let mut cfg = SpatialConfig::new(sample_rate, layout);
    cfg.crossfeed = crossfeed;
    cfg.lfe_gain = (cur.next_u8() as f32) / 255.0;
    cfg.lfe_cutoff_hz = 40.0 + (cur.next_u8() as f32);
    cfg.master_gain = 0.25 + ((cur.next_u8() as f32) / 128.0);
    cfg.limiter_threshold = 0.55 + ((cur.next_u8() as f32) / 600.0);

    let mut downmixer = SpatialDownmixer::new(cfg);
    let mut xf = BauerCrossfeed::new(crossfeed, sample_rate);

    let ch = layout.channels();
    let frames = 1 + ((cur.next_u8() as usize) % 16);
    let mut interleaved = Vec::with_capacity(frames * ch);
    for _ in 0..(frames * ch) {
        interleaved.push(cur.next_f32_unit());
    }
    let mut out_stereo = vec![0.0f32; frames * 2];
    let processed = downmixer.process_interleaved(&interleaved, &mut out_stereo);
    assert_eq!(processed, frames);
    for s in &out_stereo {
        assert!(s.is_finite());
    }

    let single = downmixer.process_frame(&interleaved[..ch]);
    assert!(single[0].is_finite() && single[1].is_finite());

    let xf_out = xf.process_frame(single[0], single[1]);
    assert!(xf_out[0].is_finite() && xf_out[1].is_finite());
    let _ = soft_clip(cur.next_f32_unit() * 4.0, cfg.limiter_threshold);

    downmixer.set_layout(pick_channel_layout(cur.next_u8()));
    downmixer.set_crossfeed(pick_crossfeed(cur));
    downmixer.reset();
}

fn fuzz_qupid_cinema_receiver(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte SXCH v1 decode & hydration (must never panic).
    let opts = CinemaReceiverOptions {
        audio_sample_rate: 48_000,
        layout_override: if cur.next_bool() {
            Some(pick_channel_layout(cur.next_u8()))
        } else {
            None
        },
        headphone_crossfeed: pick_crossfeed(cur),
        abr_config: AbrConfig::default(),
        display_mode: if cur.next_bool() {
            CinemaDisplayMode::CinemaFullscreen
        } else {
            CinemaDisplayMode::PictureInPicture
        },
    };
    let _ = recv_decode_sxch_v1(raw);
    let _ = QupidCinemaSession::from_sxch_bytes(raw, opts);

    let text = String::from_utf8_lossy(&raw[..raw.len().min(256)]);
    let _ = infer_channel_layout(Some(&text), Some(&text));
    if let Ok(scope) = HandoffSecurityScope::for_stream_url(&text) {
        let _ = scope.validate_for_stream(&text);
        let _ = scope.authorized_headers_for(&text);
    }

    // 2. Structured SXCH v1 encode -> decode -> hydrate -> playback control round-trip.
    let duration_ms = match cur.next_u8() % 3 {
        0 => None,
        1 => Some(LIVE_DURATION_MS),
        _ => Some(60_000 + (cur.next_u32() as u64 % 3_600_000)),
    };
    let pos_ms = match duration_ms {
        Some(d) if d != LIVE_DURATION_MS => (cur.next_u32() as u64) % (d + 1),
        _ => cur.next_u32() as u64,
    };
    let stream_url = "https://cinema.sexos.org/watch/master.m3u8".to_string();
    let scope = HandoffSecurityScope::new(
        "https://cinema.sexos.org",
        if cur.next_bool() {
            Some("https://cinema.sexos.org/embed".to_string())
        } else {
            None
        },
        if cur.next_bool() {
            Some("session=fuzz_token".to_string())
        } else {
            None
        },
    );
    let packet = SxchPacket {
        stream_url,
        format: pick_stream_format(cur.next_u8()),
        title: cur.next_ascii(24),
        abr_variant: if cur.next_bool() {
            Some(HandoffAbrVariant::new(
                cur.next_u8() as u32,
                1920,
                1080,
                4_500_000,
                "avc1.640028,ec-3",
            ))
        } else {
            None
        },
        position_ms: pos_ms,
        duration_ms,
        playback_rate_milli: 250 + ((cur.next_u16() as u32) % 3750),
        active_subtitle_track: Some("en".to_string()),
        active_audio_track: Some("en-5.1".to_string()),
        chapters: vec![
            CinemaChapter::new("Intro", 0),
            CinemaChapter::new("Act I", 10_000),
            CinemaChapter::new("Finale", 45_000),
        ],
        security_scope: scope,
    };

    if let Ok(wire) = packet.encode() {
        let decoded = SxchPacket::decode(&wire).expect("valid encoded SXCH v1 must decode");
        assert_eq!(decoded, packet);
        if let Ok(mut session) = QupidCinemaSession::from_sxch_bytes(&wire, opts) {
            let _ = session.seek_ms(cur.next_u32() as u64);
            let _ = session.advance_playback_ms(cur.next_u16() as u64);
            let _ = session.set_playback_rate_milli(cur.next_u16() as u32);
            let _ = session.current_chapter();
            let _ = session.next_chapter();
            let _ = session.prev_chapter();
            let _ = session.jump_to_chapter((cur.next_u8() as usize) % 5);
            let _ = session.authorized_headers_for("https://cinema.sexos.org/seg0.ts");
            let _ = session.authorized_headers_for("https://evil.example.com/steal");
            let frame = [0.1f32; 8];
            let stereo = session.downmix_frame(&frame[..session.spatial_downmixer().config().layout.channels()]);
            assert!(stereo[0].is_finite() && stereo[1].is_finite());
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 7 {
        0 => fuzz_addon_sandbox(data, &mut cur),
        1 => fuzz_swarm_sched(&mut cur),
        2 => fuzz_smart_subs(data, &mut cur),
        3 => fuzz_cinema_pipeline(data, &mut cur),
        4 => fuzz_qupid_hls_dash(data, &mut cur),
        5 => fuzz_qupid_spatial_audio(&mut cur),
        _ => fuzz_qupid_cinema_receiver(data, &mut cur),
    }
});
