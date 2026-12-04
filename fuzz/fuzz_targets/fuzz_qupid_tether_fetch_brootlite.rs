// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Qupid 4K60 HDR10 DMA-BUF Cinema Pipeline & Dependencies
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/play/src/hls_dash.rs"]
mod hls_dash;

#[allow(dead_code)]
#[path = "../../apps/play/src/spatial_audio.rs"]
mod spatial_audio;

#[allow(dead_code)]
#[path = "../../apps/play/src/cinema_receiver.rs"]
mod cinema_receiver;

#[allow(dead_code)]
#[path = "../../apps/play/src/dmabuf_4k60_bridge.rs"]
mod dmabuf_4k60_bridge;

// ---------------------------------------------------------------------------
// Tether SXP9 over WireGuard Encrypted Peer Tunnel
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/tether/src/x9_proto.rs"]
mod x9_proto;

#[allow(dead_code)]
#[path = "../../apps/tether/src/x9_wireguard_tunnel.rs"]
mod x9_wireguard_tunnel;

// ---------------------------------------------------------------------------
// Kaleidoscope Live End-to-End Fetch & Streaming Redirect Pipeline
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/live_fetch_pipeline.rs"]
mod live_fetch_pipeline;

// ---------------------------------------------------------------------------
// Brootlite <-> Qupid 4K60 Media Theater Handoff (SXTH v1)
// ---------------------------------------------------------------------------
#[allow(dead_code)]
#[path = "../../apps/brootlite/src/theater_handoff.rs"]
mod theater_handoff;

use cinema_receiver::CinemaReceiverOptions;
use dmabuf_4k60_bridge::{
    tonemap_nits_to_sdr_u8, CinemaFrameQueue, DisplayCapabilities, DmaBufFrameDescriptor,
    DmaBufPixelFormat, Hdr10StaticMetadata, Hdr10ToneMapMode, QupidCinemaPipeline, SubtitleCue,
    VSyncRefreshRate,
};
use live_fetch_pipeline::{
    AbortController, FetchError, FetchRequest, FetchTransport, LiveFetchPipeline,
    RawNetworkRequest, RawNetworkResponse, RedirectPolicy,
};
use sex_http::http_cache_compress::DecoderLimits;
use sex_http::web_security_policy::{CorsCredentialsMode, ParsedUrl};
use theater_handoff::{
    AudioChannelLayout, ChapterMarker, StreamSourceKind, SubtitleFormatKind, SubtitleTrackRef,
    TheaterCapabilities, TheaterHandoffBridge, TheaterLaunchPacket, COLLAR_CAP_HDR10_OUT,
    COLLAR_CAP_SWARM_STREAM, COLLAR_CAP_THEATER_LAUNCH,
};
use x9_wireguard_tunnel::{
    AntiReplayWindow, TunnelChannel, TunnelConfig, TunnelError, TunnelPacket, TunnelRole,
    X9WireGuardTunnel, TUNNEL_MTU,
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

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_dmabuf_4k60_bridge(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Fuzz raw SXCH v1 ingestion with untrusted bytes.
    let display = if c.next_bool() {
        DisplayCapabilities::hdr10_240hz()
    } else {
        DisplayCapabilities::sdr_60hz()
    };
    let _ = QupidCinemaPipeline::ingest_sxch_bytes(
        raw,
        CinemaReceiverOptions::default(),
        display,
        usize::from(c.next_u8() % 20),
    );

    // 2. Fuzz DmaBufFrameDescriptor validation & bounded CinemaFrameQueue.
    let fmt = match c.next_u8() % 3 {
        0 => DmaBufPixelFormat::P010Hdr10,
        1 => DmaBufPixelFormat::Nv12,
        _ => DmaBufPixelFormat::Rgba8,
    };
    let hdr10 = if c.next_bool() {
        Some(Hdr10StaticMetadata::hdr10_standard_1000_nits())
    } else {
        None
    };
    let fuzzed_desc = DmaBufFrameDescriptor {
        dmabuf_handle: u64::from(c.next_u32()),
        frame_seq: u64::from(c.next_u16()),
        pts_us: u64::from(c.next_u32()),
        duration_us: u64::from(c.next_u16()),
        width: u32::from(c.next_u16()),
        height: u32::from(c.next_u16()),
        format: fmt,
        y_stride_bytes: u32::from(c.next_u16()),
        uv_offset_bytes: c.next_u32(),
        uv_stride_bytes: u32::from(c.next_u16()),
        buffer_size_bytes: u64::from(c.next_u32()),
        hdr10,
        modifier: u64::from(c.next_u32()),
    };
    let _ = fuzzed_desc.validate();

    // 3. Invariant: SDR display must never pass through raw HDR10 PQ/BT.2020.
    let valid_hdr_frame = DmaBufFrameDescriptor::new_4k60_p010_hdr10(
        1,
        1,
        16_667,
        Hdr10StaticMetadata::hdr10_master_4000_nits(),
    );
    let mut sdr_disp = DisplayCapabilities::sdr_60hz();
    sdr_disp.sdr_fallback_mode = match c.next_u8() % 5 {
        0 => Hdr10ToneMapMode::Passthrough,
        1 => Hdr10ToneMapMode::SdrBypass,
        2 => Hdr10ToneMapMode::Bt2390Eetf,
        3 => Hdr10ToneMapMode::HableFilmic,
        _ => Hdr10ToneMapMode::Reinhard,
    };
    let resolved_mode = sdr_disp.resolve_tonemap_mode(&valid_hdr_frame);
    assert!(
        resolved_mode.is_sdr_fallback(),
        "SDR display must always tone-map HDR10 frames, got {resolved_mode:?}"
    );
    let _ = tonemap_nits_to_sdr_u8(
        u32::from(c.next_u16()),
        u32::from(c.next_u16()),
        u32::from(c.next_u16()),
        resolved_mode,
    );

    // 4. Exercise CinemaFrameQueue enqueue / peek / pop / flush.
    if let Ok(mut queue) = CinemaFrameQueue::new(usize::from(c.next_u8() % 8) + 1) {
        let count = usize::from(c.next_u8() % 12) + 1;
        for i in 0..count {
            let f = DmaBufFrameDescriptor::new_4k60_p010_hdr10(
                (i as u64) + 1,
                (i as u64) + 1,
                ((i as u64) + 1) * 16_667,
                Hdr10StaticMetadata::hdr10_standard_1000_nits(),
            );
            let _ = queue.enqueue(f);
            if c.next_bool() {
                let _ = queue.peek();
                let _ = queue.pop();
            }
        }
        let _ = queue.flush();
    }

    // 5. Exercise SubtitleCue & VSyncRefreshRate helpers.
    let mut sub_state = dmabuf_4k60_bridge::SubtitleSyncState::new(Some(String::from("en")));
    let mut cues = Vec::new();
    for i in 0..4u32 {
        let start = u64::from(c.next_u16()) * 1000;
        let end = start.saturating_add(u64::from(c.next_u16()) * 1000);
        cues.push(SubtitleCue::new(i, start, end, c.next_string(24)));
    }
    sub_state.load_cues(cues);
    let _ = sub_state.active_cue_at(u64::from(c.next_u16()) * 1000);
    let _ = VSyncRefreshRate::Hz240.vblanks_per_60fps_frame();
}

fn fuzz_x9_wireguard_tunnel(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Fuzz raw wire parsing & anti-replay sliding window directly.
    let _ = TunnelPacket::from_wire(raw[..raw.len().min(TUNNEL_MTU + 64)].to_vec());

    let mut window = AntiReplayWindow::new();
    for _ in 0..(usize::from(c.next_u8() % 16) + 2) {
        let ctr = u64::from(c.next_u16());
        let ok = window.record(ctr);
        if ok {
            // Re-recording the exact same counter must immediately be rejected.
            assert!(
                !window.record(ctr),
                "AntiReplayWindow must reject duplicate counter {ctr}"
            );
        }
    }

    // 2. Pair Initiator and Responder tunnels, verify AEAD tamper rejection and anti-replay.
    let mut secret = [0u8; 32];
    for b in &mut secret {
        *b = c.next_u8();
    }
    let mut now_ms = 1_000u64;
    let init_cfg = TunnelConfig::new(TunnelRole::Initiator, 0x1122_3344, 0x5566_7788, secret);
    let resp_cfg = TunnelConfig::new(TunnelRole::Responder, 0x5566_7788, 0x1122_3344, secret);
    let mut init = X9WireGuardTunnel::new(init_cfg, now_ms);
    let mut resp = X9WireGuardTunnel::new(resp_cfg, now_ms);
    let hs_init = init
        .start_handshake(now_ms)
        .expect("initiator start_handshake must succeed");
    assert!(hs_init.as_bytes().len() <= TUNNEL_MTU);

    let (hs_resp_opt, _) = resp
        .receive_wire(hs_init.as_bytes(), now_ms)
        .expect("responder must accept valid HandshakeInit");
    let hs_resp = hs_resp_opt.expect("responder must emit HandshakeResp");
    let _ = init
        .receive_wire(hs_resp.as_bytes(), now_ms)
        .expect("initiator must accept valid HandshakeResp");

    // Feed arbitrary untrusted bytes into responder; must never panic.
    let _ = resp.receive_wire(raw, now_ms);

    // Send messages across channels, enforce MTU, AEAD tamper refusal, and replay rejection.
    let channels = TunnelChannel::PRIORITY_ORDER;
    let msg_count = usize::from(c.next_u8() % 4) + 1;
    for _ in 0..msg_count {
        let ch = channels[usize::from(c.next_u8()) % channels.len()];
        let payload = c.next_bytes(256);
        let _ = init.enqueue_message(ch, payload);
    }

    let packets = init
        .drain_packets(8, now_ms)
        .expect("draining connected tunnel packets must succeed");

    for pkt in packets {
        assert!(
            pkt.as_bytes().len() <= TUNNEL_MTU,
            "sealed WireGuard packet exceeded TUNNEL_MTU"
        );

        // Security Invariant A: flipping any bit in header AAD, ciphertext, or AEAD tag
        // must be rejected (and must not poison anti-replay window).
        let mut tampered = pkt.as_bytes().to_vec();
        let flip_idx = usize::from(c.next_u16()) % tampered.len();
        tampered[flip_idx] ^= c.next_u8() | 1;
        let tamper_res = resp.receive_wire(&tampered, now_ms);
        assert!(
            tamper_res.is_err(),
            "tampered WireGuard packet (byte {flip_idx}) must be rejected"
        );

        // Original authentic packet must still be accepted cleanly.
        let accept_res = resp.receive_wire(pkt.as_bytes(), now_ms);
        assert!(
            accept_res.is_ok(),
            "authentic packet must still succeed after tampered packet rejection: {accept_res:?}"
        );

        // Security Invariant B: replaying the exact same authentic packet must fail with ReplayRejected.
        let replay_res = resp.receive_wire(pkt.as_bytes(), now_ms);
        assert_eq!(
            replay_res,
            Err(TunnelError::ReplayRejected(pkt.counter)),
            "replayed WireGuard packet counter {} must be rejected",
            pkt.counter
        );
    }

    // Exercise keepalive and reconnect timer paths.
    now_ms = now_ms.saturating_add(u64::from(c.next_u16()));
    let _ = init.poll_timers(now_ms);
    let _ = resp.poll_timers(now_ms);
}

struct LoopRedirectTransport;

impl FetchTransport for LoopRedirectTransport {
    fn send(&mut self, request: &RawNetworkRequest) -> Result<RawNetworkResponse, String> {
        Ok(RawNetworkResponse {
            status: 302,
            headers: vec![(String::from("Location"), request.url.clone())],
            body: Vec::new(),
        })
    }
}

struct BombTransport {
    compressed_body: Vec<u8>,
}

impl FetchTransport for BombTransport {
    fn send(&mut self, _request: &RawNetworkRequest) -> Result<RawNetworkResponse, String> {
        Ok(RawNetworkResponse {
            status: 200,
            headers: vec![(String::from("Content-Encoding"), String::from("deflate"))],
            body: self.compressed_body.clone(),
        })
    }
}

struct FuzzedMockTransport {
    responses: Vec<RawNetworkResponse>,
    cursor: usize,
}

impl FetchTransport for FuzzedMockTransport {
    fn send(&mut self, _request: &RawNetworkRequest) -> Result<RawNetworkResponse, String> {
        if self.responses.is_empty() {
            return Err(String::from("no mock response"));
        }
        let idx = self.cursor % self.responses.len();
        self.cursor += 1;
        Ok(self.responses[idx].clone())
    }
}

fn fuzz_live_fetch_pipeline(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Security Invariant: Redirect loop cap MUST terminate with TooManyRedirects.
    let mut pipeline = LiveFetchPipeline::new();
    let max_redirs = usize::from(c.next_u8() % 5) + 1;
    let mut loop_req = FetchRequest::get("https://loop.sexos.example/a");
    loop_req.max_redirects = max_redirs;
    let mut loop_transport = LoopRedirectTransport;
    let loop_res = pipeline.fetch(loop_req, 1_700_000_000, &mut loop_transport);
    assert_eq!(
        loop_res,
        Err(FetchError::TooManyRedirects { max: max_redirs }),
        "redirect loop must be capped at max_redirects={max_redirs}"
    );

    // 2. Security Invariant: Decompression bomb MUST be refused with DecompressionBomb.
    let bomb_plain = vec![b'A'; 4096];
    let bomb_deflate = miniz_oxide::deflate::compress_to_vec_zlib(&bomb_plain, 6);
    let mut bomb_pipeline = LiveFetchPipeline::with_config(
        64 * 1024,
        DecoderLimits {
            max_output_bytes: 256,
            max_expansion_ratio: 4,
            ..DecoderLimits::default()
        },
    );
    let mut bomb_transport = BombTransport {
        compressed_body: bomb_deflate,
    };
    let bomb_res = bomb_pipeline.fetch(
        FetchRequest::get("https://bomb.sexos.example/payload"),
        1_700_000_000,
        &mut bomb_transport,
    );
    assert_eq!(
        bomb_res,
        Err(FetchError::DecompressionBomb),
        "decompression bomb exceeding DecoderLimits must be refused"
    );

    // 3. Drive fuzzed requests through LiveFetchPipeline (HSTS, Cache, CORS, Redirects, Encoding, Abort).
    let mut responses = Vec::new();
    let resp_count = usize::from(c.next_u8() % 4) + 1;
    for _ in 0..resp_count {
        let status = match c.next_u8() % 10 {
            0 => 200,
            1 => 204,
            2 => 206,
            3 => 301,
            4 => 302,
            5 => 303,
            6 => 304,
            7 => 307,
            8 => 308,
            _ => 403,
        };
        let mut headers = Vec::new();
        if (300..400).contains(&status) && status != 304 {
            let loc = match c.next_u8() % 3 {
                0 => String::from("https://other.sexos.example/next"),
                1 => String::from("/relative/path"),
                _ => c.next_string(32),
            };
            headers.push((String::from("Location"), loc));
        }
        if c.next_bool() {
            headers.push((
                String::from("Cache-Control"),
                if c.next_bool() {
                    String::from("max-age=60")
                } else {
                    String::from("no-store")
                },
            ));
        }
        if c.next_bool() {
            headers.push((
                String::from("Strict-Transport-Security"),
                String::from("max-age=31536000; includeSubDomains"),
            ));
        }
        if c.next_bool() {
            let acao = if c.next_bool() {
                String::from("*")
            } else {
                String::from("https://caller.sexos.example")
            };
            headers.push((String::from("Access-Control-Allow-Origin"), acao));
            if c.next_bool() {
                headers.push((
                    String::from("Access-Control-Allow-Credentials"),
                    String::from("true"),
                ));
            }
        }
        if c.next_bool() {
            let enc = match c.next_u8() % 4 {
                0 => "gzip",
                1 => "deflate",
                2 => "identity",
                _ => "br",
            };
            headers.push((String::from("Content-Encoding"), String::from(enc)));
        }
        let body = if c.next_bool() {
            c.next_bytes(128).to_vec()
        } else {
            raw[..raw.len().min(64)].to_vec()
        };
        responses.push(RawNetworkResponse {
            status,
            headers,
            body,
        });
    }

    let mut mock_transport = FuzzedMockTransport {
        responses,
        cursor: 0,
    };

    let abort_ctrl = AbortController::new();
    let pre_abort = c.next_u8() % 8 == 0;
    if pre_abort {
        abort_ctrl.abort();
    }

    let method = match c.next_u8() % 4 {
        0 => "GET",
        1 => "POST",
        2 => "PUT",
        _ => "DELETE",
    };
    let url = if c.next_bool() {
        String::from("http://app.sexos.example/resource")
    } else {
        format!("https://app.sexos.example/{}", c.next_string(16))
    };
    let mut req = FetchRequest::with_method(method, &url)
        .header("Authorization", "Bearer secret-token")
        .header("Cookie", "sid=12345")
        .body(c.next_bytes(64).to_vec())
        .redirect_policy(match c.next_u8() % 3 {
            0 => RedirectPolicy::Follow,
            1 => RedirectPolicy::Manual,
            _ => RedirectPolicy::Error,
        })
        .abort_signal(abort_ctrl.signal());

    if c.next_bool() {
        let caller_origin = ParsedUrl::parse("https://caller.sexos.example")
            .expect("static caller origin must parse")
            .origin();
        req = req
            .origin(caller_origin)
            .credentials(match c.next_u8() % 3 {
                0 => CorsCredentialsMode::Omit,
                1 => CorsCredentialsMode::SameOrigin,
                _ => CorsCredentialsMode::Include,
            });
    }
    req.max_redirects = 5;

    let res = bomb_pipeline.fetch(req, 1_700_000_000, &mut mock_transport);
    if pre_abort {
        assert_eq!(res, Err(FetchError::Aborted));
    }
}

fn fuzz_brootlite_theater_handoff(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let mut secret = [0u8; 32];
    for b in &mut secret {
        *b = c.next_u8();
    }
    let mut bridge = TheaterHandoffBridge::new(secret);
    let now_us = 10_000_000u64;

    // 1. Fuzz raw SXTH v1 binary decoder & bridge receiver with arbitrary untrusted bytes.
    let _ = TheaterLaunchPacket::decode(raw);
    let _ = bridge.receive_handoff(raw, now_us);

    // 2. Construct valid SXTH v1 packet, verify CRC-32 tamper detection and Collar token checks.
    let source_kind = match c.next_u8() % 3 {
        0 => StreamSourceKind::DirectUrl,
        1 => StreamSourceKind::SwarmHandle,
        _ => StreamSourceKind::LocalMedia,
    };
    let hdr10 = c.next_bool();
    let audio_channels = match c.next_u8() % 5 {
        0 => AudioChannelLayout::Mono,
        1 => AudioChannelLayout::Stereo20,
        2 => AudioChannelLayout::Surround51,
        3 => AudioChannelLayout::Surround71,
        _ => AudioChannelLayout::SpatialAtmos,
    };
    let mut scope = COLLAR_CAP_THEATER_LAUNCH;
    if source_kind == StreamSourceKind::SwarmHandle {
        scope |= COLLAR_CAP_SWARM_STREAM;
    }
    if hdr10 {
        scope |= COLLAR_CAP_HDR10_OUT;
    }

    let media_id = format!("media-{}", c.next_u16());
    let source = match source_kind {
        StreamSourceKind::DirectUrl => String::from("https://cinema.sexos.example/4k60.m3u8"),
        StreamSourceKind::SwarmHandle => String::from("swarm://abcdef0123456789"),
        StreamSourceKind::LocalMedia => String::from("/media/demo-4k60.mkv"),
    };

    let token = bridge.mint_collar_token(
        "brootlite.collar",
        scope,
        now_us.saturating_add(60_000_000),
        &media_id,
        &source,
    );

    let packet = TheaterLaunchPacket {
        media_id: media_id.clone(),
        source_kind,
        source: source.clone(),
        title: String::from("SexOS Cinema Test"),
        resume_pts_us: u64::from(c.next_u32()),
        duration_us: 7_200_000_000,
        issued_at_us: now_us,
        capabilities: TheaterCapabilities {
            hdr10,
            prefer_4k60: true,
            theater_fullscreen: true,
            pip_allowed: c.next_bool(),
            audio_passthrough: c.next_bool(),
            audio_channels,
            max_fps: 60,
        },
        subtitles: vec![SubtitleTrackRef {
            language: String::from("en"),
            label: String::from("English"),
            format: SubtitleFormatKind::WebVtt,
            offset_ms: 0,
            forced: false,
            uri: String::from("embedded:0"),
        }],
        chapters: vec![ChapterMarker {
            start_pts_us: 0,
            end_pts_us: 600_000_000,
            title: String::from("Opening"),
        }],
        collar_token: token,
    };

    let encoded = bridge
        .prepare_handoff(packet.clone(), now_us)
        .expect("valid SXTH v1 packet must encode");
    let decoded = bridge
        .receive_handoff(&encoded, now_us)
        .expect("valid SXTH v1 packet must decode & verify");
    assert_eq!(decoded, packet);

    // Security Invariant A: flipping any byte in encoded SXTH v1 packet must fail CRC-32 or magic.
    let mut corrupted = encoded.clone();
    let flip_idx = usize::from(c.next_u16()) % corrupted.len();
    corrupted[flip_idx] ^= c.next_u8() | 1;
    let corrupt_res = TheaterLaunchPacket::decode(&corrupted);
    assert!(
        corrupt_res.is_err(),
        "corrupted SXTH v1 packet (byte {flip_idx}) must fail CRC-32/magic check"
    );

    // Security Invariant B: expired Collar token must be rejected.
    let expired_res = bridge.receive_handoff(&encoded, now_us.saturating_add(120_000_000));
    assert!(
        matches!(expired_res, Err(theater_handoff::HandoffError::CollarTokenExpired { .. })),
        "expired Collar token must be rejected"
    );

    // Security Invariant C: wrong Collar secret must fail signature verification.
    let mut wrong_secret = secret;
    wrong_secret[0] ^= 0xFF;
    let wrong_bridge = TheaterHandoffBridge::new(wrong_secret);
    assert_eq!(
        wrong_bridge.receive_handoff(&encoded, now_us),
        Err(theater_handoff::HandoffError::CollarInvalidSignature),
        "Collar token verified against wrong secret must fail signature check"
    );

    // Exercise ResumeBookmarkStore thresholds (<5%, 5..95%, >=95%).
    let dur = u64::from(c.next_u32()).saturating_mul(1_000);
    let pos = u64::from(c.next_u32()).saturating_mul(1_000);
    let _ = bridge.record_playback_progress(&media_id, "Title", pos, dur, now_us);
    let _ = bridge.continue_watching();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_dmabuf_4k60_bridge(&mut cursor, payload),
        1 => fuzz_x9_wireguard_tunnel(&mut cursor, payload),
        2 => fuzz_live_fetch_pipeline(&mut cursor, payload),
        3 => fuzz_brootlite_theater_handoff(&mut cursor, payload),
        _ => {
            fuzz_dmabuf_4k60_bridge(&mut cursor, payload);
            fuzz_x9_wireguard_tunnel(&mut cursor, payload);
            fuzz_live_fetch_pipeline(&mut cursor, payload);
            fuzz_brootlite_theater_handoff(&mut cursor, payload);
        }
    }
});
