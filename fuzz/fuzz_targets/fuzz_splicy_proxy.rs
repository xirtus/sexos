// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use splicy::proxy::{
    align_macroblock_16, compute_proxy_dimensions, estimate_bitrate_bps, estimate_storage_bytes,
    ConformMode, FrameRate, FrameRateConformer, MediaSource, ProxyCodec, ProxyPlanner, ProxyScale,
    ProxyStatus, RenderPurpose, MACROBLOCK_ALIGN,
};
use splicy::waveform::{
    PeakBucket, WaveformCacheConfig, WaveformMipmap, WaveformPeakCache, MAX_MIP_LEVELS,
};

const STANDARD_RATES: [FrameRate; 8] = [
    FrameRate::FPS_23_976,
    FrameRate::FPS_24,
    FrameRate::FPS_25,
    FrameRate::FPS_29_97,
    FrameRate::FPS_30,
    FrameRate::FPS_50,
    FrameRate::FPS_59_94,
    FrameRate::FPS_60,
];

/// 10 hours in microseconds (`36_000 * 1_000_000`).
const TEN_HOURS_US: i64 = 36_000_000_000;
/// 10 hours at 120 fps = 4,320,000 frames.
const TEN_HOURS_MAX_FRAMES: u64 = 4_320_000;

fn pick_frame_rate(tag: u8, num_lo: u8, num_hi: u8, den_lo: u8) -> FrameRate {
    if tag & 1 == 0 {
        STANDARD_RATES[(tag as usize >> 1) % STANDARD_RATES.len()]
    } else {
        // Bounded positive rational (num in 1..=65536, den in 1..=1001) so u128
        // intermediates stay well below overflow while covering exotic rates.
        let num = u64::from(u16::from_le_bytes([num_lo, num_hi])).max(1);
        let den = (u64::from(den_lo) % 1001).max(1);
        FrameRate::new(num, den).expect("non-zero num and den")
    }
}

fn pick_scale(b: u8) -> ProxyScale {
    match b % 3 {
        0 => ProxyScale::Auto,
        1 => ProxyScale::Half,
        _ => ProxyScale::Quarter,
    }
}

fn pick_codec(b: u8) -> ProxyCodec {
    match b % 4 {
        0 => ProxyCodec::ProResProxy,
        1 => ProxyCodec::DnxhdLb,
        2 => ProxyCodec::H264Intra,
        _ => ProxyCodec::HevcProxy,
    }
}

fn pick_status(b: u8) -> ProxyStatus {
    match b % 4 {
        0 => ProxyStatus::Missing,
        1 => ProxyStatus::Generating,
        2 => ProxyStatus::Ready,
        _ => ProxyStatus::OfflineOriginal,
    }
}

fn pick_purpose(b: u8) -> RenderPurpose {
    match b % 3 {
        0 => RenderPurpose::Playback,
        1 => RenderPurpose::Scrubbing,
        _ => RenderPurpose::Export,
    }
}

fn fuzz_proxy_and_conformer(data: &[u8]) {
    // Zero numerator / denominator must always be rejected.
    assert!(FrameRate::new(0, 1).is_none());
    assert!(FrameRate::new(1, 0).is_none());
    assert!(FrameRate::new(0, 0).is_none());

    let mut planner = ProxyPlanner::new(
        pick_scale(data[0]),
        pick_codec(data.get(1).copied().unwrap_or(0)),
        (data.get(2).copied().unwrap_or(1) & 1) != 0,
    );

    for (idx, chunk) in data.chunks(12).take(32).enumerate() {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);

        // Arbitrary resolutions up to 16K (0..=16384), including 0 and odd sizes.
        let raw_w = u32::from(u16::from_le_bytes([b(0), b(1)])) % 16_385;
        let raw_h = u32::from(u16::from_le_bytes([b(2), b(3)])) % 16_385;
        let scale = pick_scale(b(4));
        let codec = pick_codec(b(5));

        let aligned_w = align_macroblock_16(raw_w);
        assert!(aligned_w >= MACROBLOCK_ALIGN && aligned_w % MACROBLOCK_ALIGN == 0);
        let (pw, ph) = compute_proxy_dimensions(raw_w, raw_h, scale);
        assert!(pw >= MACROBLOCK_ALIGN && pw % MACROBLOCK_ALIGN == 0);
        assert!(ph >= MACROBLOCK_ALIGN && ph % MACROBLOCK_ALIGN == 0);

        let src_fps = pick_frame_rate(b(6), b(7), b(8), b(9));
        let tl_fps = pick_frame_rate(b(10), b(11), b(0), b(4));

        // Duration spans negative edge cases, 0, and up to 10h+.
        let duration_us: i64 = if b(5) & 0x80 != 0 {
            -i64::from(u16::from_le_bytes([b(1), b(2)]))
        } else {
            let secs = u64::from(u16::from_le_bytes([b(1), b(2)])) % 36_001;
            let frac = u64::from(b(3)) * 3_900;
            ((secs * 1_000_000) + frac).min(TEN_HOURS_US as u64) as i64
        };

        let bps = estimate_bitrate_bps(pw, ph, src_fps, codec);
        assert!(bps >= 1, "positive dimensions/fps must produce >= 1 bps");
        let bytes = estimate_storage_bytes(bps, duration_us);
        if duration_us <= 0 {
            assert_eq!(bytes, 0, "non-positive duration must estimate 0 bytes");
        }

        let clip_id = u32::from(b(4) % 8);
        let plan = planner.register_clip(
            clip_id,
            raw_w,
            raw_h,
            src_fps,
            duration_us,
            if idx % 2 == 0 { Some(scale) } else { None },
            if idx % 3 == 0 { Some(codec) } else { None },
        );
        assert_eq!(plan.proxy_width, pw);
        assert_eq!(plan.proxy_height, ph);
        assert!(plan.proxy_width % MACROBLOCK_ALIGN == 0);
        assert!(plan.proxy_height % MACROBLOCK_ALIGN == 0);
        let _ = plan.pixel_reduction_x100();

        let status = pick_status(b(6));
        assert!(planner.set_status(clip_id, status));

        // Playback-vs-export routing invariants.
        let export_src = planner.source_for(clip_id, RenderPurpose::Export);
        if status == ProxyStatus::OfflineOriginal {
            assert_eq!(export_src, MediaSource::Proxy);
        } else {
            assert_eq!(
                export_src,
                MediaSource::Original,
                "Export must always prefer Original unless OfflineOriginal"
            );
        }
        let purpose = pick_purpose(b(7));
        let chosen = planner.source_for(clip_id, purpose);
        if status == ProxyStatus::OfflineOriginal {
            assert_eq!(chosen, MediaSource::Proxy);
        }
        let _ = planner.total_estimated_bytes();

        // Exact rational frame-rate conformer across timelines up to 10h.
        let conf = FrameRateConformer::new(src_fps, tl_fps);
        let (rnum, rden) = conf.ratio();
        assert!(rnum > 0 && rden > 0, "conformer ratio must be positive");
        assert_eq!(conf.is_exact_match(), src_fps == tl_fps);

        let frame_a = (u64::from(u32::from_le_bytes([b(0), b(1), b(2), b(3)]))
            % (TEN_HOURS_MAX_FRAMES + 1))
            .min(TEN_HOURS_MAX_FRAMES);
        let ten_h_frame = tl_fps.frames_in_seconds(36_000).min(TEN_HOURS_MAX_FRAMES);

        for f in [0u64, 1, frame_a, ten_h_frame] {
            let floor = conf.timeline_to_source_floor(f);
            let nearest = conf.timeline_to_source_nearest(f);
            let exact = conf.timeline_to_source_exact(f);

            assert_eq!(conf.map_frame(f, ConformMode::Floor), floor);
            assert_eq!(conf.map_frame(f, ConformMode::Nearest), nearest);
            assert_eq!(exact.source_frame, floor);
            assert_eq!(exact.remainder_den, rden);
            assert!(exact.remainder_num < exact.remainder_den);
            assert!(nearest >= floor && nearest <= floor.saturating_add(1));

            // Monotonicity check.
            let next_floor = conf.timeline_to_source_floor(f.saturating_add(1));
            assert!(next_floor >= floor, "conformer floor mapping must be monotonic");

            // Inverse mapping + timestamp round-trip checks (no div-by-zero/panic).
            let _ = conf.source_to_timeline_floor(floor);
            let _ = conf.source_to_timeline_nearest(nearest);
            let us = tl_fps.frame_to_micros(f);
            let _ = tl_fps.frame_to_micros_nearest(f);
            let _ = tl_fps.micros_to_frame(us);
        }
    }
}

fn fuzz_waveform_and_cache(data: &[u8]) {
    // Build a bounded stereo PCM buffer from the fuzz input (up to 1024 frames).
    let pcm_bytes = &data[..data.len().min(4096)];
    let mut pcm: Vec<[i16; 2]> = Vec::with_capacity(pcm_bytes.len() / 4);
    for frame in pcm_bytes.chunks_exact(4) {
        let l = i16::from_le_bytes([frame[0], frame[1]]);
        let r = i16::from_le_bytes([frame[2], frame[3]]);
        pcm.push([l, r]);
    }

    let sample_rates = [0u32, 8_000, 22_050, 44_100, 48_000, 96_000, 192_000];
    let sample_rate = sample_rates[(data[0] as usize) % sample_rates.len()];
    let base_spb = usize::from(data.get(1).copied().unwrap_or(0)) % 257;

    let mip = WaveformMipmap::from_pcm(&pcm, sample_rate, base_spb);
    assert!(mip.levels.len() <= MAX_MIP_LEVELS);
    for level in &mip.levels {
        assert!(level.samples_per_bucket >= 1);
        for bucket in &level.buckets {
            assert!(
                bucket.min <= bucket.max,
                "PeakBucket invariant violated: min {} > max {}",
                bucket.min,
                bucket.max
            );
        }
    }

    let mut out: Vec<PeakBucket> = Vec::new();
    for chunk in data.chunks(8).take(16) {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);
        let cols = usize::from(b(0)) % 129;
        let s0 = usize::from(u16::from_le_bytes([b(1), b(2)]));
        let s1 = usize::from(u16::from_le_bytes([b(3), b(4)]));
        mip.query_samples(s0, s1, cols, &mut out);
        assert_eq!(out.len(), cols);
        for bk in &out {
            assert!(bk.min <= bk.max);
        }

        let from_us = i64::from(i16::from_le_bytes([b(5), b(6)])) * 1_000;
        let to_us = i64::from(i16::from_le_bytes([b(7), b(1)])) * 1_000;
        mip.query_range(from_us, to_us, cols, &mut out);
        assert_eq!(out.len(), cols);
        for bk in &out {
            assert!(bk.min <= bk.max);
        }
    }

    // Exercise WaveformPeakCache LRU & byte-budget invariants.
    let max_entries = usize::from(data.get(2).copied().unwrap_or(4)) % 9;
    let max_bytes = usize::from(u16::from_le_bytes([
        data.get(3).copied().unwrap_or(64),
        data.get(4).copied().unwrap_or(1),
    ]));
    let mut cache = WaveformPeakCache::new(WaveformCacheConfig {
        max_entries,
        max_bytes,
    });

    for chunk in data.chunks(5).take(32) {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);
        let op = b(0) % 6;
        let media_id = u32::from(b(1) % 8);
        match op {
            0 | 1 => {
                let sr = sample_rates[(b(2) as usize) % sample_rates.len()];
                let spb = usize::from(b(3) % 64);
                let slice_len = usize::from(b(4)).min(pcm.len());
                let _ = cache.insert_pcm(media_id, sr, spb, &pcm[..slice_len]);
            }
            2 => {
                let _ = cache.get(media_id);
            }
            3 => {
                let cols = usize::from(b(2) % 65);
                let from_us = i64::from(b(3)) * 10_000;
                let to_us = i64::from(b(4)) * 10_000;
                let hit = cache.query(media_id, from_us, to_us, cols, &mut out);
                if hit {
                    assert_eq!(out.len(), cols);
                } else {
                    assert!(out.is_empty());
                }
            }
            4 => {
                cache.set_low_memory_mode((b(2) & 1) != 0);
            }
            _ => {
                if b(2) & 1 == 0 {
                    cache.evict_media(media_id);
                } else {
                    cache.resize(WaveformCacheConfig {
                        max_entries: usize::from(b(3) % 8),
                        max_bytes: usize::from(b(4)) * 64,
                    });
                }
            }
        }

        assert_eq!(cache.is_empty(), cache.len() == 0);
        assert!(
            cache.len() <= cache.config.max_entries,
            "WaveformPeakCache exceeded max_entries: {} > {}",
            cache.len(),
            cache.config.max_entries
        );
        assert!(
            cache.total_bytes <= cache.config.max_bytes,
            "WaveformPeakCache exceeded max_bytes: {} > {}",
            cache.total_bytes,
            cache.config.max_bytes
        );
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 16_384 {
        return;
    }
    fuzz_proxy_and_conformer(data);
    fuzz_waveform_and_cache(data);
});
