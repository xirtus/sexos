// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::mse_buffer::{
    coalesce_ranges, AbrConfig, AbrController, AbrReason, MediaSegment, QualityRung, SourceBuffer,
    SourceBufferError, TimeRange,
};
use sex_web::yt_compat::{
    extract_yt_player_metadata, parse_description_chapters, ConsentBypassHint, MediaHandoffTarget,
    SiteCompatRule, SiteCompatRules, SpaRoutingMode, UserAgentProfile, YtChapter, YtVideoInfo,
};

const MAX_INPUT_LEN: usize = 4096;

const ALL_UA_PROFILES: [UserAgentProfile; 4] = [
    UserAgentProfile::Default,
    UserAgentProfile::DesktopCompat,
    UserAgentProfile::MobileLite,
    UserAgentProfile::MediaPlayer,
];

fn read_u16_le(data: &[u8], offset: usize) -> u16 {
    let b0 = data.get(offset).copied().unwrap_or(0);
    let b1 = data.get(offset + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_u32_le(data: &[u8], offset: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(buf)
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn assert_chapters_invariants(chapters: &[YtChapter]) {
    for ch in chapters {
        assert!(!ch.title.is_empty(), "chapter title must not be empty");
    }
    for w in chapters.windows(2) {
        assert!(
            w[0].start_ms < w[1].start_ms,
            "chapters must be strictly sorted and deduplicated by start_ms: {} >= {}",
            w[0].start_ms,
            w[1].start_ms
        );
    }
}

fn assert_yt_video_info_invariants(info: &YtVideoInfo, max_height_probe: u32) {
    assert!(
        !(info.video_id.is_empty() && info.title.is_empty()),
        "extracted YtVideoInfo must have non-empty video_id or title"
    );
    assert_chapters_invariants(&info.chapters);

    for fmt in &info.formats {
        assert!(!fmt.url.is_empty(), "extracted YtFormat must have non-empty url");
    }
    for cap in &info.captions {
        assert!(
            !cap.base_url.is_empty(),
            "extracted YtCaptionTrack must have non-empty base_url"
        );
        if let Some(found) = info.caption_for_lang(&cap.language_code) {
            assert!(found.language_code.eq_ignore_ascii_case(&cap.language_code));
            if !cap.is_auto_generated {
                assert!(
                    !found.is_auto_generated,
                    "caption_for_lang must prefer human-authored captions over ASR"
                );
            }
        }
    }

    // Only invoke mime-type prefix helpers when MIME types are ASCII (guarding
    // against non-ASCII char-boundary slicing in `starts_with_ignore_ascii_case`).
    if info.formats.iter().all(|f| f.mime_type.is_ascii()) {
        for fmt in &info.formats {
            let _ = fmt.is_video();
            let _ = fmt.is_audio();
            let _ = fmt.codecs();
        }
        if let Some(best_v) = info.best_video_format(max_height_probe) {
            assert!(best_v.is_video());
            assert!(best_v.height.unwrap_or(0) <= max_height_probe);
            for other in info.video_formats() {
                if other.height.unwrap_or(0) <= max_height_probe {
                    let best_key = (
                        best_v.height.unwrap_or(0),
                        best_v.is_adaptive as u8,
                        best_v.bitrate,
                    );
                    let other_key = (
                        other.height.unwrap_or(0),
                        other.is_adaptive as u8,
                        other.bitrate,
                    );
                    assert!(best_key >= other_key);
                }
            }
        }
        if let Some(best_a) = info.best_audio_format() {
            assert!(best_a.is_audio());
            for other in info.audio_formats() {
                assert!(best_a.bitrate >= other.bitrate);
            }
        }
    }
}

fn fuzz_yt_compat_raw(data: &[u8]) {
    let lossy = String::from_utf8_lossy(data);
    let height_probe = u32::from(read_u16_le(data, 0) % 4320);

    // 1. Raw HTML/JSON extraction on arbitrary input.
    if let Some(info) = extract_yt_player_metadata(&lossy) {
        assert_yt_video_info_invariants(&info, height_probe);
    }

    // Also wrap arbitrary bytes in a ytInitialPlayerResponse script envelope.
    let wrapped = format!(
        "<html><script>var ytInitialPlayerResponse = {};</script></html>",
        lossy
    );
    if let Some(info) = extract_yt_player_metadata(&wrapped) {
        assert_yt_video_info_invariants(&info, height_probe);
    }

    // 2. Description chapter parser on arbitrary text.
    let chapters = parse_description_chapters(&lossy);
    assert_chapters_invariants(&chapters);

    // 3. SiteCompatRules::with_defaults() on arbitrary URLs, hosts, and SPA pushState targets.
    let mut rules = SiteCompatRules::with_defaults();
    assert!(!rules.rules().is_empty());

    let _ = rules.match_host(&lossy);
    let _ = rules.resolve_url(&lossy);
    let _ = rules.should_handoff_to_qupid(&lossy);

    let mid = lossy.len() / 2;
    let split_at = floor_char_boundary(&lossy, mid);
    let (left, right) = lossy.split_at(split_at);
    let _ = rules.resolve_spa_push_state(left, right);
    let _ = rules.resolve_spa_push_state("https://www.youtube.com/", right);
    let _ = rules.resolve_spa_push_state("https://m.youtube.com/watch?v=abc", left);

    // Synthesize URLs across known compatible hosts using fuzz suffix bytes.
    let mut safe_suffix = String::with_capacity(48);
    for &b in data.iter().take(48) {
        let ch = match b % 32 {
            0 => '/',
            1 => '?',
            2 => '&',
            3 => '=',
            4 => '#',
            5 => '-',
            6 => '_',
            7 => '.',
            _ => (b'a' + (b % 26)) as char,
        };
        safe_suffix.push(ch);
    }

    for base in [
        "https://www.youtube.com/watch?v=",
        "https://youtu.be/",
        "https://m.youtube.com/shorts/",
        "https://music.youtube.com/watch?v=",
        "https://vimeo.com/",
        "https://www.twitch.tv/videos/",
        "http://sub.youtube.com/embed/",
    ] {
        let candidate = format!("{base}{safe_suffix}&si=track&pp=abc&utm_source=x");
        if let Some(resolved) = rules.resolve_url(&candidate) {
            assert!(!resolved.matched_pattern.is_empty());
            assert!(!resolved.user_agent_header.is_empty());
            assert!(!resolved.rewritten_url.is_empty());
            assert_eq!(
                rules.should_handoff_to_qupid(&candidate),
                resolved.qupid_handoff_ready
            );
        }
    }

    // Exercise adding a custom rule and resolving against it.
    let ua = ALL_UA_PROFILES[(data[0] as usize) % ALL_UA_PROFILES.len()];
    let spa = if (data[0] & 1) == 0 {
        SpaRoutingMode::PushStateNative
    } else {
        SpaRoutingMode::Standard
    };
    let handoff = if (data[0] & 2) == 0 {
        MediaHandoffTarget::QupidNative
    } else {
        MediaHandoffTarget::Inline
    };
    rules.add_rule(SiteCompatRule {
        host_pattern: String::from("*.fuzz-video.example"),
        user_agent: ua,
        consent_bypass: Some(ConsentBypassHint {
            cookie_name: String::from("CONSENT"),
            cookie_value: String::from("YES"),
            dismiss_selector: None,
        }),
        spa_routing: spa,
        media_handoff: handoff,
        skip_heavy_scripts: (data[0] & 4) != 0,
        strip_query_params: vec![String::from("ref"), String::from("si")],
    });
    let custom_url = format!("https://cdn.fuzz-video.example/play?ref=1&id={safe_suffix}");
    let custom_res = rules
        .resolve_url(&custom_url)
        .expect("custom wildcard rule must match");
    assert_eq!(custom_res.user_agent_header, ua.header_value());
    assert!(!custom_res.rewritten_url.contains("ref=1"));
}

fn assert_ranges_sorted_non_overlapping(ranges: &[TimeRange], gap_tolerance_ms: u64) {
    for r in ranges {
        assert!(
            r.start_ms < r.end_ms,
            "buffered range must be non-empty: {:?}",
            r
        );
    }
    for w in ranges.windows(2) {
        assert!(
            w[0].end_ms < w[1].start_ms,
            "buffered ranges must be strictly sorted and non-overlapping: {:?} vs {:?}",
            w[0],
            w[1]
        );
        assert!(
            w[0].end_ms.saturating_add(gap_tolerance_ms) < w[1].start_ms,
            "adjacent ranges within gap tolerance {} were not coalesced: {:?} vs {:?}",
            gap_tolerance_ms,
            w[0],
            w[1]
        );
    }
}

fn assert_source_buffer_invariants(
    buf: &SourceBuffer,
    gap_tolerance_ms: u64,
    probe_times: &[u64],
) {
    assert!(
        buf.buffered_bytes() <= buf.max_bytes(),
        "SourceBuffer exceeded budget: {} > {}",
        buf.buffered_bytes(),
        buf.max_bytes()
    );

    let ranges = buf.buffered_ranges();
    assert_ranges_sorted_non_overlapping(&ranges, gap_tolerance_ms);

    if buf.segment_count() == 0 {
        assert_eq!(buf.buffered_bytes(), 0);
        assert!(ranges.is_empty());
    }

    for &t in probe_times {
        let ahead = buf.buffered_ahead_ms(t);
        let in_range = ranges.iter().find(|r| r.contains(t));
        match in_range {
            Some(r) => assert_eq!(ahead, r.end_ms.saturating_sub(t)),
            None => assert_eq!(ahead, 0),
        }

        if let Some(gap) = buf.next_gap_after(t) {
            assert!(gap.start_ms < gap.end_ms, "gap must be non-empty: {:?}", gap);
            assert!(gap.start_ms >= t, "next_gap_after({}) returned earlier gap {:?}", t, gap);
        }

        if let Some(seg) = buf.segment_at(t) {
            assert!(t >= seg.start_ms && t < seg.end_ms);
        }
    }
}

fn fuzz_mse_source_buffer(data: &[u8]) {
    // Bound max_bytes so allocations stay small and fast during fuzzing (64 B .. 16 KiB).
    let max_bytes = ((read_u16_le(data, 0) as usize) % 16_320) + 64;
    let keep_behind_ms = u64::from(read_u16_le(data, 2)) * 2;
    let gap_tolerance_ms = u64::from(data.get(4).copied().unwrap_or(50));

    let mut buf = SourceBuffer::new(max_bytes, keep_behind_ms).with_gap_tolerance(gap_tolerance_ms);
    let mut raw_ranges = Vec::new();
    let mut cursor = 5usize;
    let max_ops = 96usize;

    for step in 0..max_ops {
        if cursor >= data.len() {
            break;
        }
        let op = data[cursor] % 7;
        cursor += 1;

        let a = u64::from(read_u16_le(data, cursor)) * 10;
        let b = u64::from(read_u16_le(data, cursor + 2)) * 10;
        let playhead = u64::from(read_u16_le(data, cursor + 4)) * 10;
        let extra = data.get(cursor + 6).copied().unwrap_or(0);
        cursor = cursor.saturating_add(7);

        match op {
            0 | 1 | 2 => {
                // append_segment (valid, invalid, or oversized)
                let (start_ms, end_ms) = if (extra & 15) == 0 {
                    // Intentionally exercise invalid time range (`start_ms >= end_ms`).
                    (a.max(b), a.min(b))
                } else {
                    let lo = a.min(b);
                    let hi = lo.saturating_add((b % 8_000).max(10));
                    (lo, hi)
                };
                let seg_bytes = if (extra & 31) == 1 {
                    max_bytes.saturating_add(16)
                } else {
                    (usize::from(extra) * 19).min(max_bytes)
                };
                let quality_id = QualityRung::from_index(usize::from(extra) % 6).height();
                let seg = MediaSegment::new(
                    start_ms,
                    end_ms,
                    quality_id,
                    (extra & 1) == 0,
                    vec![extra; seg_bytes],
                );
                let prev_bytes = buf.buffered_bytes();
                let res = buf.append_segment(seg, playhead);
                match res {
                    Ok(ok) => {
                        assert_eq!(ok.buffered_bytes, buf.buffered_bytes());
                        assert!(ok.buffered_bytes <= max_bytes);
                        raw_ranges.push(TimeRange::new(start_ms, end_ms));
                    }
                    Err(SourceBufferError::InvalidTimeRange) => {
                        assert!(start_ms >= end_ms);
                        assert_eq!(buf.buffered_bytes(), prev_bytes);
                    }
                    Err(SourceBufferError::SegmentExceedsBudget {
                        segment_bytes,
                        max_bytes: mb,
                    }) => {
                        assert_eq!(segment_bytes, seg_bytes);
                        assert_eq!(mb, max_bytes);
                        assert!(seg_bytes > max_bytes);
                        assert_eq!(buf.buffered_bytes(), prev_bytes);
                    }
                    Err(SourceBufferError::QuotaExceeded {
                        needed_bytes,
                        available_bytes,
                    }) => {
                        assert_eq!(needed_bytes, seg_bytes);
                        assert_eq!(available_bytes, max_bytes.saturating_sub(buf.buffered_bytes()));
                        assert!(buf.buffered_bytes() <= max_bytes);
                    }
                }
            }
            3 => {
                // remove_range
                let prev_bytes = buf.buffered_bytes();
                let freed = buf.remove_range(a, b);
                if a >= b {
                    assert_eq!(freed, 0);
                    assert_eq!(buf.buffered_bytes(), prev_bytes);
                } else {
                    assert_eq!(buf.buffered_bytes(), prev_bytes.saturating_sub(freed));
                    assert!(buf.segment_at(a).is_none());
                }
            }
            4 => {
                // evict_behind
                let prev_bytes = buf.buffered_bytes();
                let prev_count = buf.segment_count();
                let (evicted_count, evicted_bytes) = buf.evict_behind(playhead);
                assert_eq!(buf.segment_count(), prev_count.saturating_sub(evicted_count));
                assert_eq!(buf.buffered_bytes(), prev_bytes.saturating_sub(evicted_bytes));
            }
            5 => {
                // set_keep_behind_ms
                buf.set_keep_behind_ms(a);
                assert_eq!(buf.keep_behind_ms(), a);
            }
            _ => {
                // clear
                buf.clear();
                assert_eq!(buf.buffered_bytes(), 0);
                assert_eq!(buf.segment_count(), 0);
                assert!(buf.buffered_ranges().is_empty());
            }
        }

        if step % 4 == 0 {
            assert_source_buffer_invariants(&buf, gap_tolerance_ms, &[0, a, b, playhead, u64::MAX]);
        }
    }

    assert_source_buffer_invariants(&buf, gap_tolerance_ms, &[0, 1_000, 10_000, u64::MAX]);

    // Also fuzz standalone coalesce_ranges directly.
    let coalesced = coalesce_ranges(&raw_ranges, gap_tolerance_ms);
    assert_ranges_sorted_non_overlapping(&coalesced, gap_tolerance_ms);
}

fn fuzz_abr_controller(data: &[u8]) {
    // Verify QualityRung ladder invariants across P360..P2160.
    for (idx, &rung) in QualityRung::ALL.iter().enumerate() {
        assert_eq!(rung.index(), idx);
        assert_eq!(QualityRung::from_index(idx), rung);
        assert!(rung.step_up() >= rung);
        assert!(rung.step_down() <= rung);
        if idx > 0 {
            assert!(rung.height() > QualityRung::ALL[idx - 1].height());
            assert!(
                rung.target_bitrate_bps() > QualityRung::ALL[idx - 1].target_bitrate_bps()
            );
        }
    }

    let initial_rung = QualityRung::from_index(usize::from(data[0]) % QualityRung::ALL.len());
    let max_rung = QualityRung::from_index(
        usize::from(data.get(1).copied().unwrap_or(5)) % QualityRung::ALL.len(),
    );
    let ewma_alpha = (f64::from(data.get(2).copied().unwrap_or(30)) / 100.0).clamp(0.01, 1.0);
    let safety_margin = (f64::from(data.get(3).copied().unwrap_or(80)) / 100.0).clamp(0.1, 1.0);
    let critical_buffer_ms = u64::from(read_u16_le(data, 4)) % 10_000;
    let low_buffer_ms = critical_buffer_ms.saturating_add(u64::from(read_u16_le(data, 6)) % 10_000);
    let upshift_buffer_ms = low_buffer_ms.saturating_add(u64::from(read_u16_le(data, 8)) % 15_000);
    let upshift_hysteresis_samples = u32::from(data.get(10).copied().unwrap_or(3) % 8);

    let cfg = AbrConfig {
        ewma_alpha,
        safety_margin,
        low_buffer_ms,
        critical_buffer_ms,
        upshift_buffer_ms,
        upshift_hysteresis_samples,
        max_rung,
    };

    let mut abr = AbrController::new(initial_rung, cfg);
    assert!(abr.current_rung() <= max_rung);
    assert_eq!(abr.sample_count(), 0);
    assert_eq!(abr.estimated_bandwidth_bps(), 0);

    let mut current_max = max_rung;
    let mut cursor = 11usize;
    let mut expected_samples = 0u64;

    for _ in 0..96 {
        if cursor >= data.len() {
            break;
        }
        let op = data[cursor] % 4;
        cursor += 1;

        match op {
            0 | 1 => {
                // record_sample (including 0-byte / 0-ms edge cases)
                let bytes = (read_u32_le(data, cursor) as usize) % 20_000_000;
                let duration_ms = u64::from(read_u16_le(data, cursor + 4));
                cursor = cursor.saturating_add(6);

                abr.record_sample(bytes, duration_ms);
                if bytes > 0 && duration_ms > 0 {
                    expected_samples += 1;
                }
                assert_eq!(abr.sample_count(), expected_samples);
            }
            2 => {
                // select_quality
                let buffered_ahead_ms = u64::from(read_u16_le(data, cursor)) * 2;
                cursor = cursor.saturating_add(2);

                let prev_rung = abr.current_rung();
                let decision = abr.select_quality(buffered_ahead_ms);
                assert_eq!(decision.selected, abr.current_rung());
                assert_eq!(decision.estimated_bps, abr.estimated_bandwidth_bps());
                assert!(
                    decision.selected <= current_max,
                    "ABR selected {:?} exceeding max_rung {:?}",
                    decision.selected,
                    current_max
                );

                if buffered_ahead_ms <= critical_buffer_ms {
                    assert_eq!(decision.selected, QualityRung::P360);
                    if prev_rung != QualityRung::P360 {
                        assert_eq!(decision.reason, AbrReason::CriticalRebufferPanic);
                    } else {
                        assert_eq!(decision.reason, AbrReason::Hold);
                    }
                } else if decision.reason == AbrReason::Upshift {
                    assert!(decision.selected > prev_rung);
                    assert_eq!(decision.selected, prev_rung.step_up());
                } else if matches!(
                    decision.reason,
                    AbrReason::BandwidthDownshift | AbrReason::RebufferAvoidance
                ) {
                    assert!(decision.selected < prev_rung);
                }
            }
            _ => {
                // set_max_rung
                let new_max = QualityRung::from_index(
                    usize::from(data.get(cursor).copied().unwrap_or(5)) % QualityRung::ALL.len(),
                );
                cursor = cursor.saturating_add(1);
                abr.set_max_rung(new_max);
                current_max = new_max;
                assert!(abr.current_rung() <= current_max);
            }
        }
    }

    // Exercise default controller too.
    let mut default_abr = AbrController::with_defaults();
    let sample_bytes = (read_u32_le(data, 0) as usize) % 10_000_000;
    let sample_ms = u64::from(read_u16_le(data, 4)).max(1);
    default_abr.record_sample(sample_bytes, sample_ms);
    let d = default_abr.select_quality(u64::from(read_u16_le(data, 6)));
    assert_eq!(d.selected, default_abr.current_rung());
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let bounded = &data[..data.len().min(MAX_INPUT_LEN)];
    fuzz_yt_compat_raw(bounded);
    fuzz_mse_source_buffer(bounded);
    fuzz_abr_controller(bounded);
});
