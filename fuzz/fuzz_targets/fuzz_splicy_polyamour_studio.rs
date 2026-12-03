// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use moan::mastering_chain::{
    DitherBitDepth, GlueCompressorConfig, LimiterConfig, MasteringChain, MasteringConfig,
    MasteringPreset, MidSideImagerConfig, TiltEqConfig,
};
use moan::project_template::{SessionTemplate, TemplateKind, TimeSignature};
use moan::stem_exchange::LoudnessStandard;
use moan::studio_pipeline::MoanStudioSession;
use splicy::editorial::ChapterMarker;
use splicy::export_presets::{
    estimate_output_file_size, format_bytes_human, validate_youtube_chapters, AudioCodec,
    ColorTransfer, ContainerFormat, DeliveryLoudness, DeliveryPreset, ExportSpec, Resolution,
    VideoCodec,
};
use splicy::project_health::{
    ClipEffectStatus, HealthClip, HealthTrack, ProjectHealthChecker, ProjectHealthConfig,
    ProjectMediaAsset, ProjectSnapshot,
};
use splicy::proxy::FrameRate;
use splicy::smart_ingest::MediaAssetMeta;
use splicy::stem_roundtrip::RelinkPolicy;
use splicy::studio_pipeline::{
    DeliveryRequest, DeliveryTarget, PlaceAndTrimRequest, SplicyStudioSession,
};
use splicy::timeline_edit::{EditTrackKind, TrimMode};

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

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        (self.next_i16() as f32 / 32768.0) * scale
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

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }
}

fn pick_splicy_fps(b: u8) -> FrameRate {
    match b % 5 {
        0 => FrameRate::FPS_24,
        1 => FrameRate::FPS_25,
        2 => FrameRate::FPS_30,
        3 => FrameRate::FPS_60,
        _ => FrameRate {
            num: 24_000,
            den: 1001,
        },
    }
}

fn fuzz_splicy_export_presets(c: &mut ByteCursor<'_>) {
    let duration_ms = c.next_u64();
    for preset in DeliveryPreset::BUILTIN_PRESETS {
        let _ = preset.label();
        let spec = preset.spec();
        let _ = spec.validate();
        let est = preset.estimate_file_size(duration_ms);
        let _ = est.total_target_mb();
        let _ = est.total_max_mb();
        let _ = format_bytes_human(est.total_target_bytes);
    }

    let video_codec = match c.next_u8() % 5 {
        0 => None,
        1 => Some(VideoCodec::H264),
        2 => Some(VideoCodec::Hevc10Bit),
        3 => Some(VideoCodec::Av1),
        _ => Some(VideoCodec::ProRes422Hq),
    };
    let audio_codec = match c.next_u8() % 4 {
        0 => AudioCodec::Aac,
        1 => AudioCodec::Opus,
        2 => AudioCodec::Pcm24Bit,
        _ => AudioCodec::Mp3,
    };
    let container = match c.next_u8() % 5 {
        0 => ContainerFormat::Mp4,
        1 => ContainerFormat::Mov,
        2 => ContainerFormat::WebM,
        3 => ContainerFormat::M4a,
        _ => ContainerFormat::Mp3,
    };
    let color_transfer = match c.next_u8() % 4 {
        0 => ColorTransfer::Rec709,
        1 => ColorTransfer::PqHdr10,
        2 => ColorTransfer::Hlg,
        _ => ColorTransfer::None,
    };
    let loudness = match c.next_u8() % 4 {
        0 => DeliveryLoudness::Streaming14Lufs,
        1 => DeliveryLoudness::Podcast16Lufs,
        2 => DeliveryLoudness::Broadcast23Lufs,
        _ => DeliveryLoudness::Custom {
            target_lufs: c.next_raw_f32(),
            true_peak_dbtp: c.next_raw_f32(),
        },
    };
    let custom_spec = ExportSpec {
        resolution: if c.next_bool() {
            Some(Resolution {
                width: c.next_u16() as u32,
                height: c.next_u16() as u32,
            })
        } else {
            None
        },
        fps: if c.next_bool() {
            Some(pick_splicy_fps(c.next_u8()))
        } else {
            None
        },
        video_codec,
        audio_codec,
        container,
        video_target_bitrate_bps: c.next_u32() as u64,
        video_max_bitrate_bps: c.next_u32() as u64,
        audio_bitrate_bps: c.next_u32() as u64,
        audio_sample_rate_hz: c.next_u32(),
        audio_channels: c.next_u8(),
        color_transfer,
        loudness,
    };
    let _ = custom_spec.is_audio_only();
    let _ = custom_spec.total_target_bitrate_bps();
    let _ = custom_spec.total_max_bitrate_bps();
    let _ = custom_spec.validate();
    let est = estimate_output_file_size(&custom_spec, duration_ms);
    let _ = format_bytes_human(est.total_max_bytes);

    let chap_count = (c.next_u8() % 8) as usize;
    let mut chapters = Vec::with_capacity(chap_count);
    let mut t_ms = 0u64;
    for i in 0..chap_count {
        if i > 0 {
            t_ms = t_ms.saturating_add((c.next_u16() as u64) * 5);
        } else if c.next_bool() {
            t_ms = c.next_u16() as u64;
        }
        chapters.push(ChapterMarker {
            timestamp_ms: t_ms,
            title: c.next_string(24),
        });
    }
    let total_opt = if c.next_bool() {
        Some(c.next_u32() as u64)
    } else {
        None
    };
    let _ = validate_youtube_chapters(&chapters, total_opt);
}

fn fuzz_splicy_project_health(c: &mut ByteCursor<'_>) {
    // 1. Measure true peak on arbitrary stereo PCM frames
    let pcm_len = (c.next_u8() % 48) as usize;
    let mut pcm = Vec::with_capacity(pcm_len);
    for i in 0..pcm_len {
        let (l, r) = if (i & 7) == 0 {
            (c.next_raw_f32(), c.next_raw_f32())
        } else {
            (c.next_scaled_f32(2.0), c.next_scaled_f32(2.0))
        };
        pcm.push([l, r]);
    }
    let _ = ProjectHealthChecker::measure_pcm_true_peak_dbtp(&pcm);

    // 2. Build arbitrary ProjectSnapshot & run ProjectHealthChecker::inspect
    let cfg = ProjectHealthConfig {
        true_peak_ceiling_dbtp: c.next_scaled_f32(12.0) - 6.0,
        black_flash_min_frames: (c.next_u8() % 4) as u64,
        black_flash_max_frames: (c.next_u8() % 8) as u64,
    };
    let checker = ProjectHealthChecker::new(cfg);

    let asset_count = (c.next_u8() % 4) as usize + 1;
    let mut assets = Vec::with_capacity(asset_count);
    for i in 0..asset_count {
        assets.push(ProjectMediaAsset {
            media_id: i as u32 + 1,
            path: c.next_string(24),
            online: c.next_bool(),
            proxy_active: c.next_bool(),
            native_fps: if c.next_bool() {
                Some(pick_splicy_fps(c.next_u8()))
            } else {
                None
            },
        });
    }

    let track_count = (c.next_u8() % 4) as usize + 1;
    let mut tracks = Vec::with_capacity(track_count);
    for t in 0..track_count {
        let clip_count = (c.next_u8() % 5) as usize;
        let mut clips = Vec::with_capacity(clip_count);
        for cl in 0..clip_count {
            let start = c.next_i16() as i64;
            let end = start.saturating_add(c.next_i16() as i64);
            let eff_count = (c.next_u8() % 3) as usize;
            let mut effects = Vec::with_capacity(eff_count);
            for _ in 0..eff_count {
                effects.push(ClipEffectStatus {
                    name: c.next_string(16),
                    heavy: c.next_bool(),
                    rendered: c.next_bool(),
                });
            }
            clips.push(HealthClip {
                id: (t * 16 + cl + 1) as u64,
                media_id: (c.next_u8() % (asset_count as u8 + 2)) as u32,
                start_frame: start,
                end_frame: end,
                source_fps: if c.next_bool() {
                    Some(pick_splicy_fps(c.next_u8()))
                } else {
                    None
                },
                measured_true_peak_dbtp: if c.next_bool() {
                    Some(c.next_raw_f32())
                } else {
                    None
                },
                effects,
            });
        }
        tracks.push(HealthTrack {
            id: (t + 1) as u32,
            kind: if c.next_bool() {
                EditTrackKind::Video
            } else {
                EditTrackKind::Audio
            },
            name: c.next_string(16),
            muted: c.next_bool(),
            clips,
            measured_true_peak_dbtp: if c.next_bool() {
                Some(c.next_raw_f32())
            } else {
                None
            },
        });
    }

    let snapshot = ProjectSnapshot {
        project_fps: pick_splicy_fps(c.next_u8()),
        assets,
        tracks,
    };
    let report = checker.inspect(&snapshot);
    let _ = report.status();
    let _ = report.can_export();
    let _ = report.is_green();
    let _ = report.blocker_count();
    let _ = report.warning_count();
    let _ = report.info_count();
    let _ = report.blockers().len();
    let _ = report.warnings().len();
    let _ = report.infos().len();
}

fn fuzz_splicy_studio_pipeline(c: &mut ByteCursor<'_>) {
    let fps = pick_splicy_fps(c.next_u8());
    let mut session = SplicyStudioSession::new("fuzz_project", fps.num as u32, fps.den as u32);

    let v_track = session.timeline.add_track(EditTrackKind::Video, "V1", true);
    let a_track = session.timeline.add_track(EditTrackKind::Audio, "A1", false);

    let meta = MediaAssetMeta {
        path: format!("/media/{}.mov", c.next_string(16)),
        width: ((c.next_u8() % 4) as u32 + 1) * 960,
        height: ((c.next_u8() % 4) as u32 + 1) * 540,
        fps_num: fps.num as u32,
        fps_den: fps.den as u32,
        duration_ms: (c.next_u16() as u64).max(500),
        bitrate_bps: ((c.next_u8() as u64) + 1) * 5_000_000,
        has_video: true,
        has_audio: c.next_bool(),
        has_alpha: c.next_bool(),
        is_still_image: false,
        camera_make: if c.next_bool() {
            Some("Sony".to_string())
        } else {
            None
        },
        camera_model: None,
        color_transfer: if c.next_bool() {
            Some("S-Log3".to_string())
        } else {
            None
        },
        color_primaries: None,
        codec: Some("h265".to_string()),
        bit_depth: if c.next_bool() { 10 } else { 8 },
        multicam_group: None,
        camera_angle: None,
        has_speech_track: c.next_bool(),
        tags: vec!["fuzz".to_string()],
    };
    let content = c.next_bytes(64);
    let ingested = session.ingest_asset(meta.clone(), content);
    // Test deduplication path
    let _ = session.ingest_asset(meta, content);

    let _ = session.set_asset_online(ingested.asset_id, c.next_bool());
    let _ = session.set_asset_proxy_active(ingested.asset_id, c.next_bool());
    let _ = session.set_asset_online(ingested.asset_id, true);

    let trim_mode = match c.next_u8() % 5 {
        0 => TrimMode::Standard,
        1 => TrimMode::Ripple,
        2 => TrimMode::Roll,
        3 => TrimMode::Slip,
        _ => TrimMode::Slide,
    };
    let req = PlaceAndTrimRequest {
        asset_id: ingested.asset_id,
        video_track: v_track,
        audio_track: if c.next_bool() { Some(a_track) } else { None },
        timeline_start: (c.next_u8() % 64) as u64,
        source_in: (c.next_u8() % 16) as u64,
        source_out: ((c.next_u8() % 96) as u64).max(20),
        source_duration: 240,
        trim_in: if c.next_bool() {
            Some(((c.next_i16() % 32) as i64, trim_mode))
        } else {
            None
        },
        trim_out: if c.next_bool() {
            Some(((c.next_i16() % 32) as i64, trim_mode))
        } else {
            None
        },
        speed_ramp: None,
    };
    if let Ok(placed) = session.place_and_trim(req) {
        session.set_clip_true_peak_dbtp(placed.video_clip_id, c.next_scaled_f32(6.0) - 2.0);
        session.add_clip_effect_status(
            placed.video_clip_id,
            ClipEffectStatus {
                name: "ColorGrade".to_string(),
                heavy: c.next_bool(),
                rendered: c.next_bool(),
            },
        );
    }
    session.set_track_true_peak_dbtp(a_track, c.next_scaled_f32(6.0) - 2.0);
    let _ = session.run_health_check();

    // Fuzz raw SXST binary relink decoding
    let sxst_raw = c.next_bytes(128);
    let _ = session.relink_mastered_stems_from_sxst(sxst_raw, &[], &RelinkPolicy::default());

    let preset =
        DeliveryPreset::BUILTIN_PRESETS[(c.next_u8() as usize) % DeliveryPreset::BUILTIN_PRESETS.len()];
    let target = if c.next_bool() {
        DeliveryTarget::Local {
            worker_count: (c.next_u8() % 4) as usize + 1,
        }
    } else {
        DeliveryTarget::X9RemoteOffload {
            node_id: "x9-render-0".to_string(),
            chunk_frames: ((c.next_u8() % 32) as u64).max(1),
            max_parallel_chunks: (c.next_u8() % 4) as usize + 1,
        }
    };
    let delivery_req = DeliveryRequest {
        preset,
        target,
        chapters: Vec::new(),
        override_blockers: c.next_bool(),
        ai_job_hint: None,
    };
    let _ = session.prepare_delivery(delivery_req);
}

fn pick_mastering_preset(b: u8) -> MasteringPreset {
    match b % 5 {
        0 => MasteringPreset::Transparent,
        1 => MasteringPreset::ClubLoud,
        2 => MasteringPreset::RockGlue,
        3 => MasteringPreset::BroadcastVoice,
        _ => MasteringPreset::FilmDynamic,
    }
}

fn fuzz_moan_mastering_and_templates(c: &mut ByteCursor<'_>) {
    // 1. MasteringChain with presets + arbitrary raw configs
    let sr = match c.next_u8() % 4 {
        0 => 48_000.0,
        1 => 44_100.0,
        2 => 8_000.0,
        _ => -100.0,
    };
    let mut chain = MasteringChain::from_preset(sr, pick_mastering_preset(c.next_u8()));
    let custom_cfg = MasteringConfig {
        tilt_eq: TiltEqConfig {
            enabled: c.next_bool(),
            tilt_db: c.next_scaled_f32(12.0),
            pivot_hz: c.next_raw_f32(),
        },
        compressor: GlueCompressorConfig {
            enabled: c.next_bool(),
            threshold_db: c.next_scaled_f32(48.0) - 24.0,
            ratio: c.next_unit_f32() * 25.0,
            knee_db: c.next_unit_f32() * 30.0,
            attack_ms: c.next_unit_f32() * 120.0,
            release_ms: c.next_unit_f32() * 1200.0,
            makeup_db: c.next_scaled_f32(24.0),
        },
        imager: MidSideImagerConfig {
            enabled: c.next_bool(),
            width: c.next_unit_f32() * 3.0,
            mono_bass_hz: c.next_unit_f32() * 500.0,
        },
        limiter: LimiterConfig {
            enabled: c.next_bool(),
            ceiling_dbtp: c.next_scaled_f32(12.0) - 6.0,
            lookahead_ms: c.next_unit_f32() * 25.0,
            release_ms: c.next_unit_f32() * 600.0,
        },
        dither: match c.next_u8() % 3 {
            0 => DitherBitDepth::Off,
            1 => DitherBitDepth::Bit16,
            _ => DitherBitDepth::Bit24,
        },
    };
    chain.set_config(custom_cfg);
    let _ = chain.config();
    let _ = chain.latency_samples();

    let frames = (c.next_u8() % 64) as usize + 8;
    for i in 0..frames {
        let (l, r) = if (i & 7) == 0 {
            (c.next_raw_f32(), c.next_raw_f32())
        } else {
            (c.next_scaled_f32(4.0), c.next_scaled_f32(4.0))
        };
        let (ol, or) = chain.process_sample(l, r);
        let _ = (ol, or);
    }
    let _ = chain.meters();
    chain.reset();

    // 2. SessionTemplate across all TemplateKind variants + invalid mutations
    let kind = TemplateKind::ALL[(c.next_u8() as usize) % TemplateKind::ALL.len()];
    let _ = kind.display_name();
    let _ = kind.description();
    let loudness = match c.next_u8() % 4 {
        0 => LoudnessStandard::YouTubeNeg14,
        1 => LoudnessStandard::AppleNeg16,
        2 => LoudnessStandard::BroadcastNeg23,
        _ => LoudnessStandard::Custom(c.next_scaled_f32(30.0) - 10.0),
    };
    let mut tmpl = SessionTemplate::from_kind(kind)
        .with_title(&c.next_string(24))
        .with_bpm(c.next_raw_f32())
        .with_time_signature(TimeSignature {
            numerator: c.next_u8() % 20,
            denominator: c.next_u8() % 20,
        })
        .with_mastering_preset(pick_mastering_preset(c.next_u8()))
        .with_loudness_target(loudness);
    let _ = tmpl.target_lufs();
    let _ = tmpl.ceiling_dbtp();
    let _ = tmpl.validate();
    let _ = tmpl.build_mastering_chain(48_000.0);

    // Mutate to exercise validation error paths
    if c.next_bool() {
        tmpl.bpm = c.next_raw_f32();
    }
    if c.next_bool() {
        tmpl.tracks.clear();
    }
    let _ = tmpl.validate();
}

fn fuzz_moan_studio_pipeline(c: &mut ByteCursor<'_>) {
    let kind = TemplateKind::ALL[(c.next_u8() as usize) % TemplateKind::ALL.len()];
    let sr = if c.next_bool() { 48_000 } else { 44_100 };
    let Ok(mut session) = MoanStudioSession::from_kind(kind, sr) else {
        return;
    };

    session.set_bpm(30.0 + c.next_unit_f32() * 270.0);
    session.set_reverb_send_level(c.next_unit_f32());
    session.set_mastering_preset(pick_mastering_preset(c.next_u8()));

    let note_count = (c.next_u8() % 4) as usize + 1;
    for _ in 0..note_count {
        let pitch = c.next_u8() & 0x7f;
        let vel = (c.next_u8() & 0x7f).max(1);
        session.arp_note_on(pitch, vel);
    }

    let block_len = ((c.next_u8() % 48) as usize + 16).min(64);
    let mut out_l = vec![0.0f32; block_len];
    let mut out_r = vec![0.0f32; block_len];
    let _ = session.render_block(&mut out_l, &mut out_r);
    let _ = session.mastering_meters();
    let _ = session.lufs_reading();
    let _ = session.current_timecode();
    let _ = session.chase_to_sample(c.next_u32() as f64, block_len);

    // Fuzz raw SXST binary stem import (arbitrary bytes)
    let _ = session.import_splicy_stems(c.remaining());

    // Fuzz mastered stem export with small buffer
    let _ = session.export_mastered_stems(out_l, out_r, Some(LoudnessStandard::YouTubeNeg14));
    session.arp_clear();
    session.reset_transport();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut c = ByteCursor::new(data);
    let mode = c.next_u8();
    match mode % 5 {
        0 => fuzz_splicy_export_presets(&mut c),
        1 => fuzz_splicy_project_health(&mut c),
        2 => fuzz_splicy_studio_pipeline(&mut c),
        3 => fuzz_moan_mastering_and_templates(&mut c),
        _ => fuzz_moan_studio_pipeline(&mut c),
    }
});
