// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../apps/tether/src/x9_proto.rs"]
mod x9_proto;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_display.rs"]
mod remote_display;

#[allow(dead_code)]
#[path = "../../apps/tether/src/remote_audio.rs"]
mod remote_audio;

#[allow(dead_code)]
#[path = "../../apps/tether/src/render_offload.rs"]
mod render_offload;

#[allow(dead_code)]
#[path = "../../apps/tether/src/fabric_session.rs"]
mod fabric_session;

use fabric_session::{
    FabricCapabilities, FabricChannel, FabricControlMsg, FabricSessionConfig, OffloadWireMsg,
    X9FabricSession, STREAM_AUDIO, STREAM_CONTROL, STREAM_DISPLAY, STREAM_INPUT,
    STREAM_RENDER_OFFLOAD,
};
use remote_audio::{
    decode_adpcm_frame, encode_adpcm_frame, AdpcmStereoState, JitterBuffer, JitterBufferConfig,
    RtpLiteHeader, RtpLitePacket, AUDIO_FLAG_ADPCM, AUDIO_FLAG_MARKER, AUDIO_FLAG_SILENCE,
    RTP_LITE_HEADER_LEN,
};
use remote_display::{
    bounding_damage_rect, decode_damage_frame, decode_input_event, decode_sxp_damage_frame,
    detect_dirty_tiles, encode_damage_frame, encode_input_event, encode_sxp_damage_frame,
    rle_decode_rgba, rle_encode_rgba, BandwidthGovernor, DamageFrameHeader, RemoteInputEvent,
    TileDamageDetector, TileSize, DAMAGE_HEADER_LEN, DISPLAY_FLAG_DELTA_XOR, DISPLAY_FLAG_KEYFRAME,
    DISPLAY_MAGIC, DISPLAY_VERSION, INPUT_EVENT_HEADER_LEN, MAX_INPUT_TEXT_BYTES,
};
use render_offload::{
    sha256, ChunkDigest, DigestAlgorithm, OffloadScheduler, RenderEngine, RenderJobSpec,
    RENDER_JOB_SPEC_LEN,
};
use x9_proto::{
    decode_frame, encode_frame, CompoundBatch, FrameFlags, FrameHeader, OpCode, OpHeader,
    SxuiHeader, SxuiScene, UiNode, UiNodeKind, FRAME_HEADER_LEN, SXUI_ALLOWED_FLAGS,
    UI_ALLOWED_STYLE_FLAGS, UI_ROOT_PARENT,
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

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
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

fn pick_opcode(b: u8) -> OpCode {
    match b % 12 {
        0 => OpCode::Attach,
        1 => OpCode::Walk,
        2 => OpCode::Mount,
        3 => OpCode::Read,
        4 => OpCode::Write,
        5 => OpCode::StreamSub,
        6 => OpCode::StreamData,
        7 => OpCode::CapGrant,
        8 => OpCode::HashFetch,
        9 => OpCode::HashChunk,
        10 => OpCode::Clunk,
        _ => OpCode::Stat,
    }
}

fn pick_ui_kind(b: u8) -> UiNodeKind {
    match b % 8 {
        0 => UiNodeKind::Container,
        1 => UiNodeKind::Text,
        2 => UiNodeKind::Button,
        3 => UiNodeKind::Image,
        4 => UiNodeKind::Input,
        5 => UiNodeKind::ScrollView,
        6 => UiNodeKind::Divider,
        _ => UiNodeKind::Badge,
    }
}

fn fuzz_x9_proto(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte decoding (must never panic).
    let _ = FrameHeader::decode(raw);
    let _ = decode_frame(raw);
    let _ = OpHeader::decode(raw);
    let _ = CompoundBatch::decode_payload(raw);
    let _ = CompoundBatch::decode_frame(raw);
    let _ = SxuiHeader::decode(raw);
    let _ = UiNode::decode(raw);
    let _ = SxuiScene::decode(raw);

    // 2. Wrap arbitrary payload in a valid-checksum SXP9 frame so decoding reaches
    //    compound-batch and SXUI payload validation.
    let payload = &raw[..raw.len().min(512)];
    let flag_bits = cur.next_u16() & FrameFlags::KNOWN_MASK;
    let flags = FrameFlags(flag_bits);
    let seq = cur.next_u32();
    let stream_id = cur.next_u32();
    let mut wire = vec![0u8; FRAME_HEADER_LEN + payload.len()];
    if let Ok(n) = encode_frame(flags, seq, stream_id, payload, &mut wire) {
        let (hdr, dec_payload, consumed) =
            decode_frame(&wire[..n]).expect("valid encoded SXP9 frame must decode");
        assert_eq!(consumed, n);
        assert_eq!(dec_payload, payload);
        let _ = CompoundBatch::decode_frame(&wire[..n]);
        let _ = SxuiScene::decode_from_sxp_frame(&hdr, dec_payload);
    }

    // 3. Structured CompoundBatch round-trip (Walk + Stat + Read + extra ops).
    let path_len = (cur.next_u8() as usize) % 32;
    let path = cur.next_bytes(path_len);
    if let Ok(mut batch) = CompoundBatch::walk_stat_read(
        cur.next_u32(),
        cur.next_u32(),
        &path,
        cur.next_u64(),
        cur.next_u32(),
    ) {
        let extra = (cur.next_u8() as usize) % 4;
        for _ in 0..extra {
            let body_len = (cur.next_u8() as usize) % 24;
            let body = cur.next_bytes(body_len);
            let _ = batch.push(
                pick_opcode(cur.next_u8()),
                cur.next_u16(),
                cur.next_u32(),
                cur.next_u32(),
                &body,
            );
        }
        if let Ok(plen) = batch.encoded_payload_len() {
            let mut buf = vec![0u8; FRAME_HEADER_LEN + plen];
            if let Ok(written) = batch.encode_frame(seq, stream_id, FrameFlags::EMPTY, &mut buf) {
                let (_hdr, iter, consumed) = CompoundBatch::decode_frame(&buf[..written])
                    .expect("encoded compound frame must decode");
                assert_eq!(consumed, written);
                assert_eq!(iter.count(), batch.len());
            }
        }
    }

    // 4. Structured SXUI scene-graph round-trip.
    let sxui_flags = cur.next_u16() & SXUI_ALLOWED_FLAGS;
    if let Ok(mut scene) = SxuiScene::new(sxui_flags) {
        let node_count = 1 + ((cur.next_u8() as usize) % 6);
        for idx in 0..node_count {
            let label = cur.next_ascii(16);
            let (text_offset, text_len) = scene.intern_text(&label).unwrap_or((0, 0));
            let node_id = (idx as u32) + 1;
            let parent_id = if idx == 0 {
                UI_ROOT_PARENT
            } else {
                1 + ((cur.next_u8() as u32) % (idx as u32))
            };
            let node = UiNode {
                node_id,
                parent_id,
                kind: pick_ui_kind(cur.next_u8()),
                style_flags: cur.next_u16() & UI_ALLOWED_STYLE_FLAGS,
                x: cur.next_u16() as i16,
                y: cur.next_u16() as i16,
                width: cur.next_u16(),
                height: cur.next_u16(),
                color_rgba: cur.next_u32(),
                text_offset,
                text_len,
                action_tag: cur.next_u16(),
            };
            let _ = scene.push_node(node);
        }
        let mut out = vec![0u8; 2048];
        if let Ok(n) = scene.encode(&mut out) {
            let decoded = SxuiScene::decode(&out[..n]).expect("valid SXUI scene must decode");
            assert_eq!(decoded, scene);
            for node in &decoded.nodes {
                let _ = decoded.node_text(node);
            }
        }
    }
}

fn fuzz_remote_display(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte decoding (must never panic).
    let _ = DamageFrameHeader::decode(raw);
    let _ = decode_input_event(raw);
    let mut rle_out = Vec::new();
    let expected_px = 1 + ((cur.next_u16() as usize) % 256);
    let _ = rle_decode_rgba(raw, expected_px, &mut rle_out);

    let (w, h): (u16, u16) = if cur.next_bool() { (16, 16) } else { (32, 16) };
    let fb_len = (w as usize) * (h as usize) * 4;
    let mut target_fb = vec![0u8; fb_len];
    let _ = decode_damage_frame(raw, &mut target_fb, w, h);
    let _ = decode_sxp_damage_frame(raw, &mut target_fb, w, h);

    // 2. Forge valid SXRD header with arbitrary tile records to reach RLE/tile decode.
    let tile_size = if cur.next_bool() {
        TileSize::Tile16
    } else {
        TileSize::Tile32
    };
    let forged_hdr = DamageFrameHeader {
        magic: DISPLAY_MAGIC,
        version: DISPLAY_VERSION,
        flags: if cur.next_bool() {
            DISPLAY_FLAG_KEYFRAME
        } else {
            DISPLAY_FLAG_DELTA_XOR
        },
        tile_size,
        frame_width: w,
        frame_height: h,
        frame_seq: cur.next_u32(),
        tile_count: (cur.next_u8() as u16) % 4,
        quality_level: cur.next_u8() % 101,
        reserved: 0,
    };
    let tail = &raw[..raw.len().min(512)];
    let mut forged = vec![0u8; DAMAGE_HEADER_LEN + tail.len()];
    if forged_hdr.encode(&mut forged[..DAMAGE_HEADER_LEN]).is_ok() {
        forged[DAMAGE_HEADER_LEN..].copy_from_slice(tail);
        let _ = decode_damage_frame(&forged, &mut target_fb, w, h);
    }

    // 3. Structured RLE + TileDamageDetector keyframe -> delta-XOR round-trip.
    let mut frame0 = vec![0u8; fb_len];
    for (i, b) in frame0.iter_mut().enumerate() {
        *b = raw[i % raw.len()];
    }
    let mut rle_enc = Vec::new();
    if rle_encode_rgba(&frame0[..64], &mut rle_enc).is_ok() {
        let mut rle_dec = Vec::new();
        rle_decode_rgba(&rle_enc, 16, &mut rle_dec).expect("valid RLE must decode");
        assert_eq!(rle_dec, &frame0[..64]);
    }

    if let Ok(mut detector) = TileDamageDetector::new(w, h, tile_size) {
        let q0 = if cur.next_bool() { 100 } else { cur.next_u8() % 101 };
        if let Ok(kf_wire) = detector.encode_next_frame(&frame0, 1, q0) {
            let mut rx_fb = vec![0u8; fb_len];
            let dec = decode_damage_frame(&kf_wire, &mut rx_fb, w, h)
                .expect("encoded keyframe must decode");
            assert!(dec.keyframe);
            if q0 >= 90 {
                assert_eq!(rx_fb, frame0);
            }

            // Mutate a region and send delta-XOR frame wrapped in SXP9.
            let mut frame1 = frame0.clone();
            let start = (cur.next_u16() as usize) % fb_len;
            let span = (cur.next_u8() as usize) % 64;
            for idx in start..(start + span).min(fb_len) {
                frame1[idx] ^= cur.next_u8();
            }
            if let Ok(tiles) = detect_dirty_tiles(Some(&frame0), &frame1, w, h, tile_size) {
                let _ = bounding_damage_rect(&tiles);
            }
            if let Ok(df_wire) = encode_damage_frame(Some(&rx_fb), &frame1, w, h, tile_size, 2, 95)
            {
                if let Ok(sxp_wire) = encode_sxp_damage_frame(2, STREAM_DISPLAY, &df_wire) {
                    let (_hdr, df_dec, consumed) =
                        decode_sxp_damage_frame(&sxp_wire, &mut rx_fb, w, h)
                            .expect("encoded SXP9 damage frame must decode");
                    assert_eq!(consumed, sxp_wire.len());
                    assert!(!df_dec.keyframe);
                    assert_eq!(rx_fb, frame1);
                }
            }
        }
    }

    // 4. BandwidthGovernor stress.
    let mut gov = BandwidthGovernor::new(100_000 + (cur.next_u32() % 10_000_000), cur.next_u8());
    let steps = 1 + ((cur.next_u8() as usize) % 12);
    for _ in 0..steps {
        let _ = gov.on_frame_ack(
            cur.next_u16() as usize,
            cur.next_u32() % 200_000,
            cur.next_u16() % 1000,
        );
    }

    // 5. RemoteInputEvent round-trip across all 6 event kinds.
    let event = match cur.next_u8() % 6 {
        0 => RemoteInputEvent::PointerMove {
            timestamp_us: cur.next_u64(),
            x: cur.next_u16() as i16 as i32,
            y: cur.next_u16() as i16 as i32,
            buttons_mask: cur.next_u8(),
        },
        1 => RemoteInputEvent::PointerButton {
            timestamp_us: cur.next_u64(),
            x: cur.next_u16() as i16 as i32,
            y: cur.next_u16() as i16 as i32,
            button: cur.next_u8(),
            pressed: cur.next_bool(),
        },
        2 => RemoteInputEvent::PointerScroll {
            timestamp_us: cur.next_u64(),
            dx: cur.next_u16() as i16,
            dy: cur.next_u16() as i16,
        },
        3 => RemoteInputEvent::KeyDown {
            timestamp_us: cur.next_u64(),
            keycode: cur.next_u32(),
            modifiers: cur.next_u16(),
            repeat: cur.next_bool(),
        },
        4 => RemoteInputEvent::KeyUp {
            timestamp_us: cur.next_u64(),
            keycode: cur.next_u32(),
            modifiers: cur.next_u16(),
        },
        _ => RemoteInputEvent::TextUtf8 {
            timestamp_us: cur.next_u64(),
            text: cur.next_ascii(32),
        },
    };
    let mut in_buf = [0u8; INPUT_EVENT_HEADER_LEN + MAX_INPUT_TEXT_BYTES];
    if let Ok(n) = encode_input_event(&event, &mut in_buf) {
        let (dec_ev, consumed) =
            decode_input_event(&in_buf[..n]).expect("valid encoded input event must decode");
        assert_eq!(consumed, n);
        assert_eq!(dec_ev, event);
    }
}

fn fuzz_remote_audio(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte decoding (must never panic).
    let _ = decode_adpcm_frame(raw);
    let _ = RtpLitePacket::decode(raw);

    // 2. Wrap arbitrary bytes inside a checksum-valid RtpLitePacket to reach payload decode.
    let payload = raw[..raw.len().min(256)].to_vec();
    let flags = match cur.next_u8() % 4 {
        0 => AUDIO_FLAG_ADPCM,
        1 => AUDIO_FLAG_SILENCE,
        2 => AUDIO_FLAG_ADPCM | AUDIO_FLAG_MARKER,
        _ => AUDIO_FLAG_SILENCE | AUDIO_FLAG_MARKER,
    };
    let mut hdr = RtpLiteHeader::new(flags, cur.next_u16(), 48_000, cur.next_u32(), payload.len() as u16);
    hdr.checksum16 = hdr.compute_checksum16(&payload);
    let forged_pkt = RtpLitePacket {
        header: hdr,
        payload,
    };
    let mut wire = vec![0u8; RTP_LITE_HEADER_LEN + forged_pkt.payload.len()];
    if let Ok(n) = forged_pkt.encode(&mut wire) {
        let (dec_pkt, consumed) =
            RtpLitePacket::decode(&wire[..n]).expect("valid RTP-lite packet must decode");
        assert_eq!(consumed, n);
        assert_eq!(dec_pkt, forged_pkt);
        let _ = decode_adpcm_frame(&dec_pkt.payload);
    }

    // 3. Structured IMA-ADPCM 4:1 stereo round-trip.
    let pairs = 1 + ((cur.next_u8() as usize) % 64);
    let mut pcm = Vec::with_capacity(pairs * 2);
    for _ in 0..(pairs * 2) {
        pcm.push(cur.next_u16() as i16);
    }
    let mut enc_state = AdpcmStereoState::new();
    let encoded = encode_adpcm_frame(&pcm, &mut enc_state).expect("valid PCM must encode");
    let (decoded, dec_state) =
        decode_adpcm_frame(&encoded).expect("valid ADPCM frame must decode");
    assert_eq!(decoded.len(), pcm.len());
    assert_eq!(dec_state, enc_state);

    // 4. Adaptive JitterBuffer + PLC fade/repeat stress.
    let cfg = JitterBufferConfig {
        min_depth: 1 + ((cur.next_u8() as usize) % 3),
        max_depth: 4 + ((cur.next_u8() as usize) % 8),
        initial_depth: 1 + ((cur.next_u8() as usize) % 4),
        frame_samples_per_ch: 16,
        nominal_interval_us: 10_000,
    };
    let mut jb = JitterBuffer::new(cfg);
    let mut arrival_us = cur.next_u32() as u64;
    let base_seq = cur.next_u16();
    let mut st = AdpcmStereoState::new();
    let small_pcm = [1200i16; 32];

    let ops = 1 + ((cur.next_u8() as usize) % 24);
    for _ in 0..ops {
        if cur.next_bool() {
            let seq = base_seq.wrapping_add((cur.next_u8() as u16) % 16);
            arrival_us = arrival_us.saturating_add((cur.next_u16() as u64) % 40_000);
            let pkt = if cur.next_u8() % 4 == 0 {
                RtpLitePacket {
                    header: RtpLiteHeader::new(AUDIO_FLAG_SILENCE, seq, 48_000, seq as u32 * 16, 0),
                    payload: Vec::new(),
                }
            } else {
                let adpcm = encode_adpcm_frame(&small_pcm, &mut st).unwrap();
                RtpLitePacket::new_adpcm(seq, 48_000, seq as u32 * 16, adpcm).unwrap()
            };
            let _ = jb.push_packet(pkt, arrival_us);
        } else {
            let _ = jb.pop_audio();
        }
    }
    let _ = (jb.queued_packets(), jb.stats());
}

fn fuzz_render_offload(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte decoding (must never panic).
    let _ = RenderJobSpec::decode(raw);
    let _ = RenderJobSpec::decode_sxp_frame(raw);
    let _ = OffloadWireMsg::decode(raw);

    let digest = ChunkDigest::compute(raw);
    assert!(digest.verify(raw, DigestAlgorithm::Fnv1a64));
    assert!(digest.verify(raw, DigestAlgorithm::Sha256));
    assert!(digest.verify(raw, DigestAlgorithm::Both));

    // 2. Structured RenderJobSpec round-trip + OffloadScheduler state machine.
    let engine = if cur.next_bool() {
        RenderEngine::Splicy
    } else {
        RenderEngine::Polyamour
    };
    let algo = match cur.next_u8() % 3 {
        0 => DigestAlgorithm::Fnv1a64,
        1 => DigestAlgorithm::Sha256,
        _ => DigestAlgorithm::Both,
    };
    let spec = RenderJobSpec {
        job_id: cur.next_u64(),
        engine,
        digest_algo: algo,
        scene_hash: sha256(&raw[..raw.len().min(64)]),
        width: 1 + (cur.next_u16() % 3840),
        height: 1 + (cur.next_u16() % 2160),
        total_chunks: 1 + ((cur.next_u8() as u32) % 12),
        frame_start: cur.next_u32(),
        frame_count: 1 + ((cur.next_u8() as u32) % 120),
        chunk_timeout_ms: 100 + ((cur.next_u16() as u64) % 5000),
        max_retries: 1 + (cur.next_u8() % 4),
    };
    let mut spec_buf = [0u8; RENDER_JOB_SPEC_LEN];
    if let Ok(n) = spec.encode(&mut spec_buf) {
        let dec = RenderJobSpec::decode(&spec_buf[..n]).expect("valid RenderJobSpec must decode");
        assert_eq!(dec, spec);
    }
    if let Ok(sxp_wire) = spec.encode_sxp_frame(cur.next_u32(), STREAM_RENDER_OFFLOAD) {
        let (_hdr, dec, consumed) = RenderJobSpec::decode_sxp_frame(&sxp_wire)
            .expect("valid SXP9 RenderJobSpec must decode");
        assert_eq!(consumed, sxp_wire.len());
        assert_eq!(dec, spec);
    }

    let mut sched = OffloadScheduler::new();
    let mut now_ms = cur.next_u32() as u64;
    let worker_count = 1 + ((cur.next_u8() as u32) % 4);
    for w in 1..=worker_count {
        let _ = sched.register_worker(w, "worker", 1 + (cur.next_u8() as u16 % 3), now_ms);
    }
    let _ = sched.submit_job(spec);

    let ops = 1 + ((cur.next_u8() as usize) % 32);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 4000);
        let wid = 1 + ((cur.next_u8() as u32) % (worker_count + 1));
        match cur.next_u8() % 5 {
            0 => {
                let _ = sched.dispatch_next(wid, now_ms);
            }
            1 => {
                let _ = sched.heartbeat(wid, now_ms);
            }
            2 => {
                let _ = sched.reap_stale_workers(now_ms, 1000 + (cur.next_u16() as u64 % 3000));
            }
            3 => {
                let cidx = (cur.next_u8() as u32) % (spec.total_chunks + 2);
                let payload_len = (cur.next_u8() as usize) % 32;
                let payload = cur.next_bytes(payload_len);
                let mut d = ChunkDigest::compute(&payload);
                if cur.next_bool() {
                    d.fnv1a64 ^= 1;
                    d.sha256[0] ^= 1;
                }
                let _ = sched.complete_chunk(wid, spec.job_id, cidx, &payload, d, now_ms);
            }
            _ => {
                let _ = sched.job_progress(spec.job_id);
                let _ = sched.worker_info(wid);
            }
        }
    }
}

fn fuzz_fabric_session(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte control & offload decode.
    let _ = FabricControlMsg::decode(raw);
    let _ = OffloadWireMsg::decode(raw);

    // 2. Establish a pair of X9FabricSession instances (small 16x16 display for speed).
    let session_id = cur.next_u64();
    let mut cfg = FabricSessionConfig::new(session_id, 16, 16);
    cfg.jitter_cfg.frame_samples_per_ch = 16;
    cfg.jitter_cfg.min_depth = 1;
    cfg.jitter_cfg.initial_depth = 2;
    cfg.jitter_cfg.max_depth = 6;
    cfg.max_replay_frames = 16;
    cfg.max_queue_per_channel = 16;

    let mut client = match X9FabricSession::new(cfg) {
        Ok(s) => s,
        Err(_) => return,
    };
    let mut server = match X9FabricSession::new(cfg) {
        Ok(s) => s,
        Err(_) => return,
    };

    let mut now_ms = 1_000u64;
    client.initiate_handshake(now_ms);
    if let Some(hello) = client.poll_tx_frame() {
        let _ = server.receive_sxp_frame(&hello, now_ms);
    }
    if let Some(ack) = server.poll_tx_frame() {
        let _ = client.receive_sxp_frame(&ack, now_ms);
    }

    // 3. Feed raw bytes and forged valid-checksum SXP9 frames across all stream IDs.
    let _ = server.receive_sxp_frame(raw, now_ms);
    let payload = &raw[..raw.len().min(256)];
    for &stream_id in &[
        STREAM_CONTROL,
        STREAM_INPUT,
        STREAM_AUDIO,
        STREAM_DISPLAY,
        STREAM_RENDER_OFFLOAD,
        99,
    ] {
        let mut wire = vec![0u8; FRAME_HEADER_LEN + payload.len()];
        if let Ok(n) = encode_frame(
            FrameFlags::EMPTY,
            cur.next_u32(),
            stream_id,
            payload,
            &mut wire,
        ) {
            let _ = server.receive_sxp_frame(&wire[..n], now_ms);
        }
    }

    // 4. Exercise strict 4-tier priority multiplexing, congestion throttling, and reconnect.
    let _ = server.register_offload_worker(1, "node-a", 2, now_ms);
    let fb_len = 16 * 16 * 4;
    let mut fb = vec![0u8; fb_len];
    for (i, b) in fb.iter_mut().enumerate() {
        *b = raw[i % raw.len()];
    }
    let pcm = [400i16; 32];

    let steps = 1 + ((cur.next_u8() as usize) % 20);
    for _ in 0..steps {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 8_000);
        match cur.next_u8() % 9 {
            0 => {
                let _ = client.send_input(&RemoteInputEvent::PointerMove {
                    timestamp_us: now_ms * 1000,
                    x: cur.next_u8() as i32,
                    y: cur.next_u8() as i32,
                    buttons_mask: cur.next_u8(),
                });
            }
            1 => {
                let _ = client.send_audio_pcm(&pcm, now_ms as u32);
            }
            2 => {
                let _ = client.send_display_framebuffer(&fb);
            }
            3 => {
                let _ = client.send_offload_msg(&OffloadWireMsg::WorkerHeartbeat {
                    worker_id: 1,
                    timestamp_ms: now_ms,
                });
            }
            4 => {
                if let Some(frame) = client.poll_tx_frame() {
                    let _ = server.receive_sxp_frame(&frame, now_ms);
                }
                if let Some(frame) = server.poll_tx_frame() {
                    let _ = client.receive_sxp_frame(&frame, now_ms);
                }
            }
            5 => {
                let _ = client.on_congestion_feedback(
                    cur.next_u32() % 120_000,
                    cur.next_u16() % 200,
                    cur.next_u16() as usize,
                );
                let _ = client.send_congestion_report(
                    cur.next_u32() % 120_000,
                    cur.next_u16() % 200,
                    cur.next_u16() as u32,
                );
            }
            6 => {
                let _ = client.tick(now_ms);
                let _ = server.tick(now_ms);
            }
            7 => {
                client.begin_reconnect(now_ms);
            }
            _ => {
                let _ = server.pop_audio_playout();
                let _ = (
                    client.state(),
                    client.negotiated_caps(),
                    client.is_offload_paused(),
                    client.pending_tx_count(FabricChannel::Input),
                    client.unacked_tx_count(),
                    client.stats(),
                    server.stats(),
                );
            }
        }
    }
    let _ = FabricCapabilities::ALL.supports_channel(FabricChannel::Audio);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 6 {
        0 => fuzz_x9_proto(data, &mut cur),
        1 => fuzz_remote_display(data, &mut cur),
        2 => fuzz_remote_audio(data, &mut cur),
        3 => fuzz_render_offload(data, &mut cur),
        4 => fuzz_fabric_session(data, &mut cur),
        _ => {
            fuzz_x9_proto(data, &mut cur);
            fuzz_remote_display(data, &mut cur);
            fuzz_remote_audio(data, &mut cur);
            fuzz_render_offload(data, &mut cur);
            fuzz_fabric_session(data, &mut cur);
        }
    }
});
