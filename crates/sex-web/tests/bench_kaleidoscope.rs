// SPDX-License-Identifier: GPL-3.0-only
//! Kaleidoscope Web Engine microbenchmarks (`W23-L2`).
//!
//! Run in release mode:
//! ```text
//! cargo test --release --locked -p sex-web --test bench_kaleidoscope -- --nocapture
//! ```

use std::cell::Cell;
use std::hint::black_box;
use std::rc::Rc;
use std::time::Instant;

use sex_html::dom::{Dom, Kind};
use sex_html::event_dispatch::{DomEvent, EventDispatcher, ListenerOptions};
use sex_html::shadow_dom::{ShadowDom, ShadowRootMode};
use sex_js::fast_vm::{FastFunction, FastOp, FastVm, VmConfig, VmValue};
use sex_js::regexp_engine::RegExp;
use sex_web::blocker::{BlockDecision, DomainBlocker};
use sex_web::cinema_handoff::{
    decode_cinema_handoff, encode_cinema_handoff, AbrVariant, CinemaChapter, CinemaHandoffPayload,
    HandoffSecurityScope, StreamFormat,
};
use sex_web::fetch_streams::{ReadableStream, WritableStream};
use sex_web::frame_scheduler::{FrameScheduler, InputEventKind};
use sex_web::privacy_shields::{PrivacyShields, ShieldLevel, ShieldRequestDecision};
use sex_web::websocket_client::{
    compute_sec_websocket_accept, WsClient, WsEvent, WsFrame, WsOpcode,
};

#[test]
fn bench_privacy_shields_and_blocker() {
    const TOTAL_URLS: usize = 50_000;

    let mut blocker = DomainBlocker::with_default_rules();
    blocker.add_site_exception("trusted-news.example");
    blocker.add_scoped_exception("docs.sexos.org", "analytics.google.com");

    let mut shields = PrivacyShields::new(ShieldLevel::Standard, [0x42u8; 32]);
    shields
        .blocker_mut()
        .add_scoped_exception("docs.sexos.org", "analytics.google.com");

    let url_corpus: [(&str, &[&str], Option<&str>); 10] = [
        (
            "https://cdn.sexos.org/assets/app.bundle.js",
            &[],
            Some("https://app.sexos.org"),
        ),
        (
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            &[],
            Some("https://news.example.com"),
        ),
        (
            "https://metrics.shop.example.com/collect?v=2",
            &["shop.eulerian.net"],
            Some("https://shop.example.com"),
        ),
        (
            "https://static.wikipedia.org/images/logo.webp",
            &[],
            Some("https://en.wikipedia.org"),
        ),
        (
            "https://stats.g.doubleclick.net/r/collect",
            &[],
            Some("https://video.example.org"),
        ),
        (
            "https://api.github.com/repos/sexos/kaleidoscope",
            &[],
            Some("https://github.com"),
        ),
        (
            "https://analytics.google.com/g/collect",
            &[],
            Some("https://docs.sexos.org"),
        ),
        (
            "https://connect.facebook.net/en_US/fbevents.js",
            &[],
            Some("https://store.example.net"),
        ),
        (
            "https://assets.example.co.uk/fonts/geist.woff2",
            &["cdn.example.co.uk"],
            Some("https://www.example.co.uk"),
        ),
        (
            "https://tr.snapchat.com/p/track",
            &[],
            Some("https://trusted-news.example"),
        ),
    ];

    // 1. Hot-path DomainBlocker::check across 50,000 URLs
    let mut blocker_blocked = 0usize;
    let t_blocker = Instant::now();
    for i in 0..TOTAL_URLS {
        let (url, _, site) = url_corpus[i % url_corpus.len()];
        let decision = blocker.check(black_box(url), black_box(site));
        if matches!(decision, BlockDecision::Block) {
            blocker_blocked += 1;
        }
    }
    let blocker_elapsed = t_blocker.elapsed();
    let blocker_us_per_req = blocker_elapsed.as_secs_f64() * 1e6 / TOTAL_URLS as f64;
    let blocker_m_req_per_s = TOTAL_URLS as f64 / blocker_elapsed.as_secs_f64() / 1e6;

    // 2. Full PrivacyShields::check_request_with_cname across 50,000 URLs
    let mut shields_blocked = 0usize;
    let mut cname_blocked = 0usize;
    let t_shields = Instant::now();
    for i in 0..TOTAL_URLS {
        let (url, cnames, site) = url_corpus[i % url_corpus.len()];
        match shields.check_request_with_cname(black_box(url), black_box(cnames), black_box(site)) {
            ShieldRequestDecision::BlockedTracker => shields_blocked += 1,
            ShieldRequestDecision::BlockedCnameCloak { .. } => {
                shields_blocked += 1;
                cname_blocked += 1;
            }
            ShieldRequestDecision::Allow | ShieldRequestDecision::AllowByException => {}
        }
    }
    let shields_elapsed = t_shields.elapsed();
    let shields_us_per_req = shields_elapsed.as_secs_f64() * 1e6 / TOTAL_URLS as f64;
    let shields_m_req_per_s = TOTAL_URLS as f64 / shields_elapsed.as_secs_f64() / 1e6;

    println!(
        "[bench_privacy_shields_and_blocker] DomainBlocker: {TOTAL_URLS} reqs in {:.3} ms | {:.4} us/req ({:.1} ns/req) | {:.2} M req/s (blocked={blocker_blocked})",
        blocker_elapsed.as_secs_f64() * 1e3,
        blocker_us_per_req,
        blocker_us_per_req * 1e3,
        blocker_m_req_per_s,
    );
    println!(
        "[bench_privacy_shields_and_blocker] PrivacyShields+CNAME: {TOTAL_URLS} reqs in {:.3} ms | {:.4} us/req ({:.1} ns/req) | {:.2} M req/s (blocked={shields_blocked}, cname={cname_blocked})",
        shields_elapsed.as_secs_f64() * 1e3,
        shields_us_per_req,
        shields_us_per_req * 1e3,
        shields_m_req_per_s,
    );

    assert!(blocker_blocked > 0);
    assert!(shields_blocked > 0);
    assert!(cname_blocked > 0);
    assert!(
        blocker_us_per_req < 2.0,
        "DomainBlocker latency {:.4} us/req exceeded 2.0 us/req budget",
        blocker_us_per_req
    );
    assert!(
        shields_us_per_req < 2.0,
        "PrivacyShields latency {:.4} us/req exceeded 2.0 us/req budget",
        shields_us_per_req
    );
}

#[test]
fn bench_frame_scheduler_240hz() {
    const TOTAL_FRAMES: usize = 10_000;
    const FRAME_PERIOD_US: u64 = 4_166; // 240 Hz

    let mut sched = FrameScheduler::new(240);
    assert_eq!(sched.refresh_hz(), 240);
    assert_eq!(sched.frame_period_us(), FRAME_PERIOD_US);

    let mut now_us: u64 = 0;
    let mut checksum: u64 = 0;

    let t0 = Instant::now();
    for f in 0..TOTAL_FRAMES as u64 {
        let frame_start = now_us;
        let _frame_id = sched.begin_frame(frame_start);

        // Phase 1: Input dispatch (pointer move every frame, keydown every 8th frame)
        sched.enqueue_input(InputEventKind::PointerMove, frame_start);
        if (f & 7) == 0 {
            sched.enqueue_input(InputEventKind::KeyDown, frame_start + 10);
        }
        let inputs = sched.run_input_phase(frame_start + 120, 120);
        checksum = checksum.wrapping_add(inputs.len() as u64);

        // Phase 2: Timers & Microtasks
        sched.record_timers_and_microtasks(280);

        // Phase 3: rAF coalescing (6 registrations -> 3 unique coalesced keys)
        let _ = sched.request_animation_frame_coalesced(f, 1, frame_start + 400);
        let _ = sched.request_animation_frame_coalesced(f + 1, 1, frame_start + 405);
        let _ = sched.request_animation_frame_coalesced(f + 2, 2, frame_start + 410);
        let _ = sched.request_animation_frame_coalesced(f + 3, 2, frame_start + 415);
        let _ = sched.request_animation_frame_coalesced(f + 4, 3, frame_start + 420);
        let _ = sched.request_animation_frame_coalesced(f + 5, 3, frame_start + 425);
        let ran = sched.run_animation_frames(|cb| 150 + (cb.tag & 7));
        checksum = checksum.wrapping_add(ran.len() as u64);

        // Phase 4: Style / Layout / Paint
        sched.record_style_layout_paint(1_400);

        // Phase 5: Idle callbacks with periodic input preemption (every 4th frame)
        let _ = sched.request_idle_callback(f * 2, Some(16), frame_start + 2_300);
        let _ = sched.request_idle_callback(f * 2 + 1, None, frame_start + 2_310);

        let preempt_this_frame = (f & 3) == 0;
        let mut idle_now = frame_start + 2_400;
        if let Some((cb, deadline)) = sched.next_idle_callback(idle_now) {
            if !deadline.is_exhausted(idle_now) {
                idle_now += 250;
                sched.record_idle_callback_done(250, deadline.did_timeout);
                checksum = checksum.wrapping_add(cb.tag);
            }
        }
        if preempt_this_frame {
            // High-priority touch/pointer arrives mid-idle and preempts remaining idle work
            sched.enqueue_input(InputEventKind::PointerDown, idle_now + 5);
        }
        let outcome = sched.run_idle_phase(idle_now + 10, |_cb, _dl| 200);
        checksum = checksum.wrapping_add(outcome.executed.len() as u64);

        let report = sched
            .end_frame(frame_start + 3_600)
            .expect("active frame must end cleanly");
        checksum = checksum.wrapping_add(report.elapsed_us);

        now_us += FRAME_PERIOD_US;
    }
    let elapsed = t0.elapsed();
    let _ = black_box(checksum);

    let us_per_frame = elapsed.as_secs_f64() * 1e6 / TOTAL_FRAMES as f64;
    let k_frames_per_s = TOTAL_FRAMES as f64 / elapsed.as_secs_f64() / 1e3;
    let telem = sched.telemetry();

    println!(
        "[bench_frame_scheduler_240hz] {TOTAL_FRAMES} frames in {:.3} ms | {:.4} us/frame ({:.1} ns/frame) | {:.2} k frames/s | raf_coalesced={} input_preemptions={} janky={}",
        elapsed.as_secs_f64() * 1e3,
        us_per_frame,
        us_per_frame * 1e3,
        k_frames_per_s,
        telem.raf_coalesced,
        telem.input_preemptions,
        telem.janky_frames,
    );

    assert_eq!(telem.frames_completed, TOTAL_FRAMES as u64);
    assert_eq!(telem.raf_coalesced, (TOTAL_FRAMES * 3) as u64);
    assert!(telem.input_preemptions >= (TOTAL_FRAMES / 4) as u64);
    assert_eq!(telem.janky_frames, 0);
    assert!(
        us_per_frame < 50.0,
        "240 Hz FrameScheduler overhead {:.4} us/frame exceeded 50.0 us/frame budget",
        us_per_frame
    );
}

#[test]
fn bench_fetch_streams_and_websocket() {
    const TOTAL_FRAMES: usize = 50_000;
    const PAYLOAD_BYTES: usize = 512;

    let chunk_template: Vec<u8> = (0..PAYLOAD_BYTES).map(|i| (i.wrapping_mul(31) & 0xFF) as u8).collect();

    // 1. ReadableStream -> WritableStream backpressure pipe across 50,000 chunks
    let hwm = PAYLOAD_BYTES * 8;
    let mut readable = ReadableStream::new(hwm);
    let mut writable = WritableStream::new(hwm);
    let mut total_stream_bytes: usize = 0;

    let t_stream = Instant::now();
    for batch in 0..(TOTAL_FRAMES / 8) {
        for j in 0..8 {
            let mut chunk = chunk_template.clone();
            chunk[0] = ((batch + j) & 0xFF) as u8;
            readable
                .enqueue(chunk)
                .expect("enqueue within high_water_mark must succeed");
        }
        assert!(readable.is_backpressured());

        let piped = readable
            .pipe_to(&mut writable, None)
            .expect("pipe_to within dest high_water_mark must succeed");
        total_stream_bytes += piped;
        assert!(writable.is_backpressured());

        while let Some(drained) = writable.drain_chunk().expect("drain_chunk must succeed") {
            black_box(drained[0]);
        }
    }
    let stream_elapsed = t_stream.elapsed();
    let stream_mb_s = (total_stream_bytes as f64 / (1024.0 * 1024.0)) / stream_elapsed.as_secs_f64();
    let stream_k_chunks_s = TOTAL_FRAMES as f64 / stream_elapsed.as_secs_f64() / 1e3;

    // 2. RFC 6455 WsClient masked frame encode + decode across 50,000 frames
    let key = "dGhlIHNhbXBsZSBub25jZQ==";
    let accept = compute_sec_websocket_accept(key);
    let mut client = WsClient::new(key, 0xCAFE_BABE_1234_5678);
    client
        .accept_handshake(
            101,
            &[
                ("Upgrade", "websocket"),
                ("Connection", "Upgrade"),
                ("Sec-WebSocket-Accept", accept.as_str()),
            ],
        )
        .expect("RFC 6455 handshake must succeed");

    // Pre-encode an unmasked server frame for client.feed_server_bytes() testing alongside masked round-trip
    let server_wire = WsFrame::new(true, WsOpcode::Binary, chunk_template.clone())
        .encode()
        .expect("server frame encode must succeed");

    let mut total_ws_payload_bytes: usize = 0;
    let mut decoded_events: usize = 0;

    let t_ws = Instant::now();
    for _ in 0..TOTAL_FRAMES {
        // Client -> Server: masked frame encode + RFC 6455 masked frame decode/unmask
        let masked_wire = client
            .send_binary(black_box(&chunk_template))
            .expect("WsClient::send_binary must succeed");
        let (decoded_client_frame, consumed) = WsFrame::decode(black_box(&masked_wire), 65_536)
            .expect("WsFrame::decode must succeed")
            .expect("complete masked frame expected");
        debug_assert_eq!(consumed, masked_wire.len());
        debug_assert_eq!(decoded_client_frame.payload.len(), PAYLOAD_BYTES);
        total_ws_payload_bytes += decoded_client_frame.payload.len();

        // Server -> Client: WsClient state-machine feed & event decode
        let events = client
            .feed_server_bytes(black_box(&server_wire))
            .expect("WsClient::feed_server_bytes must succeed");
        for ev in events {
            if let WsEvent::Binary(data) = ev {
                total_ws_payload_bytes += data.len();
                decoded_events += 1;
            }
        }
    }
    let ws_elapsed = t_ws.elapsed();
    let ws_mb_s = (total_ws_payload_bytes as f64 / (1024.0 * 1024.0)) / ws_elapsed.as_secs_f64();
    // 2 frame ops per iteration (masked client encode/decode + server frame feed/decode)
    let ws_k_frames_s = (TOTAL_FRAMES * 2) as f64 / ws_elapsed.as_secs_f64() / 1e3;

    println!(
        "[bench_fetch_streams_and_websocket] ReadableStream backpressure pipe: {TOTAL_FRAMES} x {PAYLOAD_BYTES}B in {:.3} ms | {:.2} MB/s | {:.2} k chunks/s",
        stream_elapsed.as_secs_f64() * 1e3,
        stream_mb_s,
        stream_k_chunks_s,
    );
    println!(
        "[bench_fetch_streams_and_websocket] WsClient RFC 6455 masked encode+decode: {TOTAL_FRAMES} round-trips ({} frames, {PAYLOAD_BYTES}B) in {:.3} ms | {:.2} MB/s | {:.2} k frames/s",
        TOTAL_FRAMES * 2,
        ws_elapsed.as_secs_f64() * 1e3,
        ws_mb_s,
        ws_k_frames_s,
    );

    assert_eq!(total_stream_bytes, TOTAL_FRAMES * PAYLOAD_BYTES);
    assert_eq!(decoded_events, TOTAL_FRAMES);
}

#[test]
fn bench_cinema_handoff_sxch_codec() {
    const TOTAL_ROUNDTRIPS: usize = 50_000;

    let payload = CinemaHandoffPayload {
        stream_url: String::from("https://media.sexos.org/hls/master.m3u8?session=abc123"),
        format: StreamFormat::Hls,
        title: String::from("SexOS Kaleidoscope Cinema Showcase 4K60"),
        abr_variant: Some(AbrVariant::new(
            315,
            3840,
            2160,
            18_500_000,
            "av01.0.12M.08,opus",
        )),
        position_ms: 1_245_678,
        duration_ms: Some(3_600_000),
        playback_rate_milli: 1000,
        active_subtitle_track: Some(String::from("en-us")),
        active_audio_track: Some(String::from("en-5.1")),
        chapters: vec![
            CinemaChapter::new("Intro", 0),
            CinemaChapter::new("Kernel & Display Pipeline", 420_000),
            CinemaChapter::new("Kaleidoscope 240Hz Engine", 1_200_000),
            CinemaChapter::new("Qupid Cinema Handoff", 2_400_000),
        ],
        security_scope: HandoffSecurityScope::new(
            "https://media.sexos.org",
            Some(String::from("https://media.sexos.org/watch?v=kaleidoscope")),
            Some(String::from("sx_session=opaque_origin_bound_token_9f8e7d6c")),
        ),
    };

    let sample_packet = encode_cinema_handoff(&payload).expect("initial SXCH encode must succeed");
    let packet_bytes = sample_packet.len();
    let decoded_check = decode_cinema_handoff(&sample_packet).expect("initial SXCH decode must succeed");
    assert_eq!(decoded_check, payload);

    let mut checksum: usize = 0;
    let t0 = Instant::now();
    for _ in 0..TOTAL_ROUNDTRIPS {
        let wire = encode_cinema_handoff(black_box(&payload)).expect("SXCH encode must succeed");
        let decoded = decode_cinema_handoff(black_box(&wire)).expect("SXCH decode must succeed");
        decoded
            .security_scope
            .validate_for_stream(black_box(&decoded.stream_url))
            .expect("origin security scope must validate");
        checksum = checksum.wrapping_add(wire.len() + decoded.chapters.len());
    }
    let elapsed = t0.elapsed();
    let _ = black_box(checksum);

    let us_per_op = elapsed.as_secs_f64() * 1e6 / TOTAL_ROUNDTRIPS as f64;
    let k_ops_per_s = TOTAL_ROUNDTRIPS as f64 / elapsed.as_secs_f64() / 1e3;

    println!(
        "[bench_cinema_handoff_sxch_codec] {TOTAL_ROUNDTRIPS} SXCH v1 round-trips ({packet_bytes}B packet) in {:.3} ms | {:.4} us/op ({:.1} ns/op) | {:.2} k ops/s",
        elapsed.as_secs_f64() * 1e3,
        us_per_op,
        us_per_op * 1e3,
        k_ops_per_s,
    );

    assert!(
        us_per_op < 5.0,
        "SXCH v1 encode+decode+verify latency {:.4} us/op exceeded 5.0 us/op budget",
        us_per_op
    );
}

#[test]
fn bench_js_fast_vm_ic_and_regexp_antiredos() {
    // 1. FastVm IC-accelerated hot property loop (100,000 loop iterations = 300,000 IC ops)
    const LOOP_ITERS: i64 = 100_000;

    let mut vm = FastVm::with_config(VmConfig {
        fuel_budget: 2_000_000,
        ..VmConfig::default()
    });
    let key_x = vm.intern_key("x");
    let key_y = vm.intern_key("y");

    let func = FastFunction::new(
        "ic_hot_loop",
        7,
        0,
        vec![
            FastOp::NewObject { dst: 0 },
            FastOp::LoadConst { dst: 1, idx: 0 }, // r1 = 0
            FastOp::LoadConst { dst: 2, idx: 1 }, // r2 = LOOP_ITERS
            FastOp::LoadConst { dst: 3, idx: 2 }, // r3 = 1
            FastOp::LoadConst { dst: 6, idx: 3 }, // r6 = 3
            FastOp::SetPropIc { obj: 0, key: key_x, val: 1, ic: 0 },
            FastOp::SetPropIc { obj: 0, key: key_y, val: 6, ic: 1 },
            // pc = 7: loop header
            FastOp::LessThan { dst: 4, lhs: 1, rhs: 2 },
            FastOp::JumpIfFalse { cond: 4, target: 15 },
            FastOp::GetPropIc { dst: 5, obj: 0, key: key_x, ic: 2 },
            FastOp::GetPropIc { dst: 6, obj: 0, key: key_y, ic: 3 },
            FastOp::Add { dst: 5, lhs: 5, rhs: 6 },
            FastOp::SetPropIc { obj: 0, key: key_x, val: 5, ic: 0 },
            FastOp::Add { dst: 1, lhs: 1, rhs: 3 },
            FastOp::Jump { target: 7 },
            // pc = 15: epilogue
            FastOp::GetPropIc { dst: 5, obj: 0, key: key_x, ic: 4 },
            FastOp::Return { src: 5 },
        ],
        vec![
            VmValue::Int(0),
            VmValue::Int(LOOP_ITERS),
            VmValue::Int(1),
            VmValue::Int(3),
        ],
        5,
    );
    let fid = vm.add_function(func);

    let t_vm = Instant::now();
    let result = vm.call(fid, &[]).expect("FastVm IC loop must succeed");
    let vm_elapsed = t_vm.elapsed();
    assert_eq!(result, VmValue::Int(LOOP_ITERS * 3));

    let metrics = vm.metrics();
    let total_ic_ops = metrics.ic_hits + metrics.ic_misses;
    let ic_hit_pct = (metrics.ic_hits as f64 / total_ic_ops as f64) * 100.0;
    let m_inst_per_s = metrics.instructions_executed as f64 / vm_elapsed.as_secs_f64() / 1e6;

    // 2. Thompson NFA RegExp anti-ReDoS benchmark: `(a+)+b` against 1,000 'a's + 'c'
    const REGEX_RUNS: usize = 500;
    let re = RegExp::new("(a+)+b", "").expect("RegExp compile must succeed");
    let mut evil = String::with_capacity(1001);
    for _ in 0..1000 {
        evil.push('a');
    }
    evil.push('c');

    let mut matched = 0usize;
    let t_re = Instant::now();
    for _ in 0..REGEX_RUNS {
        if re.is_match(black_box(&evil)) {
            matched += 1;
        }
    }
    let re_elapsed = t_re.elapsed();
    let re_us_per_match = re_elapsed.as_secs_f64() * 1e6 / REGEX_RUNS as f64;

    println!(
        "[bench_js_fast_vm_ic_and_regexp_antiredos] FastVm IC loop: {} insts ({} IC hits, {:.3}% hit rate) in {:.3} ms | {:.2} M inst/s",
        metrics.instructions_executed,
        metrics.ic_hits,
        ic_hit_pct,
        vm_elapsed.as_secs_f64() * 1e3,
        m_inst_per_s,
    );
    println!(
        "[bench_js_fast_vm_ic_and_regexp_antiredos] RegExp anti-ReDoS `(a+)+b` vs 1000x'a'+'c': {REGEX_RUNS} runs in {:.3} ms | {:.2} us/match",
        re_elapsed.as_secs_f64() * 1e3,
        re_us_per_match,
    );

    assert_eq!(matched, 0);
    assert!(ic_hit_pct > 99.9, "expected >99.9% IC hit rate, got {:.3}%", ic_hit_pct);
    assert!(
        re_us_per_match < 500.0,
        "RegExp anti-ReDoS latency {:.2} us/match exceeded 500 us/match linear-time bound",
        re_us_per_match
    );
}

#[test]
fn bench_html_shadow_dom_event_dispatch() {
    const TOTAL_DISPATCHES: usize = 20_000;

    fn elem(tag: &str) -> Kind {
        Kind::Element {
            tag: String::from(tag),
            attrs: Vec::new(),
        }
    }

    let mut dom = Dom::new();
    let outer_host = dom.add(Dom::ROOT, elem("x-player"));
    let mut shadows = ShadowDom::new();
    let outer_sr = shadows
        .attach_shadow(&mut dom, outer_host, ShadowRootMode::Open)
        .expect("attach outer open shadow")
        .root_node;
    let inner_host = dom.add(outer_sr, elem("x-controls"));
    let inner_sr = shadows
        .attach_shadow(&mut dom, inner_host, ShadowRootMode::Closed)
        .expect("attach inner closed shadow")
        .root_node;
    let play_btn = dom.add(inner_sr, elem("button"));

    let invoked_counter = Rc::new(Cell::new(0usize));
    let mut dispatcher = EventDispatcher::new();
    for &node in &[play_btn, inner_sr, inner_host, outer_sr, outer_host, Dom::ROOT] {
        let c = Rc::clone(&invoked_counter);
        dispatcher.add_event_listener(node, "click", ListenerOptions::bubble(), move |ev| {
            let _ = black_box(ev.target);
            c.set(c.get() + 1);
        });
    }

    let t0 = Instant::now();
    for _ in 0..TOTAL_DISPATCHES {
        let mut ev = DomEvent::new("click", true, true, true);
        let res = dispatcher.dispatch(&dom, &shadows, play_btn, &mut ev);
        debug_assert_eq!(res.listeners_invoked, 6);
    }
    let elapsed = t0.elapsed();

    let us_per_dispatch = elapsed.as_secs_f64() * 1e6 / TOTAL_DISPATCHES as f64;
    let k_dispatches_s = TOTAL_DISPATCHES as f64 / elapsed.as_secs_f64() / 1e3;

    println!(
        "[bench_html_shadow_dom_event_dispatch] {TOTAL_DISPATCHES} composed dispatches across nested Open+Closed ShadowDom in {:.3} ms | {:.4} us/dispatch | {:.2} k dispatches/s",
        elapsed.as_secs_f64() * 1e3,
        us_per_dispatch,
        k_dispatches_s,
    );

    assert_eq!(invoked_counter.get(), TOTAL_DISPATCHES * 6);
}
