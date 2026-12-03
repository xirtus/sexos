// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_canvas::canvas_filters::{
    apply_css_filter, apply_filter_chain, gaussian_blur, parse_css_filter_list, ColorMatrix,
};
use sex_canvas::offscreen_canvas::{
    composite_buffer, composite_pixel, GlobalCompositeOperation, ImageBitmap, OffscreenCanvas,
};
use sex_canvas::Color;
use sex_codecs::av1_obu_parser::{
    decode_leb128, encode_leb128, inspect_av1_stream, parse_frame_header, parse_obu_header,
    parse_obu_stream, parse_sequence_header, parse_vp9_superframe, vp9_frame_is_keyframe,
    BitReader,
};
use sex_codecs::opus_frame_decode::{
    audio_decoder_config_from_opus_head, parse_opus_head, parse_opus_packet, parse_opus_tags,
    OpusTimingCalculator, OpusToc,
};
use sex_font::bidi_layout::{
    classify_char, mirror_bracket, resolve_base_level, resolve_bidi_runs, visual_reorder_text,
    BaseDirection,
};
use sex_font::emoji_color_table::{
    blend_src_over, composite_color_layers, ColrTable, CpalTable, EmojiSequenceResolver, Rgba8,
};
use sex_gl::gltf_loader_web::{parse_glb, trs_to_mat4};
use sex_gl::post_process::{
    aces_filmic_safe, sanitize_hdr_channel, PostProcessConfig, PostProcessPipeline,
};
use sex_http::cookie_jar::{
    default_path, domain_matches, parse_http_date, path_matches, CookieJar, CookieJarLimits,
    RequestContext, SameSiteContext,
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
        let _ = (pkt.frame_count(), pkt.total_duration_us(), pkt.total_samples_48k());
        let _ = calc.advance_packet(&pkt);
        let _ = (calc.pre_skip_remaining(), calc.granule_position());
    }
}

fn fuzz_sse_webtransport(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. SSE streaming parser across chunk boundaries
    let mut sse = SseParser::with_last_event_id("0");
    let step = ((c.next_u8() % 16) as usize).max(1);
    for chunk in raw[..raw.len().min(512)].chunks(step) {
        let _ = sse.feed(chunk);
    }
    let _ = sse.feed_str("\n\n");
    let _ = sse.finish();
    let _ = (sse.last_event_id(), sse.retry_ms(), sse.comments_ignored());

    // 2. WebTransport wire decoders & session state machine
    let _ = WtDatagram::decode(raw);
    let _ = WtCloseCapsule::decode(raw);
    let _ = WtCapsule::decode(raw);
    let _ = WtBiStream::decode_header(raw);
    let _ = WtUniStream::decode_header(raw);
    let _ = WtCapsule::encode_drain();

    if let Ok(mut client) = WebTransportSession::new_client(0) {
        let _ = (client.role(), client.session_id(), client.quarter_stream_id(), client.state());
        let _ = client.session_send_credit();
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
        host: if host.is_empty() { "app.example.com" } else { &host },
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
    for line in raw_str.lines().take(6) {
        let _ = jar.set_cookie(line, &ctx);
    }
    let _ = jar.cookie_header(&ctx);
    let _ = jar.purge_expired(now + 3600);
    let _ = (jar.len(), jar.is_empty(), jar.stats());
    jar.clear_session_cookies();
}

fn fuzz_gltf_and_post_process(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. GLB parser + scene evaluation
    let _ = trs_to_mat4(
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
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

    // 2. Post-process pipeline on bounded small framebuffer (4..=12 px)
    let _ = sanitize_hdr_channel(c.next_raw_f32());
    let _ = aces_filmic_safe(
        [c.next_raw_f32(), c.next_raw_f32(), c.next_raw_f32()],
        c.next_raw_f32(),
    );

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
            hdr.push([c.next_unit_f32() * 2.0, c.next_unit_f32() * 2.0, c.next_unit_f32(), 1.0]);
        }
        depth.push(c.next_unit_f32());
    }

    let _ = pipe.compute_ssao_map(w, h, &depth);
    let _ = pipe.execute(w, h, &hdr, Some(&depth));
    let _ = pipe.execute(0, h, &hdr, None);
}

fn fuzz_canvas_filters_offscreen(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let css = String::from_utf8_lossy(&raw[..raw.len().min(256)]);
    let w = (c.next_u8() % 10) as usize + 4;
    let h = (c.next_u8() % 10) as usize + 4;
    let mut buf = vec![0xFF40_80C0u32; w * h];
    for px in buf.iter_mut().take(16) {
        *px = c.next_u32();
    }

    if let Ok(filters) = parse_css_filter_list(&css) {
        let mut combined = ColorMatrix::identity();
        for f in &filters {
            if let Some(m) = ColorMatrix::from_filter(*f) {
                combined = combined.compose(&m);
            }
        }
        let _ = combined.apply_pixel(c.next_u32());
        combined.apply_buffer(&mut buf);
        apply_filter_chain(&mut buf, w, h, &filters);
    }
    let _ = apply_css_filter(&mut buf, w, h, &css);
    gaussian_blur(&mut buf, w, h, c.next_unit_f32() * 4.0);

    // OffscreenCanvas + composite operations
    let op_name = c.next_string(20);
    let op = GlobalCompositeOperation::from_css_name(&op_name).unwrap_or(match c.next_u8() % 15 {
        0 => GlobalCompositeOperation::SourceOver,
        1 => GlobalCompositeOperation::SourceIn,
        2 => GlobalCompositeOperation::SourceOut,
        3 => GlobalCompositeOperation::SourceAtop,
        4 => GlobalCompositeOperation::DestinationOver,
        5 => GlobalCompositeOperation::DestinationIn,
        6 => GlobalCompositeOperation::DestinationOut,
        7 => GlobalCompositeOperation::Xor,
        8 => GlobalCompositeOperation::Copy,
        9 => GlobalCompositeOperation::Lighter,
        10 => GlobalCompositeOperation::Multiply,
        11 => GlobalCompositeOperation::Screen,
        12 => GlobalCompositeOperation::Overlay,
        13 => GlobalCompositeOperation::Darken,
        _ => GlobalCompositeOperation::Lighten,
    });
    let _ = op.as_css_name();
    let _ = composite_pixel(c.next_u32(), c.next_u32(), op);
    let src_buf = buf.clone();
    composite_buffer(
        &src_buf,
        w as u32,
        h as u32,
        &mut buf,
        w as u32,
        h as u32,
        w as u32,
        0,
        0,
        op,
        c.next_unit_f32(),
    );

    if let Ok(mut canvas) = OffscreenCanvas::new(w as u32, h as u32) {
        canvas.set_global_composite_operation(op);
        canvas.set_global_alpha(c.next_raw_f32());
        let _ = canvas.set_css_filter(&css);
        let _ = canvas.clear(Color::rgba(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8()));
        let _ = canvas.fill_rect(
            (c.next_u8() % 12) as i32 - 2,
            (c.next_u8() % 12) as i32 - 2,
            (c.next_u8() % 12) as i32,
            (c.next_u8() % 12) as i32,
            Color::rgba(c.next_u8(), c.next_u8(), c.next_u8(), 255),
        );
        let _ = canvas.apply_active_filter();
        if let Ok(mut bmp) = canvas.transfer_to_image_bitmap() {
            let _ = (bmp.width(), bmp.height(), bmp.is_closed(), bmp.pixel(0, 0));
            let _ = canvas.reallocate(w as u32, h as u32);
            let _ = canvas.draw_image_bitmap(&bmp, 0, 0);
            bmp.close();
            let _ = canvas.draw_image_bitmap(&bmp, 0, 0);
        }
    }
    let _ = ImageBitmap::from_pixels(buf, w as u32, h as u32);
}

fn fuzz_bidi_and_emoji(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. UAX #9 BiDi layout
    let text = String::from_utf8_lossy(&raw[..raw.len().min(512)]);
    for ch in text.chars().take(64) {
        let cls = classify_char(ch);
        let _ = (cls.is_isolate_initiator(), cls.is_neutral_or_isolate());
        let _ = mirror_bracket(ch);
    }
    for dir in [BaseDirection::Auto, BaseDirection::Ltr, BaseDirection::Rtl] {
        let _ = resolve_base_level(&text, dir);
        let runs = resolve_bidi_runs(&text, dir);
        for run in &runs {
            let _ = run.is_rtl();
            let _ = run.slice(&text);
            let _ = run.visual_chars(&text);
        }
        let _ = visual_reorder_text(&text, dir);
    }

    // 2. Emoji sequence resolver
    let clusters = EmojiSequenceResolver::resolve(&text);
    for cl in &clusters {
        let _ = cl.slice(&text);
    }

    // 3. CPAL / COLR v0 table parsing & compositing
    let split = raw.len() / 2;
    let cpal_res = CpalTable::parse(&raw[..split]);
    let colr_res = ColrTable::parse(&raw[split..]);
    if let (Ok(cpal), Ok(colr)) = (cpal_res, colr_res) {
        let _ = (cpal.num_palettes(), cpal.num_palette_entries());
        let _ = (colr.num_base_glyphs(), colr.num_layers());
        let gid = c.next_u16();
        let _ = colr.resolve_glyph(gid, &cpal, 0, Rgba8::WHITE);
    }
    let _ = CpalTable::parse(raw);
    let _ = ColrTable::parse(raw);

    let _ = blend_src_over(
        Rgba8::new(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8()),
        Rgba8::new(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8()),
    );
    let cov = [c.next_u8(); 16];
    let mut out = [0u8; 64];
    let _ = composite_color_layers(4, 4, &[(&cov, Rgba8::new(255, 128, 0, 200))], &mut out);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0] % 8;
    let body = &data[1..];
    let mut c = ByteCursor::new(body);
    match mode {
        0 => fuzz_av1_obu(body),
        1 => fuzz_opus_decode(body),
        2 => fuzz_sse_webtransport(&mut c, body),
        3 => fuzz_cookie_jar(&mut c, body),
        4 => fuzz_gltf_and_post_process(&mut c, body),
        5 => fuzz_canvas_filters_offscreen(&mut c, body),
        6 => fuzz_bidi_and_emoji(&mut c, body),
        _ => {
            fuzz_av1_obu(body);
            fuzz_opus_decode(body);
            fuzz_sse_webtransport(&mut c, body);
            fuzz_cookie_jar(&mut c, body);
            fuzz_gltf_and_post_process(&mut c, body);
            fuzz_canvas_filters_offscreen(&mut c, body);
            fuzz_bidi_and_emoji(&mut c, body);
        }
    }
});
