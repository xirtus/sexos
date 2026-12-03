// SPDX-License-Identifier: GPL-3.0-only
//! Standalone host-runnable performance benchmark suite for:
//! 1. SexDisplay `LiveCompositor` fast paths (1080p idle, cursor-only, partial-damage + occlusion).
//! 2. Silk zero-copy IPC `ZcChannel` 16-frame vectored `push_batch`/`pop_batch` throughput.
//! 3. SexBell `SexBellPipeline` 4-stream Q15 DSP pipeline latency (mix + ducking + FIR + 2-band comp).
//!
//! Run with:
//!   rustc -O --edition=2021 --test -D warnings tests/bench_display_and_ipc.rs -o /tmp/bench_disp_ipc && /tmp/bench_disp_ipc --nocapture

#[allow(dead_code)]
#[path = "../servers/sexdisplay/src/live_compositor.rs"]
pub mod live_compositor;

#[allow(dead_code)]
#[path = "../crates/silk-client/src/zc_transport.rs"]
pub mod zc_transport;

#[allow(dead_code)]
#[path = "../servers/sexbell/src/audio_pipeline.rs"]
pub mod audio_pipeline;

use std::hint::black_box;
use std::time::Instant;

use audio_pipeline::{
    DuckingPolicy, IrNormalization, SexBellPipeline, StreamPriority, DEFAULT_BLOCK_FRAMES,
    DEFAULT_IR_TAPS, DEFAULT_MAX_STREAMS, DEFAULT_RING_FRAMES, Q15_ONE,
};
use live_compositor::{
    CompositorLayer, DamageRect, FramePath, LayerColorSpace, LayerContent, LiveCompositor,
    VrrConfig,
};
use zc_transport::{ZcChannel, ZcDescriptor, MAX_BATCH_SIZE};

fn make_pixel_buffer(w: usize, h: usize, seed: u32) -> Vec<u32> {
    let mut buf = vec![0u32; w * h];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let r = ((x as u32).wrapping_mul(5).wrapping_add(seed) & 0xFF) as u32;
            let g = ((y as u32).wrapping_mul(7).wrapping_add(seed >> 3) & 0xFF) as u32;
            let b = (((x ^ y) as u32).wrapping_mul(3).wrapping_add(seed >> 5) & 0xFF) as u32;
            buf[row + x] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
        }
    }
    buf
}

fn make_cursor_32x32() -> [u32; 32 * 32] {
    let mut sprite = [0u32; 32 * 32];
    for y in 0..32 {
        for x in 0..32 {
            if x == 0 || y == 0 || x == y {
                sprite[y * 32 + x] = 0xFFFF_FFFF;
            } else if x < y {
                sprite[y * 32 + x] = 0xC020_90FF;
            }
        }
    }
    sprite
}

#[test]
fn bench_live_compositor_fast_paths() {
    const W: u32 = 1920;
    const H: u32 = 1080;
    const STRIDE: usize = W as usize;

    let mut comp = LiveCompositor::new(W, H, VrrConfig::oled_48_240());
    let sprite = make_cursor_32x32();
    assert!(comp.cursor_plane_mut().set_sprite(32, 32, 0, 0, &sprite));
    comp.cursor_plane_mut().set_visible(true);

    let mut fb = make_pixel_buffer(W as usize, H as usize, 0x11);
    let bg_pixels = make_pixel_buffer(W as usize, H as usize, 0x37);
    let mid_pixels = make_pixel_buffer(1280, 720, 0x73);
    let top_pixels = make_pixel_buffer(800, 600, 0xB5);

    let layers = [
        CompositorLayer {
            id: 1,
            bounds: DamageRect::new(0, 0, W, H),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Pixels {
                data: &bg_pixels,
                width: W,
                height: H,
                stride: W as usize,
            },
        },
        CompositorLayer {
            id: 2,
            bounds: DamageRect::new(100, 100, 1280, 720),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Pixels {
                data: &mid_pixels,
                width: 1280,
                height: 720,
                stride: 1280,
            },
        },
        CompositorLayer {
            id: 3,
            bounds: DamageRect::new(560, 240, 800, 600),
            opaque: true,
            color_space: LayerColorSpace::Srgb8,
            content: LayerContent::Pixels {
                data: &top_pixels,
                width: 800,
                height: 600,
                stride: 800,
            },
        },
    ];

    // Seed initial cursor state on screen.
    comp.begin_frame(1_000);
    comp.move_cursor(200, 200, 1_000);
    let _ = comp.composite_frame(&mut fb, STRIDE, &layers);

    // -------------------------------------------------------------------------
    // (a) Idle frame (0-pixel bypass)
    // -------------------------------------------------------------------------
    const IDLE_ITERS: u64 = 20_000;
    for i in 0..100u64 {
        comp.begin_frame(10_000 + i * 16_666);
        let st = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(st);
    }
    let t0 = Instant::now();
    let mut last_idle = comp.last_stats();
    for i in 0..IDLE_ITERS {
        comp.begin_frame(2_000_000 + i * 16_666);
        last_idle = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(last_idle);
    }
    let idle_us = t0.elapsed().as_secs_f64() * 1e6 / (IDLE_ITERS as f64);

    assert_eq!(last_idle.path, FramePath::Idle);
    assert_eq!(last_idle.pixels_composited, 0);
    assert_eq!(last_idle.pixels_skipped_pct, 100);
    assert!(
        idle_us < 500.0,
        "idle frame exceeded 0.5 ms budget: {:.3} µs/frame",
        idle_us
    );

    // -------------------------------------------------------------------------
    // (b) Cursor-only fast path (>99% pixels skipped)
    // -------------------------------------------------------------------------
    const CURSOR_ITERS: u64 = 5_000;
    for i in 0..64u64 {
        let cx = ((i * 29) % 1800) as i32;
        let cy = ((i * 19) % 1000) as i32;
        let ts = 10_000_000 + i * 1_000;
        comp.begin_frame(ts);
        comp.move_cursor(cx, cy, ts);
        let st = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(st);
    }
    let t1 = Instant::now();
    let mut last_cursor = comp.last_stats();
    for i in 0..CURSOR_ITERS {
        let cx = (((i + 1) * 37) % 1800) as i32;
        let cy = (((i + 1) * 23) % 1000) as i32;
        let ts = 20_000_000 + i * 1_000;
        comp.begin_frame(ts);
        comp.move_cursor(cx, cy, ts);
        last_cursor = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(last_cursor);
    }
    let cursor_us = t1.elapsed().as_secs_f64() * 1e6 / (CURSOR_ITERS as f64);

    assert_eq!(last_cursor.path, FramePath::CursorOnly);
    assert!(
        last_cursor.pixels_skipped_pct > 99 || last_cursor.bandwidth_saved_bps > 9_900,
        "cursor-only path skipped {}% ({} bps), expected >99%",
        last_cursor.pixels_skipped_pct,
        last_cursor.bandwidth_saved_bps
    );
    assert!(
        cursor_us < 500.0,
        "cursor-only fast path exceeded 0.5 ms budget: {:.3} µs/frame",
        cursor_us
    );

    // -------------------------------------------------------------------------
    // (c) 1080p partial-damage with occlusion culling
    // -------------------------------------------------------------------------
    // Damage rect [400, 1040) x [200, 680) = 640x480 (307,200 px, ~14.8% of 1080p)
    // overlaps all 3 opaque layers; occlusion culling eliminates overdraw.
    const PARTIAL_ITERS: u64 = 500;
    for i in 0..16u64 {
        let ts = 40_000_000 + i * 8_333;
        comp.begin_frame(ts);
        comp.submit_window_damage_xywh(400, 200, 640, 480);
        let st = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(st);
    }
    let t2 = Instant::now();
    let mut last_partial = comp.last_stats();
    for i in 0..PARTIAL_ITERS {
        let ts = 50_000_000 + i * 8_333;
        comp.begin_frame(ts);
        comp.submit_window_damage_xywh(400, 200, 640, 480);
        last_partial = comp.composite_frame(&mut fb, STRIDE, &layers);
        black_box(last_partial);
    }
    let partial_us = t2.elapsed().as_secs_f64() * 1e6 / (PARTIAL_ITERS as f64);
    black_box(&fb);

    assert_eq!(last_partial.path, FramePath::PartialDamage);
    assert!(last_partial.occluders_applied > 0);
    assert_eq!(
        last_partial.pixels_composited,
        640 * 480,
        "occlusion culling must eliminate background overdraw"
    );
    assert!(
        partial_us < 4000.0,
        "partial-damage frame exceeded 4.0 ms budget: {:.3} µs/frame",
        partial_us
    );

    println!(
        "[bench_live_compositor_fast_paths] 1080p idle:           {:.3} µs/frame | pixels_skipped_pct={}% ({:.2}%) | px={}",
        idle_us,
        last_idle.pixels_skipped_pct,
        last_idle.bandwidth_saved_bps as f64 / 100.0,
        last_idle.pixels_composited
    );
    println!(
        "[bench_live_compositor_fast_paths] 1080p cursor-only:    {:.3} µs/frame | pixels_skipped_pct={}% ({:.2}%) | px={}",
        cursor_us,
        last_cursor.pixels_skipped_pct,
        last_cursor.bandwidth_saved_bps as f64 / 100.0,
        last_cursor.pixels_composited
    );
    println!(
        "[bench_live_compositor_fast_paths] 1080p partial-damage: {:.3} µs/frame | pixels_skipped_pct={}% ({:.2}%) | px={} | occluders={}",
        partial_us,
        last_partial.pixels_skipped_pct,
        last_partial.bandwidth_saved_bps as f64 / 100.0,
        last_partial.pixels_composited,
        last_partial.occluders_applied
    );
}

#[test]
fn bench_zc_channel_16_batch_throughput() {
    const TOTAL_FRAMES: usize = 100_000;
    const BATCHES: usize = TOTAL_FRAMES / MAX_BATCH_SIZE;
    assert_eq!(BATCHES * MAX_BATCH_SIZE, TOTAL_FRAMES);

    let ch = ZcChannel::<256>::new();
    let mut tx_batch = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];
    for (i, d) in tx_batch.iter_mut().enumerate() {
        *d = ZcDescriptor::single((i as u32) * 256, 256, 1, 0x42, 0, i as u64 + 1);
    }
    let mut rx_batch = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];

    // Warmup.
    for _ in 0..500 {
        let p = ch.push_batch(&tx_batch);
        let q = ch.pop_batch(&mut rx_batch);
        debug_assert_eq!(p, MAX_BATCH_SIZE);
        debug_assert_eq!(q, MAX_BATCH_SIZE);
    }
    ch.reset_stats();

    let t0 = Instant::now();
    let mut acc_cookie = 0u64;
    for b in 0..BATCHES {
        tx_batch[0].cookie = b as u64;
        let pushed = ch.push_batch(black_box(&tx_batch));
        debug_assert_eq!(pushed, MAX_BATCH_SIZE);
        let popped = ch.pop_batch(&mut rx_batch);
        debug_assert_eq!(popped, MAX_BATCH_SIZE);
        acc_cookie = acc_cookie.wrapping_add(rx_batch[0].cookie);
    }
    let elapsed = t0.elapsed();
    black_box(acc_cookie);

    let stats = ch.stats();
    assert_eq!(stats.pushed_msgs, TOTAL_FRAMES as u64);
    assert_eq!(stats.popped_msgs, TOTAL_FRAMES as u64);
    assert_eq!(stats.batch_pushes, BATCHES as u64);
    assert_eq!(stats.batch_pops, BATCHES as u64);
    assert!(ch.is_empty());

    let secs = elapsed.as_secs_f64();
    let m_msgs_per_sec = (TOTAL_FRAMES as f64 / secs) / 1e6;
    let ns_per_msg = (secs * 1e9) / (TOTAL_FRAMES as f64);

    println!(
        "[bench_zc_channel_16_batch_throughput] {} frames ({} x 16-batches) in {:.2} µs => {:.2} M msgs/s ({:.2} ns/msg)",
        TOTAL_FRAMES,
        BATCHES,
        secs * 1e6,
        m_msgs_per_sec,
        ns_per_msg
    );

    assert!(
        m_msgs_per_sec > 5.0,
        "ZcChannel 16-batch throughput {:.2} M msgs/s fell below 5.0 M msgs/s target",
        m_msgs_per_sec
    );
}

#[test]
fn bench_sexbell_q15_pipeline_latency() {
    const BLOCKS: usize = 1_000;
    const BLOCK_LEN: usize = DEFAULT_BLOCK_FRAMES; // 64 samples
    const RT_BUDGET_US: f64 = (BLOCK_LEN as f64 / 48_000.0) * 1_000_000.0; // 1333.333... µs

    let mut pipe = SexBellPipeline::<
        DEFAULT_MAX_STREAMS,
        DEFAULT_RING_FRAMES,
        DEFAULT_IR_TAPS,
        DEFAULT_BLOCK_FRAMES,
    >::new();

    // Enable sidechain ducking explicitly.
    pipe.set_ducking_policy(DuckingPolicy::DEFAULT);

    // Load a 64-tap Q15 decaying room/EQ FIR impulse response so FirConvolver runs full MACs.
    let mut ir = [0i32; 64];
    ir[0] = Q15_ONE;
    for (k, tap) in ir.iter_mut().enumerate().skip(1) {
        let sign = if k % 2 == 0 { 1 } else { -1 };
        *tap = sign * (Q15_ONE / ((k as i32 + 2) * 4));
    }
    pipe.load_ir_mono_q15(&ir, IrNormalization::Energy);

    // Open 4 active streams: 2 Media + 1 Notification + 1 Voice (triggers sidechain ducking).
    let s_media0 = pipe
        .open_stream(StreamPriority::Media, Q15_ONE as u16)
        .unwrap();
    let s_media1 = pipe
        .open_stream(StreamPriority::Media, ((Q15_ONE * 3) / 4) as u16)
        .unwrap();
    let s_notif = pipe
        .open_stream(StreamPriority::Notification, (Q15_ONE / 2) as u16)
        .unwrap();
    let s_voice = pipe
        .open_stream(StreamPriority::Voice, Q15_ONE as u16)
        .unwrap();

    // Deterministic synthetic stereo blocks for the 4 streams.
    let mut blk_media0 = [[0i16; 2]; BLOCK_LEN];
    let mut blk_media1 = [[0i16; 2]; BLOCK_LEN];
    let mut blk_notif = [[0i16; 2]; BLOCK_LEN];
    let mut blk_voice = [[0i16; 2]; BLOCK_LEN];
    for i in 0..BLOCK_LEN {
        let phase = i as i32;
        blk_media0[i] = [
            (((phase * 317) % 16_000) - 8_000) as i16,
            (((phase * 251) % 16_000) - 8_000) as i16,
        ];
        blk_media1[i] = [
            (((phase * 193) % 12_000) - 6_000) as i16,
            (((phase * 409) % 12_000) - 6_000) as i16,
        ];
        blk_notif[i] = [
            if (i & 3) < 2 { 3_200 } else { -3_200 },
            if (i & 3) < 2 { -2_800 } else { 2_800 },
        ];
        blk_voice[i] = [
            (((phase * 523) % 14_000) - 7_000) as i16,
            (((phase * 523) % 14_000) - 7_000) as i16,
        ];
    }

    let mut out = [[0i16; 2]; BLOCK_LEN];

    // Warmup so ducking, FIR delay line, and 2-band compressor envelopes reach steady state.
    for _ in 0..64 {
        assert_eq!(pipe.stream(s_media0).unwrap().push_frames(&blk_media0), BLOCK_LEN);
        assert_eq!(pipe.stream(s_media1).unwrap().push_frames(&blk_media1), BLOCK_LEN);
        assert_eq!(pipe.stream(s_notif).unwrap().push_frames(&blk_notif), BLOCK_LEN);
        assert_eq!(pipe.stream(s_voice).unwrap().push_frames(&blk_voice), BLOCK_LEN);
        pipe.process_frames(&mut out);
        black_box(&out);
    }

    let t0 = Instant::now();
    let mut checksum = 0i64;
    for _ in 0..BLOCKS {
        let w0 = pipe.stream(s_media0).unwrap().push_frames(black_box(&blk_media0));
        let w1 = pipe.stream(s_media1).unwrap().push_frames(black_box(&blk_media1));
        let w2 = pipe.stream(s_notif).unwrap().push_frames(black_box(&blk_notif));
        let w3 = pipe.stream(s_voice).unwrap().push_frames(black_box(&blk_voice));
        debug_assert_eq!(w0 + w1 + w2 + w3, BLOCK_LEN * 4);
        pipe.process_frames(&mut out);
        checksum = checksum.wrapping_add(out[BLOCK_LEN - 1][0] as i64);
        black_box(&out);
    }
    let elapsed = t0.elapsed();
    black_box(checksum);

    let stats = pipe.stats();
    assert_eq!(stats.active_streams, 4);
    assert_eq!(stats.total_overruns, 0);
    assert_eq!(stats.total_underruns, 0);
    assert!(stats.duck_active, "sidechain ducking should be active with Voice/Notification");
    assert!(stats.peak_l > 0 && stats.peak_r > 0);

    let us_per_block = (elapsed.as_secs_f64() * 1e6) / (BLOCKS as f64);
    let pct_rt_budget = (us_per_block / RT_BUDGET_US) * 100.0;

    println!(
        "[bench_sexbell_q15_pipeline_latency] {} x {}-sample blocks (4 streams + ducking + 64-tap Q15 FIR + 2-band comp): {:.3} µs/block | {:.2}% of {:.1} µs RT budget | duck_q15={} | low_gr_q8={} high_gr_q8={}",
        BLOCKS,
        BLOCK_LEN,
        us_per_block,
        pct_rt_budget,
        RT_BUDGET_US,
        stats.duck_gain_q15,
        stats.low_gr_db_q8,
        stats.high_gr_db_q8
    );

    assert!(
        us_per_block < RT_BUDGET_US,
        "SexBell Q15 pipeline exceeded 48 kHz RT budget: {:.3} µs/block > {:.1} µs",
        us_per_block,
        RT_BUDGET_US
    );
}
