// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use splicy::ai_router::{
    parse_markdown_skill, AiModelRouter, EditJob, ModelEndpoint, SkillRegistry,
};
use splicy::beat_voice::{detect_beats, BeatDetectorConfig};
use splicy::brand_style::{
    BrandPalette, BrandStyle, CaptionPosition, CaptionStyle, FontSpec, ProjectStyleState,
    RgbaColor, SfxStingerRef, TransitionKind, TransitionSpec,
};
use splicy::color_grade::ColorGrade;
use splicy::editorial::{RemoteEditOp, X9EditDeltaPacket, X9PacketError};
use splicy::hdr_log::{
    normalize_hdr_log_rgb, normalize_rgba8_in_place, CinematicLook, ColorProfile, HdrLogConfig,
    ToneMapper,
};
use splicy::multicam::{switch_multicam, CameraTrack, FrameEnergy, MultiCamConfig};

const MAX_INPUT_LEN: usize = 8192;

const ALL_PROFILES: [ColorProfile; 6] = [
    ColorProfile::IphoneHlg,
    ColorProfile::DolbyPq,
    ColorProfile::AppleLog,
    ColorProfile::SonySLog3,
    ColorProfile::CanonCLog3,
    ColorProfile::PanasonicVLog,
];

const ALL_TONE_MAPPERS: [ToneMapper; 2] = [ToneMapper::AcesFilmic, ToneMapper::Reinhard];

const ALL_LOOKS: [Option<CinematicLook>; 6] = [
    None,
    Some(CinematicLook::TealOrange),
    Some(CinematicLook::CleanDocumentary),
    Some(CinematicLook::WarmFilm),
    Some(CinematicLook::NoirMono),
    Some(CinematicLook::VibrantSocial),
];

const ALL_TRANSITIONS: [TransitionKind; 6] = [
    TransitionKind::Cut,
    TransitionKind::CrossDissolve,
    TransitionKind::DipToBlack,
    TransitionKind::SlideLeft,
    TransitionKind::WipeRight,
    TransitionKind::WhipPan,
];

const ALL_CAPTION_POS: [CaptionPosition; 4] = [
    CaptionPosition::Top,
    CaptionPosition::Center,
    CaptionPosition::Bottom,
    CaptionPosition::LowerThird,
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

fn read_f32_le(data: &[u8], offset: usize) -> f32 {
    f32::from_le_bytes(read_u32_le(data, offset).to_le_bytes())
}

fn finite_f32(data: &[u8], offset: usize, scale: f32) -> f32 {
    let raw = i16::from_le_bytes([
        data.get(offset).copied().unwrap_or(0),
        data.get(offset + 1).copied().unwrap_or(0),
    ]);
    (raw as f32 / 32768.0) * scale
}

fn fuzz_markdown_skill(data: &[u8], text: &str) {
    // 1. Direct untrusted markdown input.
    if let Ok(skill) = parse_markdown_skill(text) {
        assert!(!skill.name.is_empty());
        assert!(!skill.trigger.is_empty());
        assert!(!skill.steps.is_empty());

        let mut router = AiModelRouter::scarlet_default();
        router.local_only = (data[0] & 1) != 0;
        let job = skill.job.unwrap_or(EditJob::RoughCut);
        let _ = router.resolve_with_skill_hint(job, skill.model.as_deref());
        if let Some(m) = skill.model.as_deref() {
            let _ = ModelEndpoint::parse_spec(m);
        }

        let mut reg = SkillRegistry::with_builtins();
        reg.register(skill.clone());
        assert!(reg.get_by_trigger(&skill.trigger).is_some());
    }

    // 2. Synthesized frontmatter envelope wrapping arbitrary fuzz text so the
    //    frontmatter key/value and step parsers get deep coverage.
    let clean_name: String = text
        .chars()
        .filter(|c| !c.is_control() && *c != '\n' && *c != '\r')
        .take(32)
        .collect();
    let name = if clean_name.trim().is_empty() {
        "FuzzSkill"
    } else {
        clean_name.as_str()
    };
    let wrapped = format!(
        "---\nname: \"{name}\"\ntrigger: /fuzz-pass\nmodel: zebra/fuzz-v1\njob: rough_cut\ndescription: {name}\n---\n1. {text}\n"
    );
    let _ = parse_markdown_skill(&wrapped);
}

fn fuzz_brand_style(data: &[u8], text: &str) {
    // 1. Untrusted deserialize + re-serialize round-trip.
    if let Ok(parsed) = BrandStyle::deserialize(text) {
        let reserialized = parsed.serialize();
        let reparsed = BrandStyle::deserialize(&reserialized)
            .expect("re-serialized BrandStyle must deserialize");
        assert_eq!(parsed.name, reparsed.name);
        assert_eq!(parsed.version, reparsed.version);
        assert_eq!(parsed.palette, reparsed.palette);
        assert_eq!(parsed.font, reparsed.font);
        assert_eq!(parsed.transition, reparsed.transition);
        assert_eq!(parsed.captions, reparsed.captions);
        assert_eq!(parsed.stingers.len(), reparsed.stingers.len());
    }

    // 2. Synthesized BrandStyle -> serialize -> deserialize exact round-trip.
    let b = |i: usize| data.get(i).copied().unwrap_or(0);
    let safe_str: String = text
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    let name = if safe_str.trim().is_empty() {
        "Fuzz Brand".to_string()
    } else {
        safe_str.clone()
    };
    let family = if safe_str.trim().is_empty() {
        "Inter".to_string()
    } else {
        safe_str
    };

    let mut grade = ColorGrade::default();
    grade.exposure_ev = finite_f32(data, 0, 4.0);
    grade.contrast = finite_f32(data, 2, 2.0);
    grade.saturation = finite_f32(data, 4, 2.0);
    grade.temperature = finite_f32(data, 6, 1.0);
    grade.lift = [
        finite_f32(data, 8, 1.0),
        finite_f32(data, 10, 1.0),
        finite_f32(data, 12, 1.0),
    ];
    grade.gamma = [
        finite_f32(data, 14, 1.0),
        finite_f32(data, 16, 1.0),
        finite_f32(data, 18, 1.0),
    ];
    grade.gain = [
        finite_f32(data, 20, 2.0),
        finite_f32(data, 22, 2.0),
        finite_f32(data, 24, 2.0),
    ];

    let style = BrandStyle {
        name,
        version: u32::from(b(0)).max(1),
        palette: BrandPalette {
            primary: RgbaColor::rgba(b(1), b(2), b(3), b(4)),
            secondary: RgbaColor::rgba(b(5), b(6), b(7), b(8)),
            accent: RgbaColor::rgba(b(9), b(10), b(11), b(12)),
            background: RgbaColor::rgba(b(13), b(14), b(15), b(16)),
            text: RgbaColor::rgba(b(17), b(18), b(19), b(20)),
        },
        font: FontSpec {
            family,
            weight: u16::from(b(21)).saturating_mul(4).clamp(100, 900),
            italic: (b(22) & 1) != 0,
        },
        transition: TransitionSpec {
            kind: ALL_TRANSITIONS[usize::from(b(23)) % ALL_TRANSITIONS.len()],
            duration_ms: u32::from(read_u16_le(data, 24)),
        },
        captions: CaptionStyle {
            position: ALL_CAPTION_POS[usize::from(b(26)) % ALL_CAPTION_POS.len()],
            font_size_px: read_u16_le(data, 27).clamp(12, 144),
            highlight_active_word: (b(29) & 1) != 0,
            highlight_color: RgbaColor::rgba(b(30), b(31), b(32), b(33)),
            box_opacity_pct: b(34) % 101,
            max_chars_per_line: (b(35) % 80).max(8),
        },
        stingers: vec![SfxStingerRef {
            id: format!("sfx_{}", b(36)),
            trigger: format!("on_cut|{}", b(37)),
            gain_db: finite_f32(data, 38, 12.0),
        }],
        color_grade: grade,
    };

    let encoded = style.serialize();
    let decoded = BrandStyle::deserialize(&encoded)
        .expect("canonical BrandStyle::serialize must round-trip");
    assert_eq!(style, decoded);

    let mut project = ProjectStyleState::default();
    let report = decoded.apply_to_project(&mut project);
    assert_eq!(report.brand_name, decoded.name);
    assert_eq!(report.stingers_attached, decoded.stingers.len());
}

fn fuzz_x9_delta_packet(data: &[u8], text: &str) {
    // 1. Direct untrusted wire bytes.
    if let Ok(pkt) = X9EditDeltaPacket::decode(data) {
        let reencoded = pkt.encode();
        let reparsed = X9EditDeltaPacket::decode(&reencoded)
            .expect("re-encoded X9EditDeltaPacket must decode");
        assert_eq!(pkt, reparsed);
    }

    // 2. Synthesized valid packet -> encode -> decode round-trip + CRC tamper check.
    let b = |i: usize| data.get(i).copied().unwrap_or(0);
    let snippet: String = text.chars().take(48).collect();
    let pkt = X9EditDeltaPacket {
        project_id: u64::from(read_u32_le(data, 0)),
        base_revision: u64::from(read_u16_le(data, 4)),
        target_revision: u64::from(read_u16_le(data, 4)).saturating_add(1),
        ops: vec![
            RemoteEditOp::CutRange {
                media_id: u32::from(b(6)),
                start_ms: u64::from(read_u16_le(data, 7)),
                end_ms: u64::from(read_u16_le(data, 9)),
            },
            RemoteEditOp::ApplyBrandStyle {
                style_name: snippet.clone(),
            },
            RemoteEditOp::AddNote {
                media_id: u32::from(b(11)),
                timestamp_ms: u64::from(read_u16_le(data, 12)),
                text: snippet.clone(),
            },
            RemoteEditOp::SetChapter {
                timestamp_ms: u64::from(read_u16_le(data, 14)),
                title: snippet,
            },
            RemoteEditOp::UpdateCrop {
                frame_index: u32::from(b(16)),
                x: read_u16_le(data, 17),
                y: read_u16_le(data, 19),
                width: read_u16_le(data, 21),
                height: read_u16_le(data, 23),
            },
        ],
    };

    let wire = pkt.encode();
    let decoded = X9EditDeltaPacket::decode(&wire).expect("valid X9 packet must decode");
    assert_eq!(pkt, decoded);

    // Flipping any byte in the payload must trigger ChecksumMismatch.
    let mut tampered = wire;
    let idx = usize::from(b(0)) % (tampered.len() - 4);
    tampered[idx] ^= 0x01;
    assert!(matches!(
        X9EditDeltaPacket::decode(&tampered),
        Err(X9PacketError::ChecksumMismatch { .. })
    ));
}

fn fuzz_multicam(data: &[u8]) {
    let b = |i: usize| data.get(i).copied().unwrap_or(0);
    // Cover invalid (0, 1, 9) and valid (2..=8) camera counts.
    let num_cams = usize::from(b(0) % 10);
    let num_frames = usize::from(b(1) % 65);
    let frame_duration_ms = match b(2) % 5 {
        0 => 0,
        1 => 50,
        2 => 100,
        3 => 250,
        _ => 1_000,
    };

    let mut tracks = Vec::with_capacity(num_cams);
    let mut cursor = 3usize;
    for cam in 0..num_cams {
        let cam_id = if (b(2) & 0x80) != 0 && cam == 1 {
            0 // Occasionally exercise duplicate camera ID validation
        } else {
            cam as u8
        };
        let mut frames = Vec::with_capacity(num_frames);
        for _ in 0..num_frames {
            let raw_db = data.get(cursor).copied().unwrap_or(0);
            cursor = (cursor + 1) % data.len();
            let rms_db = if raw_db == 255 {
                f32::NAN
            } else if raw_db == 254 {
                f32::NEG_INFINITY
            } else {
                -120.0 + (raw_db as f32) * 0.5
            };
            let vad_active = (raw_db & 1) != 0;
            frames.push(FrameEnergy::new(rms_db, vad_active));
        }
        tracks.push(CameraTrack::new(cam_id, format!("Cam{cam_id}"), frames));
    }

    let wide_camera_id = if (b(2) & 0x40) != 0 && num_cams > 0 {
        Some((b(3) % (num_cams as u8 + 1)) as u8)
    } else {
        None
    };

    let cfg = MultiCamConfig {
        frame_duration_ms,
        wide_camera_id,
        margin_db: finite_f32(data, 4, 24.0),
        speech_threshold_db: -60.0 + (b(6) as f32) * 0.25,
        min_hold_ms: u64::from(read_u16_le(data, 7)),
        crosstalk_margin_db: finite_f32(data, 9, 20.0),
        crosstalk_trigger_ms: u64::from(read_u16_le(data, 11)),
        monologue_max_ms: u64::from(read_u16_le(data, 13)),
        reaction_shot_ms: u64::from(read_u16_le(data, 15)),
    };

    if let Ok(cuts) = switch_multicam(&tracks, &cfg) {
        assert!(!cuts.is_empty());
        let total_ms = (num_frames as u64).saturating_mul(frame_duration_ms);
        assert_eq!(cuts.first().unwrap().start_ms, 0);
        assert_eq!(cuts.last().unwrap().end_ms, total_ms);
        for win in cuts.windows(2) {
            assert_eq!(
                win[0].end_ms, win[1].start_ms,
                "multicam cuts must be contiguous"
            );
            assert!(win[0].start_ms < win[0].end_ms);
        }
    }
}

fn fuzz_beat_detector(data: &[u8]) {
    let sample_rates = [0u32, 8_000, 16_000, 22_050, 44_100, 48_000];
    let sample_rate = sample_rates[usize::from(data[0]) % sample_rates.len()];

    let cfg = BeatDetectorConfig {
        hop_ms: u32::from(data.get(1).copied().unwrap_or(10) % 40),
        window_ms: u32::from(data.get(2).copied().unwrap_or(20) % 80),
        min_bpm: 40.0 + f32::from(data.get(3).copied().unwrap_or(20) % 60),
        max_bpm: 100.0 + f32::from(data.get(4).copied().unwrap_or(80) % 120),
        flux_threshold_mult: 0.5 + f32::from(data.get(5).copied().unwrap_or(16)) * 0.1,
        min_onset_gap_ms: u64::from(data.get(6).copied().unwrap_or(180)),
    };

    // Build bounded mono f32 PCM buffer (up to 1024 samples), injecting NaN/Inf edge cases.
    let pcm_slice = &data[..data.len().min(2048)];
    let mut samples = Vec::with_capacity(pcm_slice.len() / 2);
    for chunk in pcm_slice.chunks_exact(2) {
        let raw = i16::from_le_bytes([chunk[0], chunk[1]]);
        let s = match raw {
            i16::MAX => f32::NAN,
            i16::MIN => f32::INFINITY,
            _ => raw as f32 / 32768.0,
        };
        samples.push(s);
    }

    let analysis = detect_beats(&samples, sample_rate, &cfg);
    assert!(analysis.bpm.is_finite() && analysis.bpm >= 0.0);
    assert!(
        analysis.confidence.is_finite()
            && analysis.confidence >= 0.0
            && analysis.confidence <= 1.0001
    );
    for win in analysis.onsets_ms.windows(2) {
        assert!(win[0] <= win[1], "onsets must be non-decreasing");
    }
    for win in analysis.beat_grid_ms.windows(2) {
        assert!(win[0] <= win[1], "beat grid must be non-decreasing");
    }
}

fn fuzz_hdr_log(data: &[u8]) {
    for chunk in data.chunks(16).take(32) {
        let b = |i: usize| chunk.get(i).copied().unwrap_or(0);
        let profile = ALL_PROFILES[usize::from(b(0)) % ALL_PROFILES.len()];
        let tone_mapper = ALL_TONE_MAPPERS[usize::from(b(1)) % ALL_TONE_MAPPERS.len()];
        let look = ALL_LOOKS[usize::from(b(2)) % ALL_LOOKS.len()];

        let rgb = [
            read_f32_le(chunk, 3),
            read_f32_le(chunk, 7),
            read_f32_le(chunk, 11),
        ];
        let exposure_ev = match b(15) % 4 {
            0 => finite_f32(chunk, 0, 12.0),
            1 => f32::NAN,
            2 => f32::INFINITY,
            _ => f32::NEG_INFINITY,
        };
        let look_intensity = read_f32_le(chunk, 4);

        let cfg = HdrLogConfig {
            profile,
            tone_mapper,
            exposure_ev,
            look,
            look_intensity,
        };

        let out = normalize_hdr_log_rgb(rgb, &cfg);
        for ch in out {
            assert!(
                ch.is_finite() && (0.0..=1.0).contains(&ch),
                "normalize_hdr_log_rgb must return finite RGB in [0, 1], got {out:?} for rgb={rgb:?} cfg={cfg:?}"
            );
        }
    }

    // Exercise RGBA8 in-place normalization and verify alpha preservation.
    let rgba_len = (data.len().min(256) / 4) * 4;
    if rgba_len >= 4 {
        let mut rgba = data[..rgba_len].to_vec();
        let alphas: Vec<u8> = rgba.chunks_exact(4).map(|px| px[3]).collect();
        let cfg = HdrLogConfig {
            profile: ALL_PROFILES[usize::from(data[0]) % ALL_PROFILES.len()],
            tone_mapper: ALL_TONE_MAPPERS[usize::from(data[1]) % ALL_TONE_MAPPERS.len()],
            exposure_ev: finite_f32(data, 2, 6.0),
            look: ALL_LOOKS[usize::from(data[3]) % ALL_LOOKS.len()],
            look_intensity: 0.75,
        };
        normalize_rgba8_in_place(&mut rgba, &cfg);
        for (px, orig_a) in rgba.chunks_exact(4).zip(alphas) {
            assert_eq!(px[3], orig_a, "alpha channel must be preserved");
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let text = String::from_utf8_lossy(data);
    fuzz_markdown_skill(data, &text);
    fuzz_brand_style(data, &text);
    fuzz_x9_delta_packet(data, &text);
    fuzz_multicam(data);
    fuzz_beat_detector(data);
    fuzz_hdr_log(data);
});
