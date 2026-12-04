// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use moan::conv_reverb::{generate_synthetic_ir, ConvReverb, IrConfig, IrPreset};
use moan::midi_learn::{
    BusId, MappingCurve, MidiCcMapping, MidiLearnState, ParamId, SidechainMatrix,
};
use moan::sampler_slicer::{
    detect_transients_mono, detect_transients_stereo, slice_beats_mono, slice_beats_stereo,
    LoopMode, SampleBuffer, SampleZone, Sampler, TransientConfig,
};
use moan::spectral_fft::{
    apply_window, fft_radix2, fill_window, ifft_radix2, is_valid_fft_size,
    magnitude_spectrum_dbfs, spectral_centroid_hz, spectral_flatness, window_coefficients,
    window_coherent_gain, Complex, LufsMeter, SpectralAnalyzer, WindowKind, SILENCE_DB,
};

const MAX_INPUT_LEN: usize = 8192;

const VALID_FFT_SIZES: [usize; 4] = [64, 128, 256, 512];
const INVALID_FFT_SIZES: [usize; 6] = [0, 1, 32, 63, 65, 100];
const ALL_WINDOWS: [WindowKind; 3] = [
    WindowKind::Hann,
    WindowKind::BlackmanHarris,
    WindowKind::FlatTop,
];
const ALL_IR_PRESETS: [IrPreset; 4] = [
    IrPreset::SmallRoom,
    IrPreset::StudioPlate,
    IrPreset::ConcertHall,
    IrPreset::Cathedral,
];
const SAMPLE_RATES: [f32; 4] = [8_000.0, 22_050.0, 44_100.0, 48_000.0];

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

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        (self.next_i16() as f32 / 32768.0) * scale
    }

    fn next_unit_f32(&mut self) -> f32 {
        self.next_u16() as f32 / 65535.0
    }

    fn next_sample_f32(&mut self) -> f32 {
        // Mostly finite audio in [-1.5, 1.5], occasionally raw float bits.
        if (self.next_u8() & 31) == 0 {
            self.next_raw_f32()
        } else {
            self.next_scaled_f32(1.5)
        }
    }

    fn next_audio_vec(&mut self, len: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_scaled_f32(1.5));
        }
        out
    }
}

fn fuzz_spectral_fft(cur: &mut ByteCursor<'_>) {
    // 1. Direct FFT / IFFT on valid and invalid buffer sizes.
    let bad_n = INVALID_FFT_SIZES[(cur.next_u8() as usize) % INVALID_FFT_SIZES.len()];
    let _ = is_valid_fft_size(bad_n);
    let mut bad_buf = vec![Complex::zero(); bad_n];
    let _ = fft_radix2(&mut bad_buf);
    let _ = ifft_radix2(&mut bad_buf);

    let n = VALID_FFT_SIZES[(cur.next_u8() as usize) % VALID_FFT_SIZES.len()];
    let mut cbuf = Vec::with_capacity(n);
    for _ in 0..n {
        let c = Complex::new(cur.next_sample_f32(), cur.next_sample_f32());
        let _ = c.conj();
        let _ = c.norm();
        let _ = c.scale(0.5);
        cbuf.push(c);
    }
    let _ = fft_radix2(&mut cbuf);
    let _ = spectral_centroid_hz(&cbuf, SAMPLE_RATES[(cur.next_u8() as usize) % SAMPLE_RATES.len()]);
    let _ = spectral_flatness(&cbuf);
    let mut mag_out = vec![SILENCE_DB; n / 2 + 1];
    magnitude_spectrum_dbfs(&cbuf, cur.next_unit_f32(), SILENCE_DB, &mut mag_out);
    let _ = ifft_radix2(&mut cbuf);

    // 2. Window helpers & SpectralAnalyzer.
    let wkind = ALL_WINDOWS[(cur.next_u8() as usize) % ALL_WINDOWS.len()];
    let mut win = window_coefficients(wkind, n);
    let _ = window_coherent_gain(&win);
    fill_window(ALL_WINDOWS[(cur.next_u8() as usize) % ALL_WINDOWS.len()], &mut win);
    let real_len = (cur.next_u16() as usize) % (n + 64);
    let mut real_samples = cur.next_audio_vec(real_len);
    apply_window(&mut real_samples, &win);

    let _ = SpectralAnalyzer::new(bad_n, 48_000.0, wkind);
    let sr = SAMPLE_RATES[(cur.next_u8() as usize) % SAMPLE_RATES.len()];
    if let Ok(mut analyzer) = SpectralAnalyzer::new(n, sr, wkind) {
        let _ = analyzer.fft_size();
        let _ = analyzer.window_kind();
        let _ = analyzer.analyze(&real_samples);
        let _ = analyzer.magnitudes_dbfs();
        let _ = analyzer.spectrum();
        analyzer.set_window_kind(ALL_WINDOWS[(cur.next_u8() as usize) % ALL_WINDOWS.len()]);
        let _ = analyzer.analyze(&[]);
    }

    // 3. LufsMeter (at 8 kHz, 100 ms hop = 800 samples, so 1600 samples hits momentary/gating).
    let meter_sr = if cur.next_bool() { 8_000.0 } else { sr };
    let mut meter = LufsMeter::new(meter_sr);
    let _ = meter.sample_rate();
    let block_len = 64 + ((cur.next_u16() as usize) % 900);
    let l = cur.next_audio_vec(block_len);
    let r = cur.next_audio_vec(block_len);
    meter.process_stereo(&l, &r);
    if cur.next_bool() {
        // Feed a second pass so 8 kHz crosses the 400 ms momentary & integrated gate path.
        meter.process_stereo(&l, &r);
        meter.process_mono(&l[..l.len().min(256)]);
    }
    let _ = meter.reading();
    let _ = meter.momentary_lufs();
    let _ = meter.short_term_lufs();
    let _ = meter.integrated_lufs();
    let _ = meter.true_peak_linear();
    let _ = meter.true_peak_dbtp();
    if cur.next_bool() {
        meter.reset();
        let _ = meter.reading();
    }
}

fn fuzz_conv_reverb(cur: &mut ByteCursor<'_>) {
    // 1. Synthetic IR generation + partitioned ConvReverb (bounded at 8 kHz, short RT60 for speed).
    let preset = ALL_IR_PRESETS[(cur.next_u8() as usize) % ALL_IR_PRESETS.len()];
    let _ = preset.default_config(8_000.0);
    let cfg = IrConfig {
        preset,
        sample_rate: 8_000.0,
        rt60_secs: 0.1 + cur.next_unit_f32() * 0.25,
        pre_delay_ms: cur.next_unit_f32() * 25.0,
        hf_damping: cur.next_scaled_f32(1.5),
        stereo_width: cur.next_scaled_f32(2.5),
    };
    let _ = cfg.sanitized();
    let _ = cfg.pre_delay_samples();

    if cur.next_bool() {
        let (_ir_l, _ir_r) = generate_synthetic_ir(cfg);
    }

    let wet_dry = cur.next_scaled_f32(1.5);
    let mut reverb = ConvReverb::new(cfg, wet_dry);
    let _ = reverb.wet_dry();
    let _ = reverb.config();
    let _ = reverb.ir_len();
    let _ = reverb.pre_delay_samples();

    let blocks = 1 + (cur.next_u8() as usize % 3);
    for _ in 0..blocks {
        let len_l = (cur.next_u16() as usize) % 320;
        let len_r = if cur.next_bool() {
            len_l
        } else {
            (cur.next_u16() as usize) % 320
        };
        let mut l = cur.next_audio_vec(len_l);
        let mut r = cur.next_audio_vec(len_r);
        reverb.process_block(&mut l, &mut r);
        reverb.set_wet_dry(cur.next_scaled_f32(1.5));
    }
    reverb.reset();

    // 2. Custom IR ConvReverb covering 0, single-partition, and multi-partition (>256) FDL paths.
    let ir_len_l = (cur.next_u16() as usize) % 600;
    let ir_len_r = (cur.next_u16() as usize) % 600;
    let ir_l = cur.next_audio_vec(ir_len_l);
    let ir_r = cur.next_audio_vec(ir_len_r);
    let mut custom = ConvReverb::from_custom_ir(&ir_l, &ir_r, 48_000.0, cur.next_unit_f32());
    let mut buf_l = cur.next_audio_vec(300);
    let mut buf_r = cur.next_audio_vec(300);
    custom.process_block(&mut buf_l, &mut buf_r);
    custom.reset();
}

fn fuzz_sampler_slicer(cur: &mut ByteCursor<'_>) {
    // 1. Beat slicer transient detection (mono + stereo).
    let pcm_len = (cur.next_u16() as usize) % 640;
    let left = cur.next_audio_vec(pcm_len);
    let right = cur.next_audio_vec(pcm_len);

    let tcfg = TransientConfig {
        window_size: (cur.next_u8() as usize) % 256,
        hop_size: (cur.next_u8() as usize) % 128,
        sensitivity: cur.next_scaled_f32(1.5),
        min_slice_gap_samples: (cur.next_u16() as usize) % 512,
        noise_floor: cur.next_scaled_f32(0.5),
        history_hops: (cur.next_u8() as usize) % 16,
    };

    let _ = detect_transients_mono(&left, &tcfg);
    let _ = detect_transients_stereo(&left, &right, &tcfg);
    let mono_slices = slice_beats_mono(&left, &tcfg);
    for s in &mono_slices {
        let _ = s.len();
        let _ = s.is_empty();
    }
    let _ = slice_beats_stereo(&left, &right, &tcfg);

    // 2. Sampler with sliced zones, velocity/key layers, forward loops, and choke groups.
    let sr = SAMPLE_RATES[(cur.next_u8() as usize) % SAMPLE_RATES.len()];
    let mut sampler = Sampler::new(sr);
    sampler.set_choke_ramp_samples((cur.next_u8() as usize) % 128);
    sampler.set_master_gain(cur.next_scaled_f32(2.0));

    let buf_stereo = Arc::new(SampleBuffer::from_stereo(left.clone(), right, sr));
    let _ = buf_stereo.is_empty();
    let _ = buf_stereo.len();
    let choke_grp = if cur.next_bool() {
        Some(cur.next_u8() % 4)
    } else {
        None
    };
    let _ = sampler.load_sliced_buffer(buf_stereo, &tcfg, cur.next_u8() % 128, choke_grp);

    // Add a mono buffer and manual zones covering OneShot, Forward loop, and choke groups.
    let buf_mono = Arc::new(SampleBuffer::from_mono(&left, sr));
    let sid = sampler.add_buffer(buf_mono);
    let zone_count = 1 + (cur.next_u8() as usize % 4);
    for _ in 0..zone_count {
        let root = cur.next_u8() % 128;
        let mut zone = SampleZone::new(sid, root, pcm_len)
            .with_key_range(cur.next_u8() % 128, cur.next_u8() % 128)
            .with_velocity_range(cur.next_u8() % 128, cur.next_u8() % 128)
            .with_slice(
                (cur.next_u16() as usize) % (pcm_len + 8).max(1),
                (cur.next_u16() as usize) % (pcm_len + 8).max(1),
            );
        if cur.next_bool() {
            zone = zone.with_forward_loop(
                (cur.next_u16() as usize) % (pcm_len + 8).max(1),
                (cur.next_u16() as usize) % (pcm_len + 8).max(1),
            );
        } else {
            zone.loop_mode = LoopMode::OneShot;
        }
        if cur.next_bool() {
            zone = zone.with_choke_group(cur.next_u8() % 4);
        }
        zone.gain = cur.next_scaled_f32(2.0);
        zone.pan = cur.next_scaled_f32(2.0);
        zone.tune_cents = cur.next_scaled_f32(2400.0);
        zone.release_samples = (cur.next_u8() as usize) % 256;
        sampler.add_zone(zone);
    }

    // Exercise polyphonic note_on/note_off, choke groups, and zero-alloc rendering.
    let mut out_l = vec![0.0f32; 128];
    let mut out_r = vec![0.0f32; 128];
    let events = 1 + (cur.next_u8() as usize % 12);
    for _ in 0..events {
        let note = cur.next_u8();
        let vel = cur.next_u8();
        match cur.next_u8() % 5 {
            0 | 1 => {
                let _ = sampler.note_on(note, vel);
            }
            2 => {
                sampler.note_off(note);
            }
            3 => {
                let n = (cur.next_u8() as usize) % 129;
                if cur.next_bool() {
                    sampler.render_block(&mut out_l[..n], &mut out_r[..n]);
                } else {
                    sampler.render_block_additive(&mut out_l[..n], &mut out_r[..n]);
                }
            }
            _ => {
                let g = cur.next_u8() % 4;
                let _ = sampler.active_voice_count();
                let _ = sampler.active_voices_in_choke_group(g);
                let _ = sampler.choking_voices_in_group(g);
                let _ = sampler.zones();
            }
        }
    }
    sampler.render_block(&mut out_l, &mut out_r);
    sampler.all_notes_off();
}

fn fuzz_midi_learn(cur: &mut ByteCursor<'_>) {
    // 1. MidiLearnState arm/capture/lookup/remove/reload.
    let mut learn = MidiLearnState::new();
    let ops = 1 + (cur.next_u8() as usize % 16);
    for _ in 0..ops {
        let ch = cur.next_u8();
        let cc = cur.next_u8();
        let val = cur.next_u8();
        let pid = ParamId((cur.next_u8() % 16) as u32);
        let curve = match cur.next_u8() % 4 {
            0 => MappingCurve::Linear,
            1 => MappingCurve::Exponential(cur.next_scaled_f32(5.0)),
            2 => MappingCurve::Logarithmic,
            _ => MappingCurve::SCurve,
        };
        let min_v = cur.next_scaled_f32(1000.0);
        let max_v = cur.next_scaled_f32(1000.0);
        match cur.next_u8() % 9 {
            0 => learn.arm(pid, min_v, max_v),
            1 => learn.arm_with_options(pid, min_v, max_v, cur.next_bool(), curve, cur.next_bool()),
            2 => {
                let _ = learn.process_cc(ch, cc, val);
            }
            3 => {
                let mut m = MidiCcMapping::new(ch, cc, pid, min_v, max_v);
                m.bipolar = cur.next_bool();
                m.curve = curve;
                m.invert = cur.next_bool();
                learn.insert_mapping(m);
            }
            4 => {
                let _ = learn.lookup(ch, cc);
                let _ = learn.is_armed();
                let _ = learn.armed_param();
            }
            5 => {
                let _ = learn.remove_mapping(ch, cc);
            }
            6 => {
                let _ = learn.remove_by_param(pid);
            }
            7 => {
                let saved = learn.mappings().to_vec();
                learn.load_mappings(&saved);
            }
            _ => {
                learn.cancel_learn();
            }
        }
    }
    learn.clear();

    // 2. SidechainMatrix DAG cycle prevention & key-bus audio rendering.
    let bus_count = 1 + (cur.next_u8() as usize % 8);
    let sr = SAMPLE_RATES[(cur.next_u8() as usize) % SAMPLE_RATES.len()];
    let mut matrix = SidechainMatrix::new(bus_count, sr);
    let _ = matrix.bus_count();

    let graph_ops = 1 + (cur.next_u8() as usize % 16);
    for _ in 0..graph_ops {
        // Allow out-of-range BusIds for add_route/remove_route to test InvalidBus handling.
        let src = BusId((cur.next_u8() as usize) % (bus_count + 2));
        let dst = BusId((cur.next_u8() as usize) % (bus_count + 2));
        match cur.next_u8() % 5 {
            0 | 1 => {
                let gain = cur.next_scaled_f32(2.0);
                let hpf = cur.next_scaled_f32(10_000.0);
                let _ = matrix.add_route(src, dst, gain, hpf);
            }
            2 => {
                let _ = matrix.remove_route(src, dst);
            }
            3 => {
                let _ = matrix.set_route_enabled(src, dst, cur.next_bool());
            }
            _ => {
                let s_valid = BusId(src.0 % bus_count);
                let d_valid = BusId(dst.0 % bus_count);
                let _ = matrix.is_reachable(s_valid, d_valid);
                let _ = matrix.routes();
            }
        }
    }

    let block_len = (cur.next_u8() as usize) % 128;
    let mut bus_l_vecs = Vec::with_capacity(bus_count);
    let mut bus_r_vecs = Vec::with_capacity(bus_count);
    for _ in 0..bus_count {
        bus_l_vecs.push(cur.next_audio_vec(block_len));
        bus_r_vecs.push(cur.next_audio_vec(block_len));
    }
    let bus_l_refs: Vec<&[f32]> = bus_l_vecs.iter().map(Vec::as_slice).collect();
    let bus_r_refs: Vec<&[f32]> = bus_r_vecs.iter().map(Vec::as_slice).collect();
    let mut key_l = vec![0.0f32; block_len];
    let mut key_r = vec![0.0f32; block_len];
    for target_idx in 0..bus_count {
        matrix.process_key_block(
            BusId(target_idx),
            &bus_l_refs,
            &bus_r_refs,
            &mut key_l,
            &mut key_r,
        );
    }
    matrix.reset_filters();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 5 {
        0 => fuzz_spectral_fft(&mut cur),
        1 => fuzz_conv_reverb(&mut cur),
        2 => fuzz_sampler_slicer(&mut cur),
        3 => fuzz_midi_learn(&mut cur),
        _ => {
            fuzz_spectral_fft(&mut cur);
            fuzz_conv_reverb(&mut cur);
            fuzz_sampler_slicer(&mut cur);
            fuzz_midi_learn(&mut cur);
        }
    }
});
