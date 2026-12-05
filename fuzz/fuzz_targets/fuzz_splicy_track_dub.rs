// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use splicy::dub_lipsync::{
    align_dub_segment, map_phoneme_to_viseme, CoarticulationConfig, DubProject, DubSegment,
    DubTrack, PhonemeEvent, VisemeCurve, VisemeId, VisemeSample,
};
use splicy::motion_track::{
    compute_stabilization_offsets, parabolic_peak_offset, rgba8_to_luma, smooth_track_path,
    LumaFrame, PinAttachment, PlanarTracker, SmoothingMode, TrackBox, TrackPoint, TrackStatus,
    TrackerConfig,
};

const MAX_INPUT_LEN: usize = 8192;

const SAMPLE_PHONEMES: [&str; 24] = [
    "SIL", "SP", "P", "B", "M", "F", "V", "TH", "DH", "T", "D", "N", "K", "G", "CH", "SH", "S",
    "Z", "R", "AA1", "IY0", "OW2", "θ", "tʃ",
];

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

    fn next_raw_f64(&mut self) -> f64 {
        f64::from_bits(self.next_u64())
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
                _ => 'A',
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

fn fuzz_motion_track(cur: &mut ByteCursor<'_>) {
    // 1. Exercise rgba8_to_luma on both valid and edge/invalid dimensions.
    let rgba_w = (cur.next_u8() as usize) % 12;
    let rgba_h = (cur.next_u8() as usize) % 12;
    let rgba_len = (cur.next_u8() as usize) % 128;
    let rgba_buf = cur.next_bytes(rgba_len);
    let _ = rgba8_to_luma(&rgba_buf, rgba_w, rgba_h);

    // 2. Construct a small valid luma frame (8..=28 x 8..=28) and test stride/sampling.
    let w = 8 + (cur.next_u8() as usize % 21);
    let h = 8 + (cur.next_u8() as usize % 21);
    let extra_stride = (cur.next_u8() as usize) % 5;
    let stride = w + extra_stride;
    let frame0_buf = cur.next_bytes(stride * h);

    // Also test invalid LumaFrame constructions.
    let _ = LumaFrame::new(0, h, &frame0_buf);
    let _ = LumaFrame::new(w, 0, &frame0_buf);
    let _ = LumaFrame::with_stride(w, h, w.saturating_sub(1), &frame0_buf);
    if !frame0_buf.is_empty() {
        let _ = LumaFrame::new(w, h, &frame0_buf[..frame0_buf.len() / 2]);
    }

    let frame0 = match LumaFrame::with_stride(w, h, stride, &frame0_buf) {
        Ok(f) => f,
        Err(_) => return,
    };

    // Exercise pixel/bilinear sampling with arbitrary coords (including negative & raw floats).
    let _ = frame0.get_clamped(cur.next_i16() as isize, cur.next_i16() as isize);
    let _ = frame0.sample_bilinear(cur.next_scaled_f32(64.0), cur.next_scaled_f32(64.0));
    let _ = frame0.sample_bilinear(cur.next_raw_f32(), cur.next_raw_f32());

    // 3. Exercise TrackBox helpers & PlanarTracker initialization (valid + invalid).
    let raw_box = TrackBox::new(
        cur.next_scaled_f32(40.0),
        cur.next_scaled_f32(40.0),
        cur.next_scaled_f32(40.0),
        cur.next_scaled_f32(40.0),
    );
    let _ = raw_box.center();
    let _ = raw_box.translated(cur.next_scaled_f32(10.0), cur.next_scaled_f32(10.0));
    let _ = raw_box.clamp_to_bounds(w, h);

    let cfg = TrackerConfig {
        search_radius: 1 + (cur.next_u8() as usize % 10),
        coarse_refine_radius: 1 + (cur.next_u8() as usize % 4),
        occlusion_confidence_threshold: cur.next_unit_f32(),
        drift_max_jump_px: 1.0 + cur.next_unit_f32() * 32.0,
        velocity_damping: cur.next_unit_f32() * 1.2,
        template_adapt_rate: if cur.next_bool() {
            cur.next_unit_f32() * 0.3
        } else {
            0.0
        },
    };

    // Try arbitrary (often invalid) box first to cover error paths.
    let _ = PlanarTracker::init(&frame0, raw_box, 0, cfg);

    // Construct a guaranteed-valid ROI inside [0, w) x [0, h) so tracking always runs.
    let bw = 3 + (cur.next_u8() as usize % (w - 3).max(1));
    let bh = 3 + (cur.next_u8() as usize % (h - 3).max(1));
    let bx = (cur.next_u8() as usize) % (w - bw + 1);
    let by = (cur.next_u8() as usize) % (h - bh + 1);
    let roi = TrackBox::new(bx as f32, by as f32, bw as f32, bh as f32);

    let mut tracker = match PlanarTracker::init(&frame0, roi, 0, cfg) {
        Ok(t) => t,
        Err(_) => return,
    };

    let _ = tracker.config();
    let _ = tracker.initial_box();
    let _ = tracker.current_box();
    let _ = tracker.occluded_streak();

    // 4. Track across 1..=4 subsequent frames of matching dimensions.
    let num_frames = 1 + (cur.next_u8() as usize % 4);
    let mut cur_buf = frame0_buf;
    for fidx in 1..=num_frames as u64 {
        let shift = cur.next_u8();
        let mode = cur.next_u8() % 3;
        match mode {
            0 => {
                // Perturb pixels in place.
                for (i, b) in cur_buf.iter_mut().enumerate() {
                    *b = b.wrapping_add(shift).wrapping_add((i & 7) as u8);
                }
            }
            1 => {
                // Flat occlusion frame.
                cur_buf.fill(shift);
            }
            _ => {
                // Rotate buffer to simulate translation.
                if !cur_buf.is_empty() {
                    let rot = (shift as usize) % cur_buf.len();
                    cur_buf.rotate_left(rot);
                }
            }
        }
        if let Ok(frame) = LumaFrame::with_stride(w, h, stride, &cur_buf) {
            let _ = tracker.track_frame(&frame, fidx);
            if cur.next_u8() % 7 == 0 {
                let _ = tracker.reset_template(&frame, roi, fidx);
            }
        }
    }

    // 5. Parabolic peak interpolation with arbitrary f64s.
    let _ = parabolic_peak_offset(cur.next_raw_f64(), cur.next_raw_f64(), cur.next_raw_f64());
    let _ = parabolic_peak_offset(
        cur.next_scaled_f32(2.0) as f64,
        cur.next_scaled_f32(2.0) as f64,
        cur.next_scaled_f32(2.0) as f64,
    );

    // 6. Path smoothing, stabilization offsets, and PinAttachment box resolution.
    let mut track: Vec<TrackPoint> = tracker.history().to_vec();
    if cur.next_bool() {
        track.push(TrackPoint {
            frame_index: (num_frames + 1) as u64,
            x: cur.next_scaled_f32(100.0),
            y: cur.next_scaled_f32(100.0),
            vx: cur.next_scaled_f32(20.0),
            vy: cur.next_scaled_f32(20.0),
            confidence: cur.next_unit_f32(),
            ncc: cur.next_scaled_f32(1.0),
            sad_norm: cur.next_unit_f32(),
            status: match cur.next_u8() % 3 {
                0 => TrackStatus::Tracked,
                1 => TrackStatus::Occluded,
                _ => TrackStatus::DriftFallback,
            },
        });
    }

    let ma_mode = SmoothingMode::MovingAverage {
        window: (cur.next_u8() as usize) % 16,
    };
    let kf_mode = SmoothingMode::Kalman2D {
        process_noise: cur.next_scaled_f32(5.0),
        measurement_noise: cur.next_scaled_f32(10.0),
    };

    let smoothed_ma = smooth_track_path(&track, ma_mode);
    let smoothed_kf = smooth_track_path(&track, kf_mode);
    let _ = smooth_track_path(&[], ma_mode);

    let max_comp = cur.next_scaled_f32(50.0);
    let _ = compute_stabilization_offsets(&track, ma_mode, max_comp);
    let _ = compute_stabilization_offsets(&track, kf_mode, max_comp);
    let _ = compute_stabilization_offsets(&[], kf_mode, max_comp);

    let pin = PinAttachment {
        offset_x: cur.next_scaled_f32(40.0),
        offset_y: cur.next_scaled_f32(40.0),
        width: cur.next_unit_f32() * 40.0,
        height: cur.next_unit_f32() * 40.0,
    };
    let _ = pin.resolve_boxes(&track, w, h);
    let _ = pin.resolve_boxes(&smoothed_ma, w, h);
    let _ = pin.resolve_boxes(&smoothed_kf, w, h);
}

fn fuzz_dub_lipsync(cur: &mut ByteCursor<'_>) {
    // 1. Direct phoneme -> viseme mapping on arbitrary & canonical strings.
    let arb_sym = cur.next_ident(10);
    let v = map_phoneme_to_viseme(&arb_sym);
    let _ = v.label();
    let _ = VisemeId::from_index(cur.next_u8() as usize % 16);
    for &known in &SAMPLE_PHONEMES {
        let vid = map_phoneme_to_viseme(known);
        let _ = vid.index();
    }

    // 2. DubProject creation (also test empty source language error path).
    let _ = DubProject::new("", "Empty", 1000);
    let _ = DubProject::new("   ", "Blank", 1000);

    let duration_ms = (cur.next_u16() as u64) % 2000;
    let src_lang = match cur.next_u8() % 3 {
        0 => "en-US".to_string(),
        1 => "en_GB".to_string(),
        _ => {
            let s = cur.next_ident(6);
            if s.trim().is_empty() {
                "en".to_string()
            } else {
                s
            }
        }
    };

    let mut project = match DubProject::new(&src_lang, "Original", duration_ms) {
        Ok(p) => p,
        Err(_) => return,
    };

    // 3. Add 1..=3 dubbed tracks with arbitrary segments and phoneme events.
    let lang_pool = ["es-ES", "ja_JP", "fr-FR", "de", "en-US", ""];
    let track_count = 1 + (cur.next_u8() as usize % 4);
    let mut added_langs: Vec<String> = vec![project.source_language.clone()];

    for t_idx in 0..track_count {
        let code = if t_idx < lang_pool.len() && cur.next_bool() {
            lang_pool[(cur.next_u8() as usize) % lang_pool.len()].to_string()
        } else {
            cur.next_ident(6)
        };
        let mut track = DubTrack::new(&code, &cur.next_ident(8), &cur.next_ident(6), false);

        let seg_count = (cur.next_u8() as usize) % 5;
        for s_idx in 0..seg_count {
            let start_ms = (cur.next_u16() as u64) % (duration_ms + 200).max(1);
            let end_ms = (cur.next_u16() as u64) % (duration_ms + 200).max(1);
            let raw_dur = (cur.next_u16() as u64) % 1500;
            let ph_count = (cur.next_u8() as usize) % 6;
            let mut phonemes = Vec::with_capacity(ph_count);
            for _ in 0..ph_count {
                let sym = if cur.next_bool() {
                    SAMPLE_PHONEMES[(cur.next_u8() as usize) % SAMPLE_PHONEMES.len()].to_string()
                } else {
                    cur.next_ident(6)
                };
                let ps = (cur.next_u16() as u64) % 1500;
                let pe = (cur.next_u16() as u64) % 1500;
                let intensity = cur.next_scaled_f32(2.0);
                phonemes.push(PhonemeEvent::new(&sym, ps, pe, intensity));
            }

            let seg = DubSegment {
                id: s_idx as u32,
                source_start_ms: start_ms,
                source_end_ms: end_ms,
                translated_text: cur.next_ident(14),
                raw_dub_duration_ms: raw_dur,
                phonemes,
            };
            let _ = align_dub_segment(&seg);
            track.add_segment(seg);
        }

        if project.add_track(track).is_ok() {
            added_langs.push(code);
        }
    }

    // Also add a segment directly onto the source track via track_mut.
    if let Some(src_track) = project.track_mut(&src_lang) {
        let seg = DubSegment {
            id: 99,
            source_start_ms: (cur.next_u16() as u64) % 1000,
            source_end_ms: 100 + ((cur.next_u16() as u64) % 1500),
            translated_text: cur.next_ident(10),
            raw_dub_duration_ms: (cur.next_u16() as u64) % 1200,
            phonemes: vec![
                PhonemeEvent::new("AA1", 0, 120, cur.next_unit_f32()),
                PhonemeEvent::new("PP", 120, 200, cur.next_unit_f32()),
            ],
        };
        src_track.add_segment(seg);
    }

    // 4. Exercise multi-language track switching, subtitles, and removal.
    let switch_ops = 1 + (cur.next_u8() as usize % 8);
    for _ in 0..switch_ops {
        let lang = if !added_langs.is_empty() && cur.next_bool() {
            added_langs[(cur.next_u8() as usize) % added_langs.len()].as_str()
        } else {
            "unknown-lang"
        };
        match cur.next_u8() % 6 {
            0 => {
                let _ = project.switch_audio_language(lang);
            }
            1 => {
                let _ = project.switch_subtitle_language(Some(lang));
            }
            2 => {
                let _ = project.switch_subtitle_language(None);
            }
            3 => {
                let _ = project.switch_language_pair(lang);
            }
            4 => {
                let t = (cur.next_u16() as u64) % (duration_ms + 100).max(1);
                let _ = project.active_subtitle_at(t);
                let _ = project.track(lang);
                let _ = project.available_languages();
                let _ = project.active_audio_language();
                let _ = project.active_subtitle_language();
            }
            _ => {
                let _ = project.remove_track(lang);
            }
        }
    }

    // 5. Synthesize and evaluate co-articulated VisemeCurve.
    let coart_cfg = CoarticulationConfig {
        lead_in_ms: (cur.next_u8() as u64) % 120,
        release_ms: (cur.next_u8() as u64) % 120,
        sample_step_ms: 4 + ((cur.next_u8() as u64) % 60),
        normalize_weights: cur.next_bool(),
    };
    if let Some(curve) = project.active_viseme_curve(coart_cfg) {
        let queries = 1 + (cur.next_u8() as usize % 6);
        for _ in 0..queries {
            let t = (cur.next_u16() as u64) % (duration_ms + 250).max(1);
            let sample = curve.evaluate_at(t);
            let _ = sample.dominant();
            let vid = VisemeId::ALL[(cur.next_u8() as usize) % VisemeId::ALL.len()];
            let _ = sample.weight(vid);
        }
    }

    // Empty curve evaluation edge case.
    let empty_curve = VisemeCurve::from_phonemes(&[], 0, coart_cfg);
    let _ = empty_curve.evaluate_at(cur.next_u16() as u64);
    let _ = VisemeSample::silence(0).dominant();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 3 {
        0 => fuzz_motion_track(&mut cur),
        1 => fuzz_dub_lipsync(&mut cur),
        _ => {
            fuzz_motion_track(&mut cur);
            fuzz_dub_lipsync(&mut cur);
        }
    }
});
