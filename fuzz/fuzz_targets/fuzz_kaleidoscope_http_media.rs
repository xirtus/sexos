// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_codecs::av1_obu_parser::{
    decode_leb128, encode_leb128, inspect_av1_stream, parse_frame_header, parse_obu_header,
    parse_obu_stream, parse_sequence_header, parse_vp9_superframe, vp9_frame_is_keyframe,
    BitReader,
};
use sex_codecs::mp4_fmp4_demux::{parse_box_header, sample_flags_is_keyframe, Fmp4Demuxer};
use sex_codecs::opus_frame_decode::{
    audio_decoder_config_from_opus_head, parse_opus_head, parse_opus_packet, parse_opus_tags,
    OpusTimingCalculator, OpusToc,
};
use sex_gl::gltf_loader_web::{parse_glb, trs_to_mat4};
use sex_gl::post_process::{
    aces_filmic_safe, sanitize_hdr_channel, PostProcessConfig, PostProcessPipeline,
};
use sex_http::cookie_jar::{
    default_path, domain_matches, parse_http_date, path_matches, CookieJar, CookieJarLimits,
    RequestContext, SameSiteContext,
};
use sex_http::hpack_dynamic::{
    huffman_decode, huffman_decode_into, huffman_encode, huffman_encoded_len, DynamicTable,
    HpackDecoder, HpackEncoder, IndexingMode,
};
use sex_http::sse_webtransport::{
    SseParser, WebTransportSession, WtBiStream, WtCapsule, WtCloseCapsule, WtDatagram, WtUniStream,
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
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        u16::from_le_bytes([b0, b1])
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_unit_f32(&mut self) -> f32 {
        self.next_u8() as f32 / 255.0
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

fn fuzz_cookie_jar(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let raw_str = String::from_utf8_lossy(&raw[..raw.len().min(512)]);
    let _ = parse_http_date(&raw_str);
    let host = c.next_string(24);
    let path = c.next_string(24);
    let _ = domain_matches(&host, &c.next_string(24));
    let _ = default_path(&path);
    let _ = path_matches(&path, &c.next_string(24));

    let limits = CookieJarLimits {
        max_cookies_per_origin: 8,
        max_total_cookies: 32,
        max_cookie_bytes: 512,
    };
    let mut jar = CookieJar::with_limits(limits);
    let now = 1_700_000_000i64 + i64::from(c.next_u16());
    let ss = match c.next_u8() % 3 {
        0 => SameSiteContext::SameSite,
        1 => SameSiteContext::CrossSiteTopLevelSafe,
        _ => SameSiteContext::CrossSite,
    };
    let ctx = RequestContext {
        host: if host.is_empty() {
            "app.example.com"
        } else {
            &host
        },
        path: if path.is_empty() { "/" } else { &path },
        is_secure: c.next_bool(),
        is_http_api: c.next_bool(),
        same_site: ss,
        top_level_site: if c.next_bool() {
            Some("https://top.example.com")
        } else {
            None
        },
        now_unix_secs: now,
    };

    let _ = jar.set_cookie(&raw_str, &ctx);
    for line in raw_str.lines().take(8) {
        let _ = jar.set_cookie(line, &ctx);
    }
    assert!(jar.len() <= limits.max_total_cookies);
    let _ = jar.cookie_header(&ctx);
    let _ = jar.purge_expired(now + 3600);
    let _ = (jar.len(), jar.is_empty(), jar.stats());
    jar.clear_session_cookies();
}

fn fuzz_sse_webtransport(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let mut sse = SseParser::with_last_event_id("0");
    let step = ((c.next_u8() % 16) as usize).max(1);
    for chunk in raw[..raw.len().min(512)].chunks(step) {
        let _ = sse.feed(chunk);
    }
    let _ = sse.feed_str("\n\n");
    let _ = sse.finish();
    let _ = (
        sse.last_event_id(),
        sse.retry_ms(),
        sse.comments_ignored(),
    );

    let _ = WtDatagram::decode(raw);
    let _ = WtCloseCapsule::decode(raw);
    let _ = WtCapsule::decode(raw);
    let _ = WtBiStream::decode_header(raw);
    let _ = WtUniStream::decode_header(raw);
    let _ = WtCapsule::encode_drain();

    if let Ok(mut client) = WebTransportSession::new_client(0) {
        let _ = (
            client.role(),
            client.session_id(),
            client.quarter_stream_id(),
            client.state(),
            client.session_send_credit(),
        );
        client.grant_session_send_credit(4096);
        client.grant_bi_stream_credit(4);
        client.grant_uni_stream_credit(4);

        if let Ok((bi_id, _hdr)) = client.open_bi_stream() {
            let _ = client.write_bi(bi_id, c.next_bytes(64));
            if let Some(st) = client.bi_stream_mut(bi_id) {
                let _ = st.on_recv(c.next_bytes(32), c.next_bool());
                let _ = st.take_outbound();
                let _ = st.take_inbound();
                st.finish_send();
            }
        }
        if let Ok((uni_id, _hdr)) = client.open_uni_stream() {
            let _ = client.write_uni(uni_id, c.next_bytes(64));
            if let Some(st) = client.uni_stream_mut(uni_id) {
                let _ = st.take_bytes();
                st.finish();
            }
        }

        let _ = client.accept_bi_stream(1, raw);
        let _ = client.accept_uni_stream(3, raw);
        let _ = client.send_datagram(c.next_bytes(64));
        let _ = client.recv_datagram(raw);
        let _ = client.recv_capsule(raw);
        let _ = client.drain();
        let _ = client.close(c.next_u32(), &c.next_string(32));
    }

    if let Ok(mut server) = WebTransportSession::new_server(4) {
        let _ = server.accept_bi_stream(0, raw);
        let _ = server.accept_uni_stream(2, raw);
        let _ = server.recv_capsule(raw);
    }
}

fn fuzz_hpack_dynamic(c: &mut ByteCursor<'_>, raw: &[u8]) {
    if raw.is_empty() {
        return;
    }

    // 1. Raw Huffman decode + bounded decode_into.
    let raw_slice = &raw[..raw.len().min(512)];
    let _ = huffman_decode(raw_slice);
    let mut bounded_out = Vec::new();
    let max_out = usize::from(c.next_u8()) % 128;
    let _ = huffman_decode_into(raw_slice, &mut bounded_out, max_out);

    // 2. Huffman encode <-> decode roundtrip invariant.
    let rt_slice = &raw[..raw.len().min(256)];
    let encoded = huffman_encode(rt_slice);
    assert_eq!(encoded.len(), huffman_encoded_len(rt_slice));
    let decoded = huffman_decode(&encoded).expect("valid Huffman output must decode");
    assert_eq!(decoded.as_slice(), rt_slice);

    // 3. DynamicTable bounded-size state machine.
    let initial_max = usize::from(c.next_u16()) % 1024;
    let mut table = DynamicTable::new(initial_max);
    for _ in 0..20 {
        if c.pos >= c.data.len() {
            break;
        }
        match c.next_u8() % 5 {
            0 => {
                let name = c.next_bytes(24).to_vec();
                let val = c.next_bytes(32).to_vec();
                let _ = table.insert(name, val);
                assert!(table.current_size() <= table.max_size());
            }
            1 => {
                let new_max = usize::from(c.next_u16()) % 1024;
                table.set_max_size(new_max);
                assert!(table.current_size() <= table.max_size());
            }
            2 => {
                let idx = usize::from(c.next_u8());
                let _ = table.get(idx);
                let _ = table.get_hpack(idx);
            }
            3 => {
                let name = c.next_bytes(16);
                let val = c.next_bytes(16);
                let _ = table.lookup(name, val);
            }
            _ => {
                if c.next_bool() {
                    table.clear();
                    assert!(table.is_empty());
                    assert_eq!(table.current_size(), 0);
                } else {
                    let _ = (table.len(), table.evictions(), table.iter().count());
                }
            }
        }
    }

    // 4. Raw HpackDecoder on arbitrary wire bytes.
    let proto_max = 64 + (usize::from(c.next_u16()) % 2048);
    let mut raw_dec = HpackDecoder::new(proto_max, 16_384);
    let _ = raw_dec.decode(raw_slice);
    if raw_slice.len() >= 4 {
        let mid = raw_slice.len() / 2;
        raw_dec.set_protocol_max_size(proto_max / 2);
        let _ = raw_dec.decode(&raw_slice[..mid]);
        let _ = raw_dec.decode(&raw_slice[mid..]);
    }

    // 5. Stateful HpackEncoder <-> HpackDecoder roundtrip with dynamic size updates.
    let use_huffman = c.next_bool();
    let init_sz = 128 + usize::from(c.next_u8()) * 4;
    let mut enc = HpackEncoder::new(init_sz, use_huffman);
    let mut dec = HpackDecoder::new(init_sz.max(1024), 65_536);

    for _block in 0..3 {
        if c.pos >= c.data.len() {
            break;
        }
        let ctrl = c.next_u8();
        if (ctrl & 0x80) != 0 {
            let next_sz = usize::from(ctrl & 0x7f) * 8;
            enc.set_max_table_size(next_sz.min(init_sz.max(1024)));
        }

        let mut wire = Vec::new();
        let mut expected: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        for _field in 0..6 {
            if c.pos >= c.data.len() {
                break;
            }
            let mode = match c.next_u8() % 3 {
                0 => IndexingMode::Incremental,
                1 => IndexingMode::WithoutIndexing,
                _ => IndexingMode::NeverIndexed,
            };
            let name = c.next_bytes(16);
            let val = c.next_bytes(24);
            if name.is_empty() {
                continue;
            }
            enc.encode_field(name, val, mode, &mut wire);
            expected.push((name.to_vec(), val.to_vec()));
        }

        if !wire.is_empty() {
            let got = dec
                .decode(&wire)
                .expect("HPACK encoder output must decode cleanly");
            assert_eq!(got, expected);
        }
    }
    let _ = (enc.dynamic_table().len(), dec.dynamic_table().len());
}

fn fuzz_av1_obu(data: &[u8]) {
    let mut br = BitReader::new(data);
    let _ = br.read_bit();
    let _ = br.read_bits(5);
    let _ = br.read_uvlc();
    let _ = br.skip_bits(3);
    let _ = (br.bits_remaining(), br.bit_position(), br.is_byte_aligned());

    if let Ok((val, _consumed)) = decode_leb128(data) {
        let _ = encode_leb128(val);
    }

    let _ = parse_obu_header(data);
    let _ = parse_obu_stream(data);
    if let Ok(seq) = parse_sequence_header(data) {
        let _ = seq.bit_depth();
        let _ = (
            seq.color_config.is_bt709(),
            seq.color_config.is_bt2020(),
            seq.color_config.is_pq_hdr10(),
            seq.color_config.is_hlg(),
            seq.color_config.is_hdr(),
        );
        let _ = parse_frame_header(data, &seq);
    }
    let _ = inspect_av1_stream(data, None);

    if let Ok(sf) = parse_vp9_superframe(data) {
        for frame in sf.frames {
            let _ = vp9_frame_is_keyframe(frame);
        }
    }
    let _ = vp9_frame_is_keyframe(data);
}

fn fuzz_mp4_fmp4_demux(c: &mut ByteCursor<'_>, raw: &[u8]) {
    if raw.len() < 4 {
        return;
    }

    let _ = parse_box_header(raw);
    let _ = sample_flags_is_keyframe(c.next_u32());

    let max_buf = 8192usize;
    let mut demuxer = Fmp4Demuxer::with_limits(max_buf, 256);
    let chunk_step = (usize::from(c.next_u8()) % 64).max(1);
    for chunk in raw.chunks(chunk_step).take(32) {
        let _ = demuxer.push(chunk);
        assert!(demuxer.buffered_bytes() <= max_buf);
    }
    let _ = demuxer.finish();
    let _ = (
        demuxer.ftyp(),
        demuxer.movie_header(),
        demuxer.tracks().len(),
        demuxer.has_init_segment(),
        demuxer.pending_sample_count(),
        demuxer.buffered_bytes(),
    );
    let _ = demuxer.drain_samples();
}

fn fuzz_opus_decode(data: &[u8]) {
    if let Some(&first) = data.first() {
        let toc = OpusToc::from_byte(first);
        let _ = (toc.channel_count(), toc.bandwidth.sample_rate_hz());
    }

    let mut calc = OpusTimingCalculator::new(312, 48_000);
    if let Ok(head) = parse_opus_head(data) {
        let _ = head.to_bytes();
        let _ = head.output_gain_millidb();
        let _ = audio_decoder_config_from_opus_head(&head);
        calc = OpusTimingCalculator::from_opus_head(&head);
    }

    let _ = parse_opus_tags(data);

    if let Ok(pkt) = parse_opus_packet(data) {
        let _ = (
            pkt.frame_count(),
            pkt.total_duration_us(),
            pkt.total_samples_48k(),
        );
        let _ = calc.advance_packet(&pkt);
        let _ = (calc.pre_skip_remaining(), calc.granule_position());
    }
}

fn fuzz_gltf_and_post_process(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let _ = trs_to_mat4(
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
        [
            c.next_raw_f32(),
            c.next_raw_f32(),
            c.next_raw_f32(),
            c.next_raw_f32(),
        ],
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
    );

    if let Ok(mut scene) = parse_glb(raw) {
        let _ = scene.compute_world_matrices();
        scene.apply_animation(c.next_raw_f32());
        let renderables = scene.build_threejs_renderables();
        for r in renderables.iter().take(8) {
            let _ = r.as_threejs_mesh();
        }
    }

    let sanitized = sanitize_hdr_channel(c.next_raw_f32());
    assert!(sanitized.is_finite() && sanitized >= 0.0);

    let mapped = aces_filmic_safe(
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
        c.next_raw_f32(),
    );
    for ch in mapped {
        assert!(ch.is_finite() && (0.0..=1.0).contains(&ch));
    }

    let cfg = PostProcessConfig {
        bloom_enabled: c.next_bool(),
        bloom_threshold: c.next_unit_f32() * 2.0,
        bloom_knee: c.next_unit_f32(),
        bloom_intensity: c.next_unit_f32() * 2.0,
        bloom_passes: (c.next_u8() % 4) as u32 + 1,
        ssao_enabled: c.next_bool(),
        ssao_radius: (c.next_u8() % 4) as i32 + 1,
        ssao_bias: c.next_unit_f32() * 0.1,
        ssao_intensity: c.next_unit_f32() * 2.0,
        ssao_max_range: c.next_unit_f32() * 2.0,
        fxaa_enabled: c.next_bool(),
        fxaa_edge_threshold: 0.0625,
        fxaa_edge_threshold_min: 0.0312,
        fxaa_subpix_quality: c.next_unit_f32(),
        exposure: (c.next_unit_f32() * 3.0).max(0.05),
        output_srgb: c.next_bool(),
    };
    let pipe = PostProcessPipeline::new(cfg);

    let w = (c.next_u8() % 8) as u32 + 4;
    let h = (c.next_u8() % 8) as u32 + 4;
    let n = (w * h) as usize;
    let mut hdr = Vec::with_capacity(n);
    let mut depth = Vec::with_capacity(n);
    for i in 0..n {
        if i % 7 == 0 {
            hdr.push([c.next_raw_f32(), c.next_unit_f32(), 1.5, 1.0]);
        } else {
            hdr.push([
                c.next_unit_f32() * 2.0,
                c.next_unit_f32() * 2.0,
                c.next_unit_f32(),
                1.0,
            ]);
        }
        depth.push(c.next_unit_f32());
    }

    let _ = pipe.compute_ssao_map(w, h, &depth);
    let _ = pipe.execute(w, h, &hdr, Some(&depth));
    let _ = pipe.execute(0, h, &hdr, None);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0] % 8;
    let body = &data[1..];
    let mut c = ByteCursor::new(body);
    match mode {
        0 => fuzz_cookie_jar(&mut c, body),
        1 => fuzz_sse_webtransport(&mut c, body),
        2 => fuzz_hpack_dynamic(&mut c, body),
        3 => fuzz_av1_obu(body),
        4 => fuzz_mp4_fmp4_demux(&mut c, body),
        5 => fuzz_opus_decode(body),
        6 => fuzz_gltf_and_post_process(&mut c, body),
        _ => {
            fuzz_cookie_jar(&mut c, body);
            fuzz_sse_webtransport(&mut c, body);
            fuzz_hpack_dynamic(&mut c, body);
            fuzz_av1_obu(body);
            fuzz_mp4_fmp4_demux(&mut c, body);
            fuzz_opus_decode(body);
            fuzz_gltf_and_post_process(&mut c, body);
        }
    }
});
