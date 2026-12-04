// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_codecs::h264_vp9_nal::{
    is_type_supported, parse_avcc_record, parse_h264_pps, parse_h264_pps_rbsp, parse_h264_sps,
    parse_h264_sps_rbsp, parse_rfc6381_codec, parse_vp9_frame_header, parse_vp9_superframe,
    split_annexb_nals, split_avcc_nals, strip_emulation_prevention, BitReader, CodecQuery,
    NalUnit,
};
use sex_codecs::video_4k60_eme::{
    aes128_ctr_apply, build_pssh_v1_box, cenc_ctr_apply_subsamples, decode_base64url,
    encode_base64url, parse_clearkey_license, parse_pssh_box, AbrLadder, AvSyncClock,
    BufferHandle, CencSubsample, ColorPrimaries, Hdr10Metadata, HybridAbrController,
    MediaKeySessionType, MediaKeySystemAccess, PixelPlaneLayout, PlaneDescriptor,
    QupidSxchDescriptor, RefreshRate, ZeroCopyVideoFrame,
};
use sex_web::webrtc_realtime::{
    ChannelReliability, DataChannel, IceAddress, IceAgent, IceCandidate, IceCandidateType,
    IceRole, RembController, RtcpFeedback, RtpPacket, SrtpError, SrtpReplayWindow, SrtpSession,
    StunError, StunMessage, Vp8FrameReassembler, Vp8RtpPacketizer,
};
use sex_webaudio::voice_aec_jitter::{
    frame_rms, frame_zcr, sanitize_sample, AdaptiveJitterBuffer, AudioPacket, JitterBufferConfig,
    NlmsAecConfig, NlmsEchoCanceller, NoiseSuppressor, NoiseSuppressorConfig, VadConfig,
    VoiceActivityDetector,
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
        let mut buf = [0u8; 8];
        for b in &mut buf {
            *b = self.next_u8();
        }
        u64::from_le_bytes(buf)
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (want).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_video_4k60_eme(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. EME PSSH / Base64url / ClearKey JSON license / CENC AES-128-CTR.
    let _ = parse_pssh_box(raw);
    let _ = parse_clearkey_license(raw);
    let b64_str = c.next_string(96);
    if let Ok(decoded) = decode_base64url(&b64_str) {
        let re_encoded = encode_base64url(&decoded);
        assert_eq!(decode_base64url(&re_encoded).ok().as_deref(), Some(decoded.as_slice()));
    }

    // Round-trip ClearKey PSSH + CENC AES-CTR involution invariant.
    let mut key = [0u8; 16];
    let mut kid = [0u8; 16];
    let mut iv = [0u8; 16];
    for i in 0..16 {
        key[i] = c.next_u8();
        kid[i] = c.next_u8();
        iv[i] = c.next_u8();
    }
    let pssh_bytes = build_pssh_v1_box([0x10u8; 16], &[kid], b"fuzz");
    let parsed_pssh = parse_pssh_box(&pssh_bytes).expect("built PSSH v1 box must parse");
    assert_eq!(parsed_pssh.key_ids, vec![kid]);

    let mut sample = c.next_bytes(128).to_vec();
    let original = sample.clone();
    aes128_ctr_apply(&key, iv, &mut sample);
    aes128_ctr_apply(&key, iv, &mut sample);
    assert_eq!(sample, original, "AES-128-CTR must be an exact involution");

    let subsamples = [CencSubsample {
        clear_bytes: u32::from(c.next_u8() % 16),
        encrypted_bytes: u32::from(c.next_u8() % 64),
    }];
    let _ = cenc_ctr_apply_subsamples(&key, &iv, &subsamples, &mut sample);

    if let Ok(access) = MediaKeySystemAccess::request(
        "org.w3.clearkey",
        &["cenc", "keyids"],
        &["av01.0.08M.10", "avc1.640028"],
    ) {
        let mut mk = access.create_media_keys();
        let mut sess = mk.create_session(MediaKeySessionType::Temporary);
        let _ = sess.generate_request("cenc", raw);
        let _ = sess.generate_request("keyids", raw);
        let _ = sess.generate_request("cenc", &pssh_bytes);
        let _ = sess.update(raw);
        let lic = format!(
            "{{\"keys\":[{{\"kty\":\"oct\",\"kid\":\"{}\",\"k\":\"{}\"}}],\"type\":\"temporary\"}}",
            encode_base64url(&kid),
            encode_base64url(&key)
        );
        if sess.update(lic.as_bytes()).is_ok() {
            let _ = mk.attach_session_keys(&sess);
            let mut buf = original.clone();
            let _ = sess.decrypt_cenc_sample(&kid, &iv[..8], &[], &mut buf);
        }
        sess.close();
    }

    // 2. AvSyncClock & HybridAbrController.
    let rr = match c.next_u8() % 3 {
        0 => RefreshRate::Hz60,
        1 => RefreshRate::Hz120,
        _ => RefreshRate::Hz240,
    };
    if let Ok(mut clock) = AvSyncClock::new(rr) {
        let _ = clock.set_playback_rate(f64::from(c.next_u8() % 4 + 1) * 0.5, 1_000_000);
        clock.update_audio_clock(i64::from(c.next_u32()), i64::from(c.next_u32()));
        let _ = clock.pace_frame_detailed(
            i64::from(c.next_u32()),
            i64::from(c.next_u32()),
            i64::from(c.next_u32()),
        );
    }
    let _ = AvSyncClock::from_hz(u32::from(c.next_u16()));

    let mut abr = HybridAbrController::new(AbrLadder::default_4k60_hdr10());
    for _ in 0..4 {
        abr.record_download_sample(u64::from(c.next_u32()), u64::from(c.next_u16()));
        let _ = abr.select_rung(f64::from(c.next_u8()) * 0.25);
    }

    // 3. ZeroCopyVideoFrame & QupidSxchDescriptor wire decoding.
    let _ = QupidSxchDescriptor::decode_bytes(raw);
    let y_plane = PlaneDescriptor {
        offset_bytes: 0,
        stride_bytes: 1920,
        height_lines: 1080,
    };
    let uv_plane = PlaneDescriptor {
        offset_bytes: 1920 * 1080,
        stride_bytes: 1920,
        height_lines: 540,
    };
    let pts = c.next_u64() as i64;
    if let Ok(frame) = ZeroCopyVideoFrame::new(
        1920,
        1080,
        pts,
        pts,
        16_667,
        PixelPlaneLayout::Nv12,
        ColorPrimaries::Bt709,
        Some(Hdr10Metadata::standard_1000_nit()),
        BufferHandle::SharedMemory {
            region_id: 1,
            total_bytes: 1920 * 1080 * 3 / 2,
        },
        &[y_plane, uv_plane],
    ) {
        let desc = frame.to_qupid_sxch_descriptor();
        let wire = desc.encode_bytes();
        let decoded = QupidSxchDescriptor::decode_bytes(&wire)
            .expect("QupidSxchDescriptor encode/decode round-trip must succeed");
        assert_eq!(decoded, desc);
    }
}

fn fuzz_h264_vp9_nal(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // Zero-panic truncated & arbitrary parsing across Annex-B, AVCC, SPS, PPS, VP9, RFC 6381.
    let mut br = BitReader::new(raw);
    let _ = br.read_bit();
    let _ = br.read_bits(c.next_u8() % 33);
    let _ = br.read_ue();
    let _ = br.read_se();

    let _ = strip_emulation_prevention(raw);
    let _ = NalUnit::parse(raw);

    if let Ok(nals) = split_annexb_nals(raw) {
        for nal in nals.iter().take(8) {
            let _ = nal.rbsp_payload();
            let _ = parse_h264_sps(nal.ebsp_payload());
            let _ = parse_h264_pps(nal.ebsp_payload());
        }
    }

    for len_size in [0u8, 1, 2, 3, 4, 5] {
        let _ = split_avcc_nals(raw, len_size);
    }

    // Explicitly exercise truncated prefixes to guarantee zero-panic bounds handling.
    let prefix_lens = [0usize, 1, 2, 3, 4, 5, 7, 8, 12, 16, raw.len()];
    for &plen in &prefix_lens {
        let slice = &raw[..plen.min(raw.len())];
        let _ = split_annexb_nals(slice);
        let _ = split_avcc_nals(slice, 4);
        let _ = parse_h264_sps(slice);
        let _ = parse_h264_sps_rbsp(slice);
        let _ = parse_h264_pps(slice);
        let _ = parse_h264_pps_rbsp(slice);
        let _ = parse_avcc_record(slice);
        let _ = parse_vp9_frame_header(slice);
        let _ = parse_vp9_superframe(slice);
    }

    let text = String::from_utf8_lossy(&raw[..raw.len().min(256)]);
    let _ = CodecQuery::parse(&text);
    let _ = is_type_supported(&text);
    let _ = parse_rfc6381_codec(&text);
    let q = c.next_string(96);
    if let Some(parsed) = CodecQuery::parse(&q) {
        let _ = parsed.evaluate();
    }
    let _ = is_type_supported(&q);
    let _ = parse_rfc6381_codec(&q);
}

fn fuzz_webrtc_realtime(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. STUN decoding & CRC-32 fingerprint verification invariant.
    let _ = StunMessage::decode(raw, false);
    let _ = StunMessage::decode(raw, true);

    let mut tx_id = [0u8; 12];
    for b in &mut tx_id {
        *b = c.next_u8();
    }
    let stun_req = StunMessage::binding_request(tx_id);
    let mut encoded_stun = stun_req.encode_with_fingerprint();
    let decoded_stun = StunMessage::decode(&encoded_stun, true)
        .expect("STUN message encoded with CRC-32 fingerprint must decode");
    assert_eq!(decoded_stun.transaction_id, tx_id);
    // Flip a bit in the fingerprint trailer and verify FingerprintMismatch.
    if let Some(last) = encoded_stun.last_mut() {
        *last ^= 0x01;
    }
    assert_eq!(
        StunMessage::decode(&encoded_stun, true),
        Err(StunError::FingerprintMismatch),
        "corrupted STUN CRC-32 fingerprint must be rejected"
    );

    // 2. ICE agent & RTP/RTCP/VP8 packetizer/reassembler.
    let mut ice = IceAgent::new(IceRole::Controlling, 42, "ufragL", "ufragR");
    let local_addr = IceAddress::v4(192, 168, 1, 10, 5000);
    let remote_addr = IceAddress::v4(198, 51, 100, 20, 6000);
    ice.add_local_candidate(IceCandidate::new("l1", 1, IceCandidateType::Host, local_addr, 0));
    ice.add_remote_candidate(IceCandidate::new("r1", 1, IceCandidateType::Srflx, remote_addr, 0));
    ice.form_checklist();
    let _ = ice.start_next_check(tx_id, 100, false);
    let _ = ice.handle_stun_response(raw);
    let _ = ice.handle_incoming_check(raw, remote_addr);

    let _ = RtpPacket::decode(raw);
    let _ = RtcpFeedback::decode(raw);

    let mut packetizer = Vp8RtpPacketizer::new(0x1234_5678, 96, 1200, c.next_u16());
    let frame_bytes = c.next_bytes(256);
    if !frame_bytes.is_empty() {
        let pkts = packetizer.packetize_frame(frame_bytes, c.next_u32(), c.next_bool());
        let mut reasm = Vp8FrameReassembler::new(1, 0x1234_5678);
        for p in &pkts {
            let _ = reasm.push_packet(p);
        }
        let _ = reasm.generate_nack();
        let _ = reasm.generate_pli_if_needed(3);
    }

    let mut remb = RembController::new(100_000, 10_000_000, 1_500_000);
    let _ = remb.on_feedback(c.next_u8(), Some(u64::from(c.next_u32())));
    let fb = remb.build_remb(1, vec![0x1234_5678]);
    let fb_wire = fb.encode();
    let _ = RtcpFeedback::decode(&fb_wire);

    let mut dc = DataChannel::new("chat", ChannelReliability::ReliableOrdered, true);
    let _ = dc.send(c.next_bytes(64).to_vec(), 100);
    let _ = dc.poll_retransmits(500, 200);

    // 3. SRTP session unprotect & 64-bit sliding anti-replay window invariant.
    let mut mkey = [0u8; 16];
    let mut msalt = [0u8; 14];
    for b in &mut mkey {
        *b = c.next_u8();
    }
    for b in &mut msalt {
        *b = c.next_u8();
    }
    let mut tx_srtp = SrtpSession::new(&mkey, &msalt);
    let mut rx_srtp = SrtpSession::new(&mkey, &msalt);
    let _ = rx_srtp.unprotect(raw);

    let pkt = RtpPacket::new(96, 10, 90_000, 0xCAFE_BABE, true, c.next_bytes(64).to_vec());
    let protected = tx_srtp.protect(&pkt);
    let (unprotected, idx) = rx_srtp
        .unprotect(&protected)
        .expect("freshly protected SRTP packet must unprotect");
    assert_eq!(unprotected.payload, pkt.payload);
    assert_eq!(idx, 10);
    assert_eq!(
        rx_srtp.unprotect(&protected),
        Err(SrtpError::ReplayDuplicate),
        "replayed SRTP packet must be rejected with ReplayDuplicate"
    );

    let mut win = SrtpReplayWindow::new();
    assert_eq!(win.check(100), Ok(()));
    win.accept(100);
    assert_eq!(win.check(100), Err(SrtpError::ReplayDuplicate));
    assert_eq!(win.check(35), Err(SrtpError::ReplayTooOld));
    assert_eq!(win.check(37), Ok(()));
}

fn fuzz_voice_aec_jitter(c: &mut ByteCursor<'_>) {
    // 1. AdaptiveJitterBuffer with fuzzed + adversarial NaN/Inf PCM samples.
    let frame_samples = 64usize;
    let mut jb = AdaptiveJitterBuffer::new(JitterBufferConfig {
        sample_rate: 48_000,
        frame_samples,
        min_delay_ms: 20.0,
        max_delay_ms: 200.0,
        jitter_multiplier: 4.0,
        max_plc_frames: 4,
        max_packets: 16,
    });

    let pkt_count = usize::from(c.next_u8() % 6) + 2;
    let base_seq = c.next_u16();
    for i in 0..pkt_count {
        let mut samples = Vec::with_capacity(frame_samples);
        for j in 0..frame_samples {
            let s = match (i + j) % 17 {
                0 => f32::NAN,
                1 => f32::INFINITY,
                2 => f32::NEG_INFINITY,
                _ => c.next_f32_raw(),
            };
            samples.push(s);
        }
        let seq = base_seq.wrapping_add(u16::from(c.next_u8() % 8));
        let _ = jb.push(AudioPacket {
            seq,
            timestamp: u32::from(seq) * frame_samples as u32,
            arrival_ms: f64::from(i as u32) * 20.0 + f64::from(c.next_u8() % 15),
            samples,
        });
    }
    for _ in 0..(pkt_count + 3) {
        let frame = jb.pop_frame();
        for &s in frame.samples() {
            assert!(
                s.is_finite(),
                "AdaptiveJitterBuffer produced non-finite sample: {}",
                s
            );
        }
    }

    // 2. NlmsEchoCanceller NaN-free invariant.
    let mut far_end = vec![0.0_f32; frame_samples];
    let mut mic = vec![0.0_f32; frame_samples];
    let mut aec_out = vec![0.0_f32; frame_samples];
    for i in 0..frame_samples {
        far_end[i] = match i % 13 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            _ => c.next_f32_raw(),
        };
        mic[i] = match i % 11 {
            0 => f32::NEG_INFINITY,
            1 => f32::NAN,
            _ => c.next_f32_raw(),
        };
    }
    let mut aec = NlmsEchoCanceller::with_config(NlmsAecConfig {
        filter_len: 32,
        ..NlmsAecConfig::default()
    });
    aec.process_frame(&far_end, &mic, &mut aec_out);
    for &s in &aec_out {
        assert!(s.is_finite(), "NlmsEchoCanceller produced non-finite sample: {}", s);
    }
    assert!(aec.erle_db().is_finite(), "AEC erle_db must be finite");

    // 3. VAD + NoiseSuppressor NaN-free invariant.
    let _ = sanitize_sample(f32::NAN);
    let _ = frame_rms(&mic);
    let _ = frame_zcr(&mic);
    let mut vad = VoiceActivityDetector::new(VadConfig::default());
    let decision = vad.process_frame(&aec_out);
    let mut ns = NoiseSuppressor::new(NoiseSuppressorConfig::default());
    let mut ns_frame = mic;
    let gain = ns.process_frame_with_vad(&mut ns_frame, decision);
    assert!(gain.is_finite(), "NoiseSuppressor gain must be finite");
    for &s in &ns_frame {
        assert!(s.is_finite(), "NoiseSuppressor produced non-finite sample: {}", s);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_video_4k60_eme(&mut cursor, payload),
        1 => fuzz_h264_vp9_nal(&mut cursor, payload),
        2 => fuzz_webrtc_realtime(&mut cursor, payload),
        3 => fuzz_voice_aec_jitter(&mut cursor),
        _ => {
            fuzz_video_4k60_eme(&mut cursor, payload);
            fuzz_h264_vp9_nal(&mut cursor, payload);
            fuzz_webrtc_realtime(&mut cursor, payload);
            fuzz_voice_aec_jitter(&mut cursor);
        }
    }
});
