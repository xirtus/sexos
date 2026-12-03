// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

use moan::smpte_sync::{
    ChaseLockConfig, FrameRate, SmpteChaseLock, SmpteTimecode as MoanSmpteTimecode,
};
use moan::stem_exchange::{
    LoudnessStandard, MoanStemSession, StemRole, StemTrack, TimelineMarker,
};
use sex_web::cinema_handoff::{
    decode_cinema_handoff, encode_cinema_handoff, AbrVariant, CinemaChapter, CinemaHandoffPayload,
    HandoffSecurityScope, StreamFormat,
};
use sex_web::media_session::{
    MediaArtwork, MediaMetadata, MediaPositionState, MediaSessionAction, MediaSessionActionDetails,
    MediaSessionHub, PlaybackState, LIVE_DURATION_MS,
};
use splicy::brand_style::RgbaColor;
use splicy::motion_import::{
    encode_sxmg_package, parse_sxmg_header, premultiplied_to_straight_pixel,
    straight_to_premultiplied_pixel, MotionOverlayClip, RgbaFrame, SxmgPackage, TextSlotOverride,
    ZDepthCompositeOp, ZDepthMode,
};
use splicy::smart_ingest::sha256;
use splicy::stem_roundtrip::{
    export_timeline_stems, frames_to_samples, relink_mastered_stems, samples_to_frames,
    LoudnessTarget, MasteredStemReturn, RelinkPolicy, SmpteTimecode as SplicySmpteTimecode,
    StemMarker, StemPack, StemTrackKind, TimelineStemExportSpec,
};
use splicy::timeline_edit::{EditTrackKind, MagneticTimeline};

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

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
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
        self.next_u16() as f32 / 65535.0
    }

    fn next_ident(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 30 {
                0..=25 => (b'a' + (b % 26)) as char,
                26 => '-',
                27 => '_',
                28 => ' ',
                _ => '0',
            };
            s.push(ch);
        }
        s
    }

    fn next_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn fuzz_splicy_stem_roundtrip(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw SXST decode on arbitrary bytes.
    let _ = StemPack::decode_sxst(raw);

    // 2. Re-sign arbitrary payload with valid trailing SHA-256 to penetrate parser fields.
    if raw.len() >= 4 {
        let mut signed = Vec::with_capacity(raw.len() + 36);
        if raw.starts_with(b"SXST") {
            signed.extend_from_slice(raw);
        } else {
            signed.extend_from_slice(b"SXST");
            signed.extend_from_slice(&1u16.to_le_bytes());
            signed.extend_from_slice(&raw[..raw.len().min(512)]);
        }
        let digest = sha256(&signed);
        signed.extend_from_slice(&digest);
        let _ = StemPack::decode_sxst(&signed);
    }

    // 3. Timecode & sample/frame arithmetic edge cases.
    let sr = match cur.next_u8() % 5 {
        0 => 0,
        1 => 44_100,
        2 => 48_000,
        3 => 96_000,
        _ => cur.next_u32(),
    };
    let (fps_num, fps_den) = match cur.next_u8() % 6 {
        0 => (0, 1),
        1 => (24_000, 1_001),
        2 => (24, 1),
        3 => (25, 1),
        4 => (30_000, 1_001),
        _ => (60, 1),
    };
    let drop_frame = cur.next_bool();
    let sample_off = cur.next_u64() % 48_000_000;
    if let Ok(tc) = SplicySmpteTimecode::from_sample_offset(sample_off, sr, fps_num, fps_den, drop_frame) {
        let _ = tc.to_sample_offset(sr);
        let _ = tc.format_smpte();
    }
    let _ = frames_to_samples(cur.next_u32() as u64, sr, fps_num, fps_den);
    let _ = samples_to_frames(sample_off, sr, fps_num, fps_den);
    let _ = StemTrackKind::infer_from_track_name(&cur.next_ident(16));

    // 4. Full timeline export -> SXST encode/decode -> non-destructive relink round-trip.
    let valid_fps_num = if fps_num == 0 { 30 } else { fps_num };
    let valid_fps_den = if fps_den == 0 { 1 } else { fps_den };
    let valid_sr = if sr == 0 { 48_000 } else { sr.clamp(8_000, 192_000) };

    let mut tl = MagneticTimeline::new(valid_fps_num, valid_fps_den);
    let a1 = tl.add_track(EditTrackKind::Audio, "Dialogue", true);
    let a2 = tl.add_track(EditTrackKind::Audio, "Music Bed", false);
    let v1 = tl.add_track(EditTrackKind::Video, "Main Video", true);

    let dur1 = 10 + (cur.next_u8() as u64 % 240);
    let start1 = cur.next_u8() as u64 % 60;
    let _ = tl.add_clip(a1, 1, start1, 0, dur1, dur1 + 30, None);
    let dur2 = 10 + (cur.next_u8() as u64 % 240);
    let _ = tl.add_clip(a2, 2, 0, 0, dur2, dur2 + 30, None);
    let _ = tl.add_clip(v1, 3, 0, 0, dur1, dur1 + 30, None);

    let target = match cur.next_u8() % 3 {
        0 => LoudnessTarget::YouTube,
        1 => LoudnessTarget::Broadcast,
        _ => LoudnessTarget::Custom {
            target_lufs: cur.next_scaled_f32(40.0),
            true_peak_dbtp: cur.next_scaled_f32(12.0),
        },
    };
    let _ = (target.target_lufs(), target.true_peak_dbtp());

    let pcm1 = cur.next_bytes(16);
    let pcm2 = cur.next_bytes(16);
    let specs = [
        TimelineStemExportSpec {
            track_id: a1,
            kind: StemTrackKind::Dialogue,
            export_path: "stems/dialogue.wav".to_string(),
            channels: 2,
            bit_depth: 24,
            pcm_bytes: &pcm1,
            measured_lufs: Some(-18.0),
            measured_true_peak_dbtp: Some(-1.5),
        },
        TimelineStemExportSpec {
            track_id: a2,
            kind: StemTrackKind::Music,
            export_path: "stems/music.wav".to_string(),
            channels: 2,
            bit_depth: 24,
            pcm_bytes: &pcm2,
            measured_lufs: None,
            measured_true_peak_dbtp: None,
        },
    ];
    let mut markers = Vec::new();
    if let Ok(m) = StemMarker::at_sample(
        1,
        "Intro",
        "Cue",
        sample_off % 480_000,
        valid_sr,
        valid_fps_num,
        valid_fps_den,
        drop_frame,
    ) {
        markers.push(m);
    }

    if let Ok(pack) = export_timeline_stems(
        &tl,
        &cur.next_ident(12),
        cur.next_u64(),
        valid_sr,
        drop_frame,
        target,
        &specs,
        markers,
    ) {
        let encoded = pack.encode_sxst();
        if let Ok(decoded) = StemPack::decode_sxst(&encoded) {
            let mut returns = Vec::new();
            for st in &decoded.stems {
                let _ = st.fingerprint_hex();
                let _ = st.kind.as_str();
                if cur.next_u8() % 5 == 0 {
                    // Simulate missing mastered stem.
                    continue;
                }
                let ret_sr = if cur.next_u8() % 7 == 0 {
                    valid_sr.wrapping_add(100)
                } else {
                    st.sample_rate_hz
                };
                let drift = (cur.next_u8() % 16) as u64;
                let ret_dur = if cur.next_bool() {
                    st.duration_samples.saturating_add(drift)
                } else {
                    st.duration_samples.saturating_sub(drift)
                };
                let mastered_pcm = cur.next_bytes(16);
                returns.push(MasteredStemReturn::from_pcm(
                    st.stem_id,
                    "stems/mastered.wav",
                    100 + st.stem_id,
                    ret_sr,
                    st.channels,
                    ret_dur,
                    &mastered_pcm,
                    Some(cur.next_scaled_f32(30.0)),
                    Some(-1.0),
                ));
            }
            let policy = RelinkPolicy {
                max_duration_drift_samples: (cur.next_u8() % 8) as u64,
                allow_duration_mismatch_with_warning: cur.next_bool(),
                loudness_tolerance_lu: cur.next_unit_f32() * 5.0,
            };
            if let Ok(report) = relink_mastered_stems(&mut tl, &decoded, &returns, &policy) {
                let _ = (report.has_warnings(), report.has_rejections(), report.all_relinked());
            }
        }
    }
}

fn fuzz_splicy_motion_import(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw SXMG header decode on arbitrary bytes.
    let _ = parse_sxmg_header(raw);

    // 2. Re-sign arbitrary payload with valid trailing SHA-256 to reach deep SXMG parser.
    if raw.len() >= 4 {
        let mut signed = Vec::with_capacity(raw.len() + 40);
        if raw.starts_with(b"SXMG") {
            signed.extend_from_slice(raw);
        } else {
            signed.extend_from_slice(b"SXMG");
            signed.extend_from_slice(&1u16.to_le_bytes());
            signed.extend_from_slice(&raw[..raw.len().min(512)]);
        }
        let digest = sha256(&signed);
        signed.extend_from_slice(&digest);
        let _ = parse_sxmg_header(&signed);
    }

    // 3. Premultiplied pixel round-trip helpers.
    let px = [cur.next_u8(), cur.next_u8(), cur.next_u8(), cur.next_u8()];
    let pm = straight_to_premultiplied_pixel(px);
    let _ = premultiplied_to_straight_pixel(pm);

    // 4. Lower-third preset -> encode -> import -> overrides -> render -> Z-depth composite.
    let w = 16 + (cur.next_u8() as u32 % 33);
    let h = 16 + (cur.next_u8() as u32 % 33);
    let frame_count = 1 + (cur.next_u8() as u32 % 60);
    let pkg = SxmgPackage::lower_third_preset(&cur.next_ident(12), w, h, 30, 1, frame_count);
    let _ = (pkg.header.has_z_buffer(), pkg.header.is_premultiplied_alpha());
    let encoded = encode_sxmg_package(&pkg);

    let mut clip = match MotionOverlayClip::import_from_sxmg(1, &encoded, cur.next_u8() as u64) {
        Ok(c) => c,
        Err(_) => return,
    };

    let _ = clip.set_text_override(TextSlotOverride {
        slot_id: if cur.next_bool() {
            "title".to_string()
        } else {
            cur.next_ident(8)
        },
        text: cur.next_ident(16),
        color: Some(RgbaColor::rgba(
            cur.next_u8(),
            cur.next_u8(),
            cur.next_u8(),
            cur.next_u8(),
        )),
        scale: cur.next_raw_f32(),
    });
    let _ = clip.set_color_override(
        if cur.next_bool() { "plate_bg" } else { "missing" },
        RgbaColor::rgba(cur.next_u8(), cur.next_u8(), cur.next_u8(), cur.next_u8()),
    );
    clip.z_bias = cur.next_scaled_f32(1.0);
    let _ = clip.resolve_text_slots();
    let _ = clip.resolve_color("accent_bar");
    let _ = clip.local_frame(cur.next_u8() as u64);

    if let Ok(layer) = clip.render_lower_third_layer() {
        let bg_depth = if cur.next_bool() {
            Some(cur.next_unit_f32())
        } else {
            None
        };
        let mut target = RgbaFrame::solid(
            w as usize,
            h as usize,
            RgbaColor::rgba(cur.next_u8(), cur.next_u8(), cur.next_u8(), 255),
            bg_depth,
        );
        let mode = match cur.next_u8() % 4 {
            0 => ZDepthMode::DepthTested,
            1 => ZDepthMode::ForceForeground,
            2 => ZDepthMode::ForceBackground,
            _ => ZDepthMode::SoftDepthRange {
                feather: cur.next_scaled_f32(0.5),
            },
        };
        let op = ZDepthCompositeOp {
            offset_x: (cur.next_i16() % 24) as i32,
            offset_y: (cur.next_i16() % 24) as i32,
            opacity: cur.next_scaled_f32(1.5),
            z_bias: cur.next_scaled_f32(1.0),
            mode,
            default_bg_z: cur.next_unit_f32(),
            write_z_buffer: cur.next_bool(),
        };
        let _ = op.composite(&mut target, &layer);
        let _ = target.pixel((cur.next_u8() as usize) % (w as usize + 2), 0);
    }
}

fn fuzz_moan_smpte_sync(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. FrameRate wire & tag helpers.
    let _ = FrameRate::from_wire_code(cur.next_u8());
    let rate = FrameRate::ALL[(cur.next_u8() as usize) % FrameRate::ALL.len()];
    let _ = (
        rate.nominal_fps(),
        rate.rational_fps(),
        rate.fps_f64(),
        rate.is_drop_frame(),
        rate.separator(),
        rate.frames_per_hour(),
        rate.frames_per_24h(),
        rate.to_wire_code(),
        FrameRate::parse_tag(rate.as_tag()),
    );

    // 2. Parse arbitrary UTF-8 string as SMPTE timecode.
    let s = String::from_utf8_lossy(&raw[..raw.len().min(32)]);
    let _ = MoanSmpteTimecode::parse(&s, rate);
    let _ = FrameRate::parse_tag(&s);

    // 3. Construct, convert, offset, and round-trip DF & NDF timecodes.
    let h = cur.next_u8() % 26;
    let m = cur.next_u8() % 62;
    let sec = cur.next_u8() % 62;
    let f = cur.next_u8() % 64;
    let sr = match cur.next_u8() % 4 {
        0 => 0,
        1 => 44_100,
        2 => 48_000,
        _ => 96_000,
    };

    if let Ok(tc) = MoanSmpteTimecode::new(h, m, sec, f, rate) {
        let canonical = tc.to_string_canonical();
        let parsed = MoanSmpteTimecode::parse(&canonical, rate);
        assert_eq!(parsed, Ok(tc));
        let frame_num = tc.to_frame_number();
        assert_eq!(MoanSmpteTimecode::from_frame_number(frame_num, rate), tc);
        let _ = tc.offset_frames(cur.next_i16() as i64);
        if let Ok(sample) = tc.to_audio_sample(sr) {
            let _ = MoanSmpteTimecode::from_audio_sample(sample, sr, rate);
            let _ = MoanSmpteTimecode::from_audio_sample_with_offset(sample, sr, rate);
        }
        let _ = tc.to_audio_sample_f64(sr);
    }

    let sample_idx = cur.next_u64() % 100_000_000;
    let _ = MoanSmpteTimecode::from_audio_sample_with_offset(sample_idx, sr, FrameRate::Fps2997Drop);

    // 4. SmpteChaseLock PLL updates including jam-sync and lock convergence.
    let cfg = ChaseLockConfig {
        loop_bandwidth_hz: cur.next_raw_f32() as f64,
        damping_ratio: cur.next_raw_f32() as f64,
        max_pull_ratio: cur.next_raw_f32() as f64,
        jam_threshold_samples: (cur.next_u16() as f64).max(1.0),
        lock_tolerance_samples: (cur.next_u8() as f64).max(0.1),
        lock_confirm_blocks: 1 + (cur.next_u8() as u32 % 8),
    };
    let mut lock = SmpteChaseLock::with_config(48_000, rate, cfg);
    let _ = (lock.local_sample(), lock.playback_rate(), lock.state(), lock.frame_rate(), lock.sample_rate());
    let mut master = (cur.next_u16() as f64) * 16.0;
    for step in 0..8 {
        let block = (cur.next_u16() as usize) % 1024;
        if step == 4 && cur.next_bool() {
            // Large seek jump to trigger jam-sync.
            master += 50_000.0;
        } else {
            master += block.max(1) as f64;
        }
        let _ = lock.update(master, block);
    }
    let tc = MoanSmpteTimecode::from_frame_number(cur.next_u32() as u64, rate);
    let _ = lock.update_timecode(tc, 256);
    lock.reset(0.0);
}

fn fuzz_moan_stem_exchange(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw SXST import on arbitrary bytes (must never panic or OOM).
    let _ = MoanStemSession::import_sxst(raw);

    // 2. Also probe with valid SXST magic prefix + raw body.
    if !raw.starts_with(b"SXST") {
        let mut prefixed = Vec::with_capacity(6 + raw.len().min(512));
        prefixed.extend_from_slice(b"SXST");
        prefixed.extend_from_slice(&1u16.to_le_bytes());
        prefixed.extend_from_slice(&raw[..raw.len().min(512)]);
        let _ = MoanStemSession::import_sxst(&prefixed);
    }

    // 3. Structured session encode -> import -> mix -> master round-trip (bounded).
    let rate = FrameRate::ALL[(cur.next_u8() as usize) % FrameRate::ALL.len()];
    let start_tc = MoanSmpteTimecode::zero(rate);
    let standard = match cur.next_u8() % 4 {
        0 => LoudnessStandard::YouTubeNeg14,
        1 => LoudnessStandard::BroadcastNeg23,
        2 => LoudnessStandard::AppleNeg16,
        _ => LoudnessStandard::Custom(cur.next_raw_f32()),
    };
    let mut session = MoanStemSession::new(cur.next_ident(12), 48_000, start_tc, standard);
    session.add_marker(TimelineMarker {
        id: 1,
        name: cur.next_ident(10),
        timecode: start_tc,
        sample_offset: 0,
        color_hex: cur.next_u32() & 0x00ff_ffff,
    });

    let stem_count = 1 + (cur.next_u8() as usize % 3);
    let frame_count = (cur.next_u8() as usize) % 48;
    for idx in 0..stem_count {
        let mut left = Vec::with_capacity(frame_count);
        let mut right = Vec::with_capacity(frame_count);
        for _ in 0..frame_count {
            left.push(cur.next_scaled_f32(1.0));
            right.push(cur.next_scaled_f32(1.0));
        }
        let role = match cur.next_u8() % 8 {
            0 => StemRole::Dialogue,
            1 => StemRole::Music,
            2 => StemRole::Sfx,
            3 => StemRole::Ambience,
            4 => StemRole::Foley,
            5 => StemRole::Narration,
            6 => StemRole::Master,
            _ => StemRole::Custom(cur.next_ident(8)),
        };
        let mut track = StemTrack::new(idx as u32 + 1, cur.next_ident(8), role, start_tc, left, right);
        track.gain_db = cur.next_scaled_f32(18.0);
        track.pan = cur.next_scaled_f32(1.5);
        track.muted = cur.next_u8() % 5 == 0;
        session.add_stem(track);
    }

    if let Ok(bytes) = session.encode_sxst() {
        if let Ok(decoded) = MoanStemSession::import_sxst(&bytes) {
            let _ = decoded.render_stereo_mix();
            if let Ok(mastered) = decoded.export_mastered_sxst() {
                let _ = mastered.manifest.to_manifest_text();
                let _ = MoanStemSession::import_sxst(&mastered.sxst_bytes);
            }
        }
    }
}

fn fuzz_sex_web_cinema_handoff(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw SXCH decode on arbitrary bytes.
    let _ = decode_cinema_handoff(raw);

    // 2. Re-checksummed SXCH packet to reach deep field/security parsing.
    if raw.len() >= 8 {
        let mut pkt = Vec::with_capacity(raw.len().min(1024) + 12);
        if raw.starts_with(b"SXCH") {
            pkt.extend_from_slice(&raw[..raw.len().min(1024)]);
        } else {
            pkt.extend_from_slice(b"SXCH");
            pkt.push(1); // version 1
            pkt.push(raw[0] & 0x3f); // valid flag mask
            pkt.push(raw[1] % 3); // StreamFormat
            pkt.push(0); // reserved
            pkt.extend_from_slice(&raw[2..raw.len().min(512)]);
        }
        let crc = fnv1a_32(&pkt);
        pkt.extend_from_slice(&crc.to_le_bytes());
        let _ = decode_cinema_handoff(&pkt);
    }

    // 3. Security scope validation on arbitrary URLs/origins/referrers/tokens.
    let arb_url = String::from_utf8_lossy(&raw[..raw.len().min(64)]);
    let _ = HandoffSecurityScope::for_stream_url(&arb_url);
    let arb_scope = HandoffSecurityScope::new(
        arb_url.as_ref(),
        if cur.next_bool() { Some(arb_url.to_string()) } else { None },
        if cur.next_bool() { Some(cur.next_ident(12)) } else { None },
    );
    let _ = arb_scope.validate_for_stream(&arb_url);

    // 4. Valid + mutated structured CinemaHandoffPayload encode/decode round-trip.
    let host_pool = [
        "https://video.example.com/live/master.m3u8",
        "http://media.local:8080/dash/manifest.mpd",
        "https://cdn.example.org/movie.mp4",
        "javascript:alert(1)",
        "file:///etc/passwd",
    ];
    let stream_url = host_pool[(cur.next_u8() as usize) % host_pool.len()];
    let fmt = match cur.next_u8() % 3 {
        0 => StreamFormat::Hls,
        1 => StreamFormat::Dash,
        _ => StreamFormat::Progressive,
    };
    let pos_ms = cur.next_u32() as u64;
    if let Ok(mut payload) = CinemaHandoffPayload::new(stream_url, fmt, pos_ms) {
        payload.title = cur.next_ident(16);
        payload.duration_ms = if cur.next_bool() {
            Some(pos_ms.saturating_add(cur.next_u32() as u64))
        } else {
            None
        };
        payload.playback_rate_milli = match cur.next_u8() % 4 {
            0 => 0,
            1 => 500,
            2 => 1000,
            _ => 1500,
        };
        if cur.next_bool() {
            payload.abr_variant = Some(AbrVariant::new(
                cur.next_u16() as u32,
                1920,
                1080,
                5_000_000,
                "avc1.640028",
            ));
        }
        if cur.next_bool() {
            payload.active_subtitle_track = Some("en".to_string());
        }
        if cur.next_bool() {
            payload.active_audio_track = Some("orig".to_string());
        }
        let ch_count = (cur.next_u8() as usize) % 4;
        for i in 0..ch_count {
            payload.chapters.push(CinemaChapter::new(
                cur.next_ident(10),
                (i as u64) * 30_000,
            ));
        }
        if cur.next_bool() {
            payload.security_scope.referrer = Some(stream_url.to_string());
        }
        if cur.next_bool() {
            payload.security_scope.cookie_token = Some("sess=abc123".to_string());
        }

        let _ = payload.to_media_position_state(cur.next_u64());
        if let Ok(encoded) = encode_cinema_handoff(&payload) {
            let decoded = CinemaHandoffPayload::decode(&encoded)
                .expect("valid SXCH payload must round-trip cleanly");
            assert_eq!(decoded, payload);
        }
    }
}

fn fuzz_sex_web_media_session(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Token parsers & artwork size parser on arbitrary strings.
    let s = String::from_utf8_lossy(&raw[..raw.len().min(48)]);
    let _ = PlaybackState::parse(&s);
    let _ = MediaSessionAction::parse(&s);
    let arb_art = MediaArtwork::new("https://cdn.example.com/art.png", s.as_ref(), "image/png");
    let _ = (arb_art.parsed_sizes(), arb_art.is_vector());

    // 2. Multi-tab MediaSessionHub state machine.
    let mut hub = MediaSessionHub::new();
    let mut now_ms = cur.next_u32() as u64;
    let ops = 1 + (cur.next_u8() as usize % 24);
    for _ in 0..ops {
        let tab_id = 1 + (cur.next_u8() as u64 % 5);
        now_ms = now_ms.saturating_add(cur.next_u16() as u64);
        match cur.next_u8() % 7 {
            0 => {
                let state = match cur.next_u8() % 3 {
                    0 => PlaybackState::None,
                    1 => PlaybackState::Playing,
                    _ => PlaybackState::Paused,
                };
                hub.set_tab_playback_state(tab_id, state, now_ms);
            }
            1 => {
                let sess = hub.get_or_create_session(tab_id);
                let meta = MediaMetadata::new(
                    cur.next_ident(12),
                    cur.next_ident(10),
                    cur.next_ident(10),
                    vec![
                        MediaArtwork::new("https://ex/96.png", "96x96 192x192", "image/png"),
                        MediaArtwork::new("https://ex/vec.svg", "any", "image/svg+xml"),
                        arb_art.clone(),
                    ],
                );
                sess.set_metadata(Some(meta));
            }
            2 => {
                let dur = if cur.next_bool() {
                    LIVE_DURATION_MS
                } else {
                    cur.next_u32() as u64
                };
                let pos = cur.next_u32() as u64;
                let rate = cur.next_u16() as u32;
                let sess = hub.get_or_create_session(tab_id);
                if let Ok(ps) = MediaPositionState::new(dur, pos, rate, now_ms) {
                    let _ = ps.snapshot_at(sess.playback_state(), now_ms.saturating_add(500));
                    let _ = sess.set_position_state(Some(ps));
                } else {
                    let _ = sess.set_position_state(None);
                }
            }
            3 => {
                let action = MediaSessionAction::ALL
                    [(cur.next_u8() as usize) % MediaSessionAction::COUNT];
                let handler = if cur.next_bool() {
                    Some(cur.next_u16() as u64)
                } else {
                    None
                };
                let sess = hub.get_or_create_session(tab_id);
                sess.set_action_handler(action, handler);
                let _ = sess.supported_actions();
            }
            4 => {
                let details = match cur.next_u8() % 4 {
                    0 => MediaSessionActionDetails::simple(
                        MediaSessionAction::ALL
                            [(cur.next_u8() as usize) % MediaSessionAction::COUNT],
                    ),
                    1 => MediaSessionActionDetails::seek_backward(Some(cur.next_u16() as u64)),
                    2 => MediaSessionActionDetails::seek_forward(None),
                    _ => MediaSessionActionDetails::seek_to(cur.next_u32() as u64, cur.next_bool()),
                };
                let _ = details.effective_seek_offset_ms();
                let _ = hub.dispatch_os_action(details);
            }
            5 => {
                let _ = hub.active_position_ms(now_ms);
                let _ = hub.active_artwork(
                    1 + (cur.next_u16() as u32 % 512),
                    50 + (cur.next_u8() as u32),
                );
                let _ = (hub.active_tab(), hub.session_count());
            }
            _ => {
                hub.unregister_tab(tab_id);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 7 {
        0 => fuzz_splicy_stem_roundtrip(data, &mut cur),
        1 => fuzz_splicy_motion_import(data, &mut cur),
        2 => fuzz_moan_smpte_sync(data, &mut cur),
        3 => fuzz_moan_stem_exchange(data, &mut cur),
        4 => fuzz_sex_web_cinema_handoff(data, &mut cur),
        5 => fuzz_sex_web_media_session(data, &mut cur),
        _ => {
            fuzz_splicy_stem_roundtrip(data, &mut cur);
            fuzz_splicy_motion_import(data, &mut cur);
            fuzz_moan_smpte_sync(data, &mut cur);
            fuzz_moan_stem_exchange(data, &mut cur);
            fuzz_sex_web_cinema_handoff(data, &mut cur);
            fuzz_sex_web_media_session(data, &mut cur);
        }
    }
});
