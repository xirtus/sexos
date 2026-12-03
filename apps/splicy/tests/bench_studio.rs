// SPDX-License-Identifier: GPL-3.0-only
//! Creative Studio Splicy/Polyamour/Moan End-to-End Benchmarks.
//!
//! Run with:
//! `cargo test --release --locked --no-default-features -p splicy --test bench_studio -- --nocapture`

use std::hint::black_box;
use std::time::Instant;

use splicy::ai_router::EditJob;
use splicy::brand_style::RgbaColor;
use splicy::editorial::ChapterMarker;
use splicy::export_presets::DeliveryPreset;
use splicy::keyframe_curves::{
    AnimProperty, BezierHandles, CurveInterpolation, Keyframe, KeyframeTrack,
};
use splicy::motion_import::{
    encode_sxmg_package, ColorSlotOverride, SxmgPackage, TextSlotOverride,
};
use splicy::motion_track::{LumaFrame, PlanarTracker, TrackBox, TrackStatus, TrackerConfig};
use splicy::optical_retime::{
    FrameBuffer, OpticalFlowConfig, OpticalFlowRetimer, SpeedKeyframe, SpeedRampCurve,
    SpeedRampEasing,
};
use splicy::project_health::HealthStatus;
use splicy::smart_ingest::MediaAssetMeta;
use splicy::stem_roundtrip::{
    frames_to_samples, LoudnessTarget, MasteredStemReturn, RelinkPolicy, StemMarker, StemTrackKind,
    TimelineStemExportSpec, DEFAULT_SAMPLE_RATE_HZ,
};
use splicy::studio_pipeline::{
    DeliveryRequest, DeliveryTarget, PlaceAndTrimRequest, SplicyStudioSession,
};
use splicy::timeline_edit::{EditTrackKind, MagneticTimeline, TrimMode};

/// Benchmark 1: 10,000 magnetic ripple/roll edits + 100,000 O(log N) cubic Bezier keyframe evals.
#[test]
fn bench_splicy_timeline_and_keyframes() {
    const EDIT_COUNT: usize = 10_000;
    const KEYFRAME_EVALS: usize = 100_000;

    // -----------------------------------------------------------------------
    // Part A: 10,000 Magnetic Ripple & Roll Edits
    // -----------------------------------------------------------------------
    let mut timeline = MagneticTimeline::new(30, 1);
    let v1 = timeline.add_track(EditTrackKind::Video, "V1 Primary", true);
    let a1 = timeline.add_track(EditTrackKind::Audio, "A1 Dialogue", true);

    const NUM_CLIPS: usize = 16;
    const CLIP_LEN: u64 = 300;
    const HANDLE: u64 = 120;
    const SRC_DUR: u64 = CLIP_LEN + 2 * HANDLE;

    let mut video_clip_ids = Vec::with_capacity(NUM_CLIPS);
    for i in 0..NUM_CLIPS {
        let start = (i as u64) * CLIP_LEN;
        let (v_id, _a_id, _grp) = timeline
            .add_linked_av_clip(v1, a1, (i + 1) as u32, start, HANDLE, HANDLE + CLIP_LEN, SRC_DUR)
            .expect("add linked clip");
        video_clip_ids.push(v_id);
    }

    let t0 = Instant::now();
    let mut applied_total: i64 = 0;
    for i in 0..EDIT_COUNT {
        // Alternate between Ripple (out-edge) and Roll (in-edge on interior clips),
        // oscillating +2 / -2 frames so every edit applies cleanly within handles.
        let clip_idx = 1 + (i % (NUM_CLIPS - 2));
        let clip_id = video_clip_ids[clip_idx];
        let delta: i64 = if (i / (NUM_CLIPS - 2)) % 2 == 0 {
            2
        } else {
            -2
        };

        let outcome = if i % 2 == 0 {
            timeline
                .drag_trim_out(clip_id, delta, TrimMode::Ripple)
                .expect("ripple trim")
        } else {
            timeline
                .drag_trim_in(clip_id, delta, TrimMode::Roll)
                .expect("roll trim")
        };
        applied_total += outcome.applied_delta.abs();
    }
    let edit_elapsed = t0.elapsed();
    let us_per_edit = (edit_elapsed.as_secs_f64() * 1e6) / (EDIT_COUNT as f64);

    assert!(applied_total > 0);
    assert!(timeline.duration() > 0);

    // -----------------------------------------------------------------------
    // Part B: 100,000 O(log N) Cubic Bezier Keyframe Evaluations
    // -----------------------------------------------------------------------
    let mut track = KeyframeTrack::new(AnimProperty::PosX);
    let custom_handles = BezierHandles::new(0.25, 0.10, 0.25, 1.00);
    let overshoot_handles = BezierHandles::new(0.34, 1.45, 0.64, 1.00);

    const NUM_KEYFRAMES: u64 = 256;
    const KF_STEP: u64 = 30;
    for k in 0..NUM_KEYFRAMES {
        let interp = match k % 4 {
            0 => CurveInterpolation::Bezier(custom_handles),
            1 => CurveInterpolation::EaseInOut,
            2 => CurveInterpolation::Bezier(overshoot_handles),
            _ => CurveInterpolation::EaseOut,
        };
        let val = ((k % 17) as f32) * 12.5 - 100.0;
        track.insert(Keyframe::new(k * KF_STEP, val, interp));
    }

    let max_frame = ((NUM_KEYFRAMES - 1) * KF_STEP) as f64;
    let t1 = Instant::now();
    let mut acc: f64 = 0.0;
    for i in 0..KEYFRAME_EVALS {
        // Quasi-random stride across the full keyframe timeline to exercise O(log N) search.
        let frac = ((i.wrapping_mul(2654435761) & 0xFFFF_FFFF) as f64) / 4294967296.0;
        let sample_frame = frac * max_frame;
        acc += track.evaluate_subframe(black_box(sample_frame)) as f64;
    }
    let eval_elapsed = t1.elapsed();
    black_box(acc);

    let m_evals_per_sec = (KEYFRAME_EVALS as f64 / eval_elapsed.as_secs_f64()) / 1e6;

    println!(
        "[bench_splicy_timeline_and_keyframes] edits={} total={:.3} ms ({:.3} µs/edit) | \
         bezier_evals={} total={:.3} ms ({:.3} M evals/s)",
        EDIT_COUNT,
        edit_elapsed.as_secs_f64() * 1e3,
        us_per_edit,
        KEYFRAME_EVALS,
        eval_elapsed.as_secs_f64() * 1e3,
        m_evals_per_sec,
    );

    assert!(
        us_per_edit < 20.0,
        "expected < 20 µs/edit, measured {:.3} µs/edit",
        us_per_edit
    );
    assert!(acc.is_finite());
}

/// Generates a deterministic synthetic luma frame with a rich background gradient
/// and a textured high-contrast moving planar target at floating-point `(tx, ty)`.
fn make_synthetic_frame(width: usize, height: usize, tx: f32, ty: f32) -> Vec<u8> {
    let mut data = vec![0u8; width * height];
    for y in 0..height {
        let yf = y as f32;
        for x in 0..width {
            let xf = x as f32;
            // Subtle smooth background texture
            let bg = 40.0 + 18.0 * ((xf * 0.05).sin() * (yf * 0.05).cos());
            // High-contrast 20x20 textured target centered at (tx, ty)
            let dx = xf - tx;
            let dy = yf - ty;
            let val = if dx.abs() <= 10.0 && dy.abs() <= 10.0 {
                let checker = ((dx * 0.6).cos() * (dy * 0.6).sin()) * 70.0;
                let ring = (1.0 - ((dx * dx + dy * dy).sqrt() / 15.0)).max(0.0) * 90.0;
                bg + 70.0 + checker + ring
            } else {
                bg
            };
            data[y * width + x] = val.clamp(0.0, 255.0) as u8;
        }
    }
    data
}

/// Benchmark 2: OpticalFlowRetimer frame interpolation + PlanarTracker 2D sub-pixel tracking
/// over 200 synthetic frames.
#[test]
fn bench_splicy_optical_retime_and_motion_track() {
    const NUM_FRAMES: usize = 200;
    const WIDTH: usize = 128;
    const HEIGHT: usize = 96;

    // Pre-generate 201 synthetic frames with smooth sub-pixel target motion.
    let mut raw_luma_frames: Vec<Vec<u8>> = Vec::with_capacity(NUM_FRAMES + 1);
    let mut fb_frames: Vec<FrameBuffer> = Vec::with_capacity(NUM_FRAMES + 1);
    let mut true_centers: Vec<(f32, f32)> = Vec::with_capacity(NUM_FRAMES + 1);

    for i in 0..=NUM_FRAMES {
        let t = i as f32;
        // Oscillating sub-pixel trajectory staying well inside frame bounds.
        let tx = 44.0 + 24.0 * (t * 0.045).sin() + 0.15 * (t * 0.11).cos();
        let ty = 48.0 + 16.0 * (t * 0.035).cos();
        true_centers.push((tx, ty));
        let luma = make_synthetic_frame(WIDTH, HEIGHT, tx, ty);
        fb_frames.push(FrameBuffer::new_luma(WIDTH, HEIGHT, luma.clone()).expect("frame buffer"));
        raw_luma_frames.push(luma);
    }

    // -----------------------------------------------------------------------
    // Part A: OpticalFlowRetimer frame interpolation over 200 frame pairs
    // -----------------------------------------------------------------------
    let retimer = OpticalFlowRetimer::new(OpticalFlowConfig {
        block_size: 8,
        search_radius: 6,
        scene_cut_threshold: 0.45,
        spatial_smooth: true,
    });

    let t0 = Instant::now();
    let mut checksum: u64 = 0;
    for i in 0..NUM_FRAMES {
        let interp = retimer
            .interpolate_frame_detailed(&fb_frames[i], &fb_frames[i + 1], 0.5)
            .expect("optical flow interpolation");
        assert!(
            !interp.scene_cut_detected,
            "unexpected scene cut at frame {i}"
        );
        checksum = checksum.wrapping_add(interp.frame.data[WIDTH * (HEIGHT / 2) + (WIDTH / 2)] as u64);
    }
    let retime_elapsed = t0.elapsed();
    black_box(checksum);
    let retime_ms_per_frame = (retime_elapsed.as_secs_f64() * 1e3) / (NUM_FRAMES as f64);

    // -----------------------------------------------------------------------
    // Part B: PlanarTracker 2D sub-pixel tracking over 200 frames
    // -----------------------------------------------------------------------
    let frame0 = LumaFrame::new(WIDTH, HEIGHT, &raw_luma_frames[0]).expect("luma frame 0");
    let (cx0, cy0) = true_centers[0];
    let init_box = TrackBox::from_center(cx0, cy0, 20.0, 20.0);
    let mut tracker = PlanarTracker::init(&frame0, init_box, 0, TrackerConfig::default())
        .expect("planar tracker init");

    let t1 = Instant::now();
    let mut tracked_ok = 0usize;
    let mut max_err_px: f32 = 0.0;
    for i in 1..=NUM_FRAMES {
        let frame = LumaFrame::new(WIDTH, HEIGHT, &raw_luma_frames[i]).expect("luma frame");
        let pt = tracker.track_frame(&frame, i as u64);
        if pt.status == TrackStatus::Tracked {
            tracked_ok += 1;
        }
        let (tx, ty) = true_centers[i];
        let err = ((pt.x - tx).powi(2) + (pt.y - ty).powi(2)).sqrt();
        if err > max_err_px {
            max_err_px = err;
        }
        black_box(pt);
    }
    let track_elapsed = t1.elapsed();
    let track_ms_per_frame = (track_elapsed.as_secs_f64() * 1e3) / (NUM_FRAMES as f64);
    let combined_ms_per_frame = retime_ms_per_frame + track_ms_per_frame;

    println!(
        "[bench_splicy_optical_retime_and_motion_track] frames={} ({}x{}) | \
         optical_retime={:.3} ms/frame | planar_track={:.3} ms/frame (locked={}/{}, max_err={:.3} px) | \
         combined={:.3} ms/frame",
        NUM_FRAMES,
        WIDTH,
        HEIGHT,
        retime_ms_per_frame,
        track_ms_per_frame,
        tracked_ok,
        NUM_FRAMES,
        max_err_px,
        combined_ms_per_frame,
    );

    assert_eq!(tracked_ok, NUM_FRAMES, "all synthetic frames should stay tracked");
    assert!(
        max_err_px < 1.5,
        "planar tracker sub-pixel error too large: {:.3} px",
        max_err_px
    );
}

/// Benchmark 3: SplicyStudioSession full end-to-end pipeline over 500 iterations.
#[test]
fn bench_splicy_full_studio_delivery() {
    const ITERATIONS: usize = 500;

    // Pre-build reusable synthetic inputs (SXMG binary, chapters, metadata template).
    let pkg = SxmgPackage::lower_third_preset("StudioLowerThird", 1920, 1080, 30, 1, 150);
    let sxmg_bytes = encode_sxmg_package(&pkg);
    let text_overrides = [
        TextSlotOverride::new("title", "DR. ADA LOVELACE", None),
        TextSlotOverride::new("subtitle", "CHIEF KERNEL ARCHITECT", None),
    ];
    let color_overrides = [ColorSlotOverride {
        slot_id: "accent_bar".to_string(),
        color: RgbaColor::rgba(0, 212, 255, 255),
    }];
    let chapters = vec![
        ChapterMarker {
            timestamp_ms: 0,
            title: "Intro & Ingest".to_string(),
        },
        ChapterMarker {
            timestamp_ms: 10_000,
            title: "Timeline & SXMG Overlay".to_string(),
        },
        ChapterMarker {
            timestamp_ms: 20_000,
            title: "Moan Stem Mastering & Delivery".to_string(),
        },
    ];

    let mut aroll_meta = MediaAssetMeta::video("/media/card_a/A001.mp4", 3840, 2160, 30_000);
    aroll_meta.fps_num = 30;
    aroll_meta.fps_den = 1;
    aroll_meta.bitrate_bps = 150_000_000;
    aroll_meta.camera_make = Some("Sony".to_string());
    aroll_meta.camera_model = Some("FX3".to_string());
    aroll_meta.color_transfer = Some("S-Log3".to_string());
    aroll_meta.color_primaries = Some("S-Gamut3.Cine".to_string());
    aroll_meta.has_speech_track = true;

    let aroll_bytes = b"SONY-FX3-SLOG3-4K-INTERVIEW-RAW-BYTES-BENCH-001";
    let raw_pcm = b"RAW-DIALOGUE-STEM-PCM-BENCH-V1";
    let mastered_pcm = b"MOAN-MASTERED-DIALOGUE-STEM-PCM-BENCH-V1";

    let t0 = Instant::now();
    let mut total_planned_frames: u64 = 0;

    for iter in 0..ITERATIONS {
        let mut session = SplicyStudioSession::new("SexOS Studio Bench", 30, 1);

        // 1. Smart Ingest (SHA-256 dedup + SmartBin + LUT + Proxy)
        let ingest = session.ingest_asset(aroll_meta.clone(), aroll_bytes);

        // 2. Magnetic Timeline placement + ripple trim + SpeedRampCurve
        let v1 = session.timeline.add_track(EditTrackKind::Video, "V1 Primary", true);
        let a1 = session.timeline.add_track(EditTrackKind::Audio, "A1 Dialogue", true);

        let ramp = SpeedRampCurve::new(
            vec![
                SpeedKeyframe::new(0.0, 1.0),
                SpeedKeyframe::new(5.0, 0.5),
                SpeedKeyframe::new(10.0, 1.5),
            ],
            SpeedRampEasing::Smoothstep,
        );
        session
            .place_and_trim(PlaceAndTrimRequest {
                asset_id: ingest.asset_id,
                video_track: v1,
                audio_track: Some(a1),
                timeline_start: 0,
                source_in: 60,
                source_out: 960,
                source_duration: 1080,
                trim_in: Some((15, TrimMode::Ripple)),
                trim_out: Some((15, TrimMode::Ripple)),
                speed_ramp: Some(ramp),
            })
            .expect("place_and_trim");

        // 3. Polyamour SXMG 3D motion-graphics overlay
        session
            .attach_motion_overlay(&sxmg_bytes, 60, &text_overrides, &color_overrides)
            .expect("attach_motion_overlay");

        // 4. Moan SXST v1 stem export + decode + non-destructive relink
        let marker = StemMarker::at_sample(
            1,
            "Intro Cut",
            "Bench dialogue marker",
            frames_to_samples(60, DEFAULT_SAMPLE_RATE_HZ, 30, 1),
            DEFAULT_SAMPLE_RATE_HZ,
            30,
            1,
            false,
        )
        .expect("stem marker");

        let exported = session
            .export_stems_for_moan(
                DEFAULT_SAMPLE_RATE_HZ,
                false,
                LoudnessTarget::YouTube,
                &[TimelineStemExportSpec {
                    track_id: a1,
                    kind: StemTrackKind::Dialogue,
                    export_path: "/stems/dialogue_raw.wav".to_string(),
                    channels: 2,
                    bit_depth: 24,
                    pcm_bytes: raw_pcm,
                    measured_lufs: Some(-18.2),
                    measured_true_peak_dbtp: Some(-2.0),
                }],
                vec![marker],
            )
            .expect("export_stems_for_moan");

        let expected_samples = exported.pack.stems[0].duration_samples;
        let mastered = MasteredStemReturn::from_pcm(
            1,
            "/stems/dialogue_mastered_moan.wav",
            9001 + (iter as u32),
            DEFAULT_SAMPLE_RATE_HZ,
            2,
            expected_samples,
            mastered_pcm,
            Some(-14.0),
            Some(-1.2),
        );
        let relink = session
            .relink_mastered_stems_from_sxst(
                &exported.sxst_bytes,
                &[mastered],
                &RelinkPolicy::default(),
            )
            .expect("relink_mastered_stems_from_sxst");
        assert!(relink.all_relinked());

        // 5. ProjectHealthChecker + DeliveryPreset plan
        let plan = session
            .prepare_delivery(DeliveryRequest {
                preset: DeliveryPreset::YouTube4K60Hdr,
                target: DeliveryTarget::Local { worker_count: 4 },
                chapters: chapters.clone(),
                override_blockers: false,
                ai_job_hint: Some(EditJob::Chapters),
            })
            .expect("prepare_delivery");

        assert_eq!(plan.health_report.status(), HealthStatus::Green);
        assert_eq!(plan.active_motion_overlays, 1);
        assert_eq!(plan.mastered_stems_linked, 1);
        total_planned_frames += black_box(plan.total_frames);
    }

    let elapsed = t0.elapsed();
    let us_per_project = (elapsed.as_secs_f64() * 1e6) / (ITERATIONS as f64);

    println!(
        "[bench_splicy_full_studio_delivery] iterations={} total={:.3} ms ({:.2} µs/project) | \
         total_planned_frames={}",
        ITERATIONS,
        elapsed.as_secs_f64() * 1e3,
        us_per_project,
        total_planned_frames,
    );

    assert_eq!(total_planned_frames, (ITERATIONS as u64) * 900);
}
