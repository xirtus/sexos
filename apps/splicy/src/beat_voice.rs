// SPDX-License-Identifier: GPL-3.0-only
//! Beat-Synced Cutting & One-Click Voice Cleanup DSP Chain for Splicy.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` audio analysis & cleanup:
//! - **Beat Detector**: energy-flux onset detector, autocorrelation BPM tempo
//!   estimator, phase-aligned beat grid generator, and [`snap_cut_to_beat`].
//! - **One-Click Voice Cleanup Chain** ([`VoiceCleanupChain`]):
//!   1. 80 Hz 2nd-order Butterworth high-pass rumble filter
//!   2. Smooth noise gate (`threshold_db`, `attack_ms`, `release_ms`)
//!   3. Split-band 5–9 kHz sibilance de-esser
//!   4. Soft-knee vocal dynamics compressor with makeup gain
//!   5. Brickwall peak limiter

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::{LN_10, LN_2, PI, SQRT_2};

/// Default high-pass rumble filter cutoff frequency (80 Hz).
pub const DEFAULT_HPF_HZ: f32 = 80.0;
/// Default sibilance de-esser center frequency (7000 Hz, spanning ~5–9 kHz).
pub const DEFAULT_DEESS_CENTER_HZ: f32 = 7_000.0;
/// Default sibilance de-esser bandpass Q (`7000 / 4000 = 1.75` for 5–9 kHz band).
pub const DEFAULT_DEESS_Q: f32 = 1.75;
/// Floor in dBFS for silence / near-zero amplitudes.
pub const SILENCE_FLOOR_DB: f32 = -120.0;

// ---------------------------------------------------------------------------
// Pure `no_std`, `#![forbid(unsafe_code)]` math primitives
// ---------------------------------------------------------------------------

#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    let bits = x.to_bits();
    let guess_bits = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffffu64;
    let mut g = f64::from_bits(guess_bits);
    for _ in 0..6 {
        g = 0.5 * (g + x / g);
    }
    g
}

#[inline]
fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return f64::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let mut e = exp_raw - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffffu64) | 0x3ff0_0000_0000_0000u64);
    if m > SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let mut term = y;
    let mut sum = y;
    for k in 1..=9 {
        term *= y2;
        sum += term / (2 * k + 1) as f64;
    }
    2.0 * sum + (e as f64) * LN_2
}

#[inline]
fn exp_f64(x: f64) -> f64 {
    if x < -700.0 {
        return 0.0;
    }
    if x > 700.0 {
        return f64::INFINITY;
    }
    let k = if x >= 0.0 {
        (x / LN_2 + 0.5) as i64
    } else {
        (x / LN_2 - 0.5) as i64
    };
    let r = x - (k as f64) * LN_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    for n in 1..=12 {
        term *= r / (n as f64);
        sum += term;
    }
    let exp_bits = ((k + 1023) as u64) << 52;
    sum * f64::from_bits(exp_bits)
}

#[inline]
fn sin_cos_f64(mut x: f64) -> (f64, f64) {
    // Reduce to [-PI, PI]
    let two_pi = 2.0 * PI;
    let turns = (x / two_pi) as i64;
    x -= (turns as f64) * two_pi;
    if x > PI {
        x -= two_pi;
    } else if x < -PI {
        x += two_pi;
    }
    // Fold into [-PI/2, PI/2] while tracking cosine sign.
    let mut cos_sign = 1.0;
    if x > 0.5 * PI {
        x = PI - x;
        cos_sign = -1.0;
    } else if x < -0.5 * PI {
        x = -PI - x;
        cos_sign = -1.0;
    }
    let x2 = x * x;
    // 11th-order Taylor for sin(x) and 10th-order for cos(x) on [-PI/2, PI/2].
    let s = x
        * (1.0
            - x2 / 6.0
                * (1.0
                    - x2 / 20.0
                        * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0)))));
    let c = cos_sign
        * (1.0
            - x2 / 2.0
                * (1.0
                    - x2 / 12.0
                        * (1.0 - x2 / 30.0 * (1.0 - x2 / 56.0 * (1.0 - x2 / 90.0)))));
    (s, c)
}

/// Converts decibels to a linear amplitude ratio (`10^(db / 20)`).
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() || db <= SILENCE_FLOOR_DB {
        return 0.0;
    }
    exp_f64((db as f64) * (LN_10 / 20.0)) as f32
}

/// Converts a linear amplitude ratio to decibels (`20 * log10(x)`).
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= 1e-6 {
        return SILENCE_FLOOR_DB;
    }
    let db = 20.0 * (ln_f64(linear as f64) / LN_10);
    if db < SILENCE_FLOOR_DB as f64 {
        SILENCE_FLOOR_DB
    } else {
        db as f32
    }
}

#[inline]
fn time_const_coeff(time_ms: f32, sample_rate: u32) -> f64 {
    if time_ms <= 0.0 || sample_rate == 0 {
        return 0.0;
    }
    exp_f64(-1.0 / ((time_ms as f64) * 0.001 * (sample_rate as f64)))
}

// ---------------------------------------------------------------------------
// Part 1: Beat Detector, BPM Estimator & Beat-Grid Snap
// ---------------------------------------------------------------------------

/// Configuration for [`detect_beats`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeatDetectorConfig {
    /// Analysis frame hop size in milliseconds (default `10 ms`).
    pub hop_ms: u32,
    /// Analysis window size in milliseconds (default `20 ms`).
    pub window_ms: u32,
    /// Minimum tempo in BPM for autocorrelation estimation (default `60.0`).
    pub min_bpm: f32,
    /// Maximum tempo in BPM for autocorrelation estimation (default `180.0`).
    pub max_bpm: f32,
    /// Peak-picking multiplier over the local moving average of energy flux (default `1.6`).
    pub flux_threshold_mult: f32,
    /// Minimum time between consecutive detected onsets in ms (default `180 ms`).
    pub min_onset_gap_ms: u64,
}

impl Default for BeatDetectorConfig {
    fn default() -> Self {
        Self {
            hop_ms: 10,
            window_ms: 20,
            min_bpm: 60.0,
            max_bpm: 180.0,
            flux_threshold_mult: 1.6,
            min_onset_gap_ms: 180,
        }
    }
}

/// Output of [`detect_beats`]: estimated tempo, onset timestamps, and snapped beat grid.
#[derive(Clone, Debug, PartialEq)]
pub struct BeatAnalysis {
    /// Estimated tempo in beats per minute (`0.0` if insufficient rhythmic signal).
    pub bpm: f32,
    /// Normalized autocorrelation confidence in `[0.0, 1.0]`.
    pub confidence: f32,
    /// Detected transient onset timestamps in milliseconds.
    pub onsets_ms: Vec<u64>,
    /// Phase-aligned beat grid timestamps in milliseconds spanning the clip duration.
    pub beat_grid_ms: Vec<u64>,
}

/// Computes the half-wave rectified energy-flux onset curve and estimates tempo + beat grid.
pub fn detect_beats(
    samples: &[f32],
    sample_rate: u32,
    config: &BeatDetectorConfig,
) -> BeatAnalysis {
    if samples.is_empty() || sample_rate == 0 || config.hop_ms == 0 || config.window_ms == 0 {
        return BeatAnalysis {
            bpm: 0.0,
            confidence: 0.0,
            onsets_ms: Vec::new(),
            beat_grid_ms: Vec::new(),
        };
    }

    let hop_samples = ((sample_rate as u64 * config.hop_ms as u64) / 1000).max(1) as usize;
    let win_samples = ((sample_rate as u64 * config.window_ms as u64) / 1000)
        .max(hop_samples as u64) as usize;

    let num_frames = if samples.len() >= win_samples {
        (samples.len() - win_samples) / hop_samples + 1
    } else {
        1
    };

    // 1. Frame RMS energy and half-wave rectified energy flux.
    let mut energies = Vec::with_capacity(num_frames);
    for f in 0..num_frames {
        let start = f * hop_samples;
        let end = (start + win_samples).min(samples.len());
        let mut sum_sq = 0.0f64;
        for &s in &samples[start..end] {
            let v = if s.is_finite() { s as f64 } else { 0.0 };
            sum_sq += v * v;
        }
        let rms = sqrt_f64(sum_sq / (end - start).max(1) as f64);
        energies.push(rms);
    }

    let mut flux = vec![0.0f64; num_frames];
    let mut max_flux = 0.0f64;
    for f in 1..num_frames {
        let diff = energies[f] - energies[f - 1];
        if diff > 0.0 {
            flux[f] = diff;
            if diff > max_flux {
                max_flux = diff;
            }
        }
    }

    if max_flux <= 1e-7 {
        return BeatAnalysis {
            bpm: 0.0,
            confidence: 0.0,
            onsets_ms: Vec::new(),
            beat_grid_ms: Vec::new(),
        };
    }

    // 2. Adaptive peak picking on the energy-flux curve.
    let hop_ms_f64 = (hop_samples as f64) * 1000.0 / (sample_rate as f64);
    let half_win = (250.0 / hop_ms_f64).max(3.0) as usize;
    let mult = config.flux_threshold_mult.max(1.0) as f64;
    let noise_floor = max_flux * 0.08;

    let mut onsets_ms = Vec::new();
    let mut last_onset_ms: Option<u64> = None;
    for f in 1..num_frames.saturating_sub(1) {
        let cur = flux[f];
        if cur <= noise_floor || cur < flux[f - 1] || cur < flux[f + 1] {
            continue;
        }
        let lo = f.saturating_sub(half_win);
        let hi = (f + half_win + 1).min(num_frames);
        let mut mean = 0.0;
        for &v in &flux[lo..hi] {
            mean += v;
        }
        mean /= (hi - lo) as f64;

        if cur >= mean * mult {
            let t_ms = ((f as f64) * hop_ms_f64 + 0.5) as u64;
            let ok_gap = match last_onset_ms {
                None => true,
                Some(prev) => t_ms.saturating_sub(prev) >= config.min_onset_gap_ms,
            };
            if ok_gap {
                onsets_ms.push(t_ms);
                last_onset_ms = Some(t_ms);
            }
        }
    }

    // 3. Autocorrelation BPM estimator over the flux envelope in [min_bpm, max_bpm].
    let min_bpm = config.min_bpm.clamp(30.0, 240.0) as f64;
    let max_bpm = (config.max_bpm as f64).clamp(min_bpm + 1.0, 300.0);
    let min_lag = ((60_000.0 / max_bpm) / hop_ms_f64).max(1.0) as usize;
    let max_lag = ((60_000.0 / min_bpm) / hop_ms_f64) as usize;

    let mut energy_zero = 0.0f64;
    for &v in &flux {
        energy_zero += v * v;
    }

    let mut best_lag = 0usize;
    let mut best_score = 0.0f64;
    let mut best_norm = 0.0f64;

    if max_lag >= min_lag && min_lag < num_frames {
        let lag_upper = max_lag.min(num_frames - 1);
        for lag in min_lag..=lag_upper {
            let mut sum = 0.0f64;
            for i in 0..(num_frames - lag) {
                sum += flux[i] * flux[i + lag];
            }
            // Add half-lag / double-lag harmonic reinforcement to prevent octave errors.
            let mut harm = sum;
            if lag * 2 < num_frames {
                let mut sum2 = 0.0f64;
                for i in 0..(num_frames - lag * 2) {
                    sum2 += flux[i] * flux[i + lag * 2];
                }
                harm += 0.35 * sum2;
            }
            if harm > best_score {
                best_score = harm;
                best_lag = lag;
                best_norm = if energy_zero > 0.0 {
                    (sum / energy_zero).clamp(0.0, 1.0)
                } else {
                    0.0
                };
            }
        }
    }

    // Parabolic interpolation around best_lag for sub-frame BPM accuracy.
    let refined_lag = if best_lag > min_lag && best_lag + 1 < num_frames {
        let ac = |l: usize| -> f64 {
            let mut s = 0.0;
            for i in 0..(num_frames - l) {
                s += flux[i] * flux[i + l];
            }
            s
        };
        let y0 = ac(best_lag - 1);
        let y1 = ac(best_lag);
        let y2 = ac(best_lag + 1);
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-12 {
            let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
            (best_lag as f64) + delta
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let bpm = if refined_lag > 0.0 {
        (60_000.0 / (refined_lag * hop_ms_f64)) as f32
    } else {
        0.0
    };

    // 4. Generate phase-aligned beat grid spanning the clip.
    let total_ms = ((samples.len() as u64) * 1000) / (sample_rate as u64);
    let mut beat_grid_ms = Vec::new();
    if bpm > 0.0 {
        let period_ms = 60_000.0 / (bpm as f64);
        // Align phase to the first detected onset (modulo period_ms).
        let phase_ms = if let Some(&first_onset) = onsets_ms.first() {
            (first_onset as f64) % period_ms
        } else {
            0.0
        };
        let mut t = phase_ms;
        while t <= total_ms as f64 + 0.5 {
            beat_grid_ms.push((t + 0.5) as u64);
            t += period_ms;
        }
    }

    BeatAnalysis {
        bpm,
        confidence: best_norm as f32,
        onsets_ms,
        beat_grid_ms,
    }
}

/// Snaps a cut timestamp `time_ms` to the nearest beat in `beats` within `tolerance_ms`.
///
/// If no beat falls within `tolerance_ms`, returns `time_ms` unchanged.
/// Ties break deterministically toward the earlier beat.
pub fn snap_cut_to_beat(time_ms: u64, beats: &[u64], tolerance_ms: u64) -> u64 {
    let mut best_beat = time_ms;
    let mut best_dist = u64::MAX;

    for &beat in beats {
        let dist = time_ms.abs_diff(beat);
        if dist <= tolerance_ms {
            if dist < best_dist || (dist == best_dist && beat < best_beat) {
                best_dist = dist;
                best_beat = beat;
            }
        }
    }
    best_beat
}

// ---------------------------------------------------------------------------
// Part 2: One-Click Voice Cleanup DSP Chain
// ---------------------------------------------------------------------------

/// Direct Form II Transposed 2nd-order biquad filter (`#![forbid(unsafe_code)]`).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 2nd-order Butterworth high-pass filter (`Q = 1 / sqrt(2)`).
    fn butterworth_highpass(cutoff_hz: f64, sample_rate: f64) -> Self {
        if sample_rate <= 0.0 || cutoff_hz <= 0.0 || cutoff_hz >= 0.49 * sample_rate {
            return Self::identity();
        }
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let (sin_w0, cos_w0) = sin_cos_f64(w0);
        let q = 1.0 / SQRT_2;
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// Constant-0 dB-peak bandpass filter (RBJ Audio EQ Cookbook) for de-esser sidechain.
    fn bandpass(center_hz: f64, q: f64, sample_rate: f64) -> Self {
        if sample_rate <= 0.0 || center_hz <= 0.0 || center_hz >= 0.49 * sample_rate || q <= 0.0 {
            return Self::identity();
        }
        let w0 = 2.0 * PI * center_hz / sample_rate;
        let (sin_w0, cos_w0) = sin_cos_f64(w0);
        let alpha = sin_w0 / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            b1: 0.0,
            b2: -alpha / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Configuration for the one-click [`VoiceCleanupChain`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceCleanupConfig {
    /// High-pass rumble filter cutoff in Hz (default `80.0 Hz`, 2nd-order Butterworth).
    pub highpass_hz: f32,
    /// Noise gate open threshold in dBFS (default `-45.0 dB`).
    pub gate_threshold_db: f32,
    /// Noise gate floor attenuation when closed in dB (default `-36.0 dB`).
    pub gate_floor_db: f32,
    /// Noise gate attack time in ms (default `5.0 ms`).
    pub gate_attack_ms: f32,
    /// Noise gate release time in ms (default `80.0 ms`).
    pub gate_release_ms: f32,
    /// Sibilance de-esser center frequency in Hz (default `7000.0 Hz`, 5–9 kHz band).
    pub deess_center_hz: f32,
    /// Sibilance de-esser Q factor (default `1.75`).
    pub deess_q: f32,
    /// Sibilance detector threshold in dBFS (default `-26.0 dB`).
    pub deess_threshold_db: f32,
    /// Maximum sibilance attenuation in dB (default `10.0 dB`).
    pub deess_max_reduction_db: f32,
    /// Vocal compressor threshold in dBFS (default `-18.0 dB`).
    pub comp_threshold_db: f32,
    /// Vocal compressor ratio (`>= 1.0`, default `3.0`).
    pub comp_ratio: f32,
    /// Vocal compressor soft knee width in dB (default `6.0 dB`).
    pub comp_knee_db: f32,
    /// Vocal compressor attack time in ms (default `10.0 ms`).
    pub comp_attack_ms: f32,
    /// Vocal compressor release time in ms (default `100.0 ms`).
    pub comp_release_ms: f32,
    /// Vocal compressor makeup gain in dB (default `3.0 dB`).
    pub comp_makeup_db: f32,
    /// Peak limiter ceiling in dBFS (default `-1.0 dBFS`).
    pub limiter_ceiling_db: f32,
    /// Peak limiter release time in ms (default `40.0 ms`).
    pub limiter_release_ms: f32,
}

impl Default for VoiceCleanupConfig {
    fn default() -> Self {
        Self {
            highpass_hz: DEFAULT_HPF_HZ,
            gate_threshold_db: -45.0,
            gate_floor_db: -36.0,
            gate_attack_ms: 5.0,
            gate_release_ms: 80.0,
            deess_center_hz: DEFAULT_DEESS_CENTER_HZ,
            deess_q: DEFAULT_DEESS_Q,
            deess_threshold_db: -26.0,
            deess_max_reduction_db: 10.0,
            comp_threshold_db: -18.0,
            comp_ratio: 3.0,
            comp_knee_db: 6.0,
            comp_attack_ms: 10.0,
            comp_release_ms: 100.0,
            comp_makeup_db: 3.0,
            limiter_ceiling_db: -1.0,
            limiter_release_ms: 40.0,
        }
    }
}

/// Stateful 5-stage one-click vocal cleanup DSP processor.
#[derive(Clone, Debug)]
pub struct VoiceCleanupChain {
    config: VoiceCleanupConfig,
    // Stage 1: 80 Hz 2nd-order Butterworth HPF.
    hpf: Biquad,
    // Stage 2: Smooth noise gate.
    gate_env: f64,
    gate_gain: f64,
    gate_env_coeff: f64,
    gate_att_coeff: f64,
    gate_rel_coeff: f64,
    gate_floor_lin: f64,
    // Stage 3: 5–9 kHz split-band sibilance de-esser.
    deess_bp: Biquad,
    deess_env: f64,
    deess_att_coeff: f64,
    deess_rel_coeff: f64,
    // Stage 4: Soft-knee vocal compressor.
    comp_env: f64,
    comp_att_coeff: f64,
    comp_rel_coeff: f64,
    comp_makeup_lin: f64,
    // Stage 5: Brickwall peak limiter.
    lim_gain: f64,
    lim_rel_coeff: f64,
    lim_ceiling_lin: f64,
}

impl VoiceCleanupChain {
    /// Builds a new [`VoiceCleanupChain`] configured for `sample_rate` Hz.
    pub fn new(sample_rate: u32, config: VoiceCleanupConfig) -> Self {
        let sr = sample_rate.max(1) as f64;
        let hpf = Biquad::butterworth_highpass(config.highpass_hz as f64, sr);
        let deess_bp = Biquad::bandpass(config.deess_center_hz as f64, config.deess_q as f64, sr);

        Self {
            config,
            hpf,
            gate_env: 0.0,
            gate_gain: db_to_linear(config.gate_floor_db) as f64,
            gate_env_coeff: time_const_coeff(12.0, sample_rate),
            gate_att_coeff: time_const_coeff(config.gate_attack_ms, sample_rate),
            gate_rel_coeff: time_const_coeff(config.gate_release_ms, sample_rate),
            gate_floor_lin: db_to_linear(config.gate_floor_db) as f64,
            deess_bp,
            deess_env: 0.0,
            deess_att_coeff: time_const_coeff(1.5, sample_rate),
            deess_rel_coeff: time_const_coeff(25.0, sample_rate),
            comp_env: 0.0,
            comp_att_coeff: time_const_coeff(config.comp_attack_ms, sample_rate),
            comp_rel_coeff: time_const_coeff(config.comp_release_ms, sample_rate),
            comp_makeup_lin: db_to_linear(config.comp_makeup_db) as f64,
            lim_gain: 1.0,
            lim_rel_coeff: time_const_coeff(config.limiter_release_ms, sample_rate),
            lim_ceiling_lin: (db_to_linear(config.limiter_ceiling_db) as f64).clamp(1e-4, 1.0),
        }
    }

    /// Resets all filter and envelope states.
    pub fn reset(&mut self) {
        self.hpf.reset();
        self.gate_env = 0.0;
        self.gate_gain = self.gate_floor_lin;
        self.deess_bp.reset();
        self.deess_env = 0.0;
        self.comp_env = 0.0;
        self.lim_gain = 1.0;
    }

    /// Processes a single mono sample through all 5 cleanup stages.
    #[inline]
    pub fn process_sample(&mut self, input: f32) -> f32 {
        let x0 = if input.is_finite() { input as f64 } else { 0.0 };

        // 1. 80 Hz 2nd-order Butterworth high-pass rumble filter.
        let x1 = self.hpf.process(x0);

        // 2. Smooth noise gate.
        let abs1 = x1.abs();
        self.gate_env = self.gate_env_coeff * self.gate_env + (1.0 - self.gate_env_coeff) * abs1;
        let gate_db = linear_to_db(self.gate_env as f32);
        let target_gate = if gate_db >= self.config.gate_threshold_db {
            1.0
        } else {
            // 6 dB soft transition knee below threshold to avoid hard chatter.
            let below = (self.config.gate_threshold_db - gate_db).clamp(0.0, 6.0);
            let t = below / 6.0;
            1.0 - t as f64 * (1.0 - self.gate_floor_lin)
        };
        let g_coeff = if target_gate > self.gate_gain {
            self.gate_att_coeff
        } else {
            self.gate_rel_coeff
        };
        self.gate_gain = g_coeff * self.gate_gain + (1.0 - g_coeff) * target_gate;
        let x2 = x1 * self.gate_gain;

        // 3. Split-band 5–9 kHz sibilance de-esser.
        let sib = self.deess_bp.process(x2);
        let sib_abs = sib.abs();
        let d_coeff = if sib_abs > self.deess_env {
            self.deess_att_coeff
        } else {
            self.deess_rel_coeff
        };
        self.deess_env = d_coeff * self.deess_env + (1.0 - d_coeff) * sib_abs;
        let sib_db = linear_to_db(self.deess_env as f32);
        let x3 = if sib_db > self.config.deess_threshold_db {
            let over = sib_db - self.config.deess_threshold_db;
            // 4:1 attenuation on the sibilant band, capped at deess_max_reduction_db.
            let red_db = (over * 0.75).min(self.config.deess_max_reduction_db.max(0.0));
            let band_gain = db_to_linear(-red_db) as f64;
            x2 - (1.0 - band_gain) * sib
        } else {
            x2
        };

        // 4. Soft-knee vocal dynamics compressor + makeup gain.
        let abs3 = x3.abs();
        let c_coeff = if abs3 > self.comp_env {
            self.comp_att_coeff
        } else {
            self.comp_rel_coeff
        };
        self.comp_env = c_coeff * self.comp_env + (1.0 - c_coeff) * abs3;
        let env_db = linear_to_db(self.comp_env as f32);
        let ratio = self.config.comp_ratio.max(1.0);
        let knee = self.config.comp_knee_db.max(0.0);
        let thr = self.config.comp_threshold_db;
        let comp_red_db = if knee > 0.0 && env_db > thr - 0.5 * knee && env_db < thr + 0.5 * knee {
            let d = env_db - (thr - 0.5 * knee);
            (1.0 - 1.0 / ratio) * (d * d) / (2.0 * knee)
        } else if env_db >= thr + 0.5 * knee {
            (env_db - thr) * (1.0 - 1.0 / ratio)
        } else {
            0.0
        };
        let comp_gain = (db_to_linear(-comp_red_db) as f64) * self.comp_makeup_lin;
        let x4 = x3 * comp_gain;

        // 5. Brickwall peak limiter (instant attack, smooth release).
        let abs4 = x4.abs();
        let needed_gain = if abs4 > self.lim_ceiling_lin {
            self.lim_ceiling_lin / abs4
        } else {
            1.0
        };
        if needed_gain < self.lim_gain {
            self.lim_gain = needed_gain;
        } else {
            self.lim_gain = self.lim_rel_coeff * self.lim_gain + (1.0 - self.lim_rel_coeff) * 1.0;
        }
        let mut y = x4 * self.lim_gain;
        if y > self.lim_ceiling_lin {
            y = self.lim_ceiling_lin;
        } else if y < -self.lim_ceiling_lin {
            y = -self.lim_ceiling_lin;
        }
        y as f32
    }

    /// Processes a slice of mono `f32` samples in place.
    pub fn process_in_place(&mut self, samples: &mut [f32]) {
        for s in samples.iter_mut() {
            *s = self.process_sample(*s);
        }
    }
}

/// Convenience one-click voice cleanup helper operating in place on mono PCM.
pub fn cleanup_voice_one_click(
    samples: &mut [f32],
    sample_rate: u32,
    config: &VoiceCleanupConfig,
) {
    let mut chain = VoiceCleanupChain::new(sample_rate, *config);
    chain.process_in_place(samples);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(freq_hz: f64, amp: f64, sample_rate: u32, num_samples: usize) -> Vec<f32> {
        let mut out = Vec::with_capacity(num_samples);
        for i in 0..num_samples {
            let phase = 2.0 * PI * freq_hz * (i as f64) / (sample_rate as f64);
            let (s, _) = sin_cos_f64(phase);
            out.push((amp * s) as f32);
        }
        out
    }

    fn rms(samples: &[f32]) -> f64 {
        let mut sum = 0.0;
        for &s in samples {
            let v = s as f64;
            sum += v * v;
        }
        sqrt_f64(sum / samples.len().max(1) as f64)
    }

    #[test]
    fn detects_120_bpm_click_track_and_snaps_cuts() {
        let sr = 48_000u32;
        let duration_sec = 6usize;
        let mut audio = vec![0.0f32; sr as usize * duration_sec];

        // 120 BPM => 1 beat every 500 ms (24,000 samples).
        let beat_interval = (sr as usize) / 2;
        let pulse_len = 600usize; // 12.5 ms percussive transient
        for beat in 0..12 {
            let start = beat * beat_interval + 4800; // 100 ms initial offset
            for i in 0..pulse_len {
                if start + i < audio.len() {
                    let decay = exp_f64(-(i as f64) / 140.0);
                    let (s, _) = sin_cos_f64(2.0 * PI * 180.0 * (i as f64) / (sr as f64));
                    audio[start + i] = (0.9 * decay * s) as f32;
                }
            }
        }

        let analysis = detect_beats(&audio, sr, &BeatDetectorConfig::default());
        assert!(
            (analysis.bpm - 120.0).abs() <= 2.5,
            "expected ~120 BPM, got {:.2} BPM (confidence={:.2}, onsets={:?})",
            analysis.bpm,
            analysis.confidence,
            analysis.onsets_ms
        );
        assert!(analysis.onsets_ms.len() >= 10);
        assert!(!analysis.beat_grid_ms.is_empty());

        // Test snap_cut_to_beat within and outside tolerance.
        let beats = [500u64, 1000, 1500, 2000];
        assert_eq!(snap_cut_to_beat(1035, &beats, 50), 1000);
        assert_eq!(snap_cut_to_beat(1465, &beats, 50), 1500);
        assert_eq!(snap_cut_to_beat(1250, &beats, 50), 1250); // outside tolerance
        assert_eq!(snap_cut_to_beat(750, &beats, 250), 500); // tie breaks earlier
    }

    #[test]
    fn highpass_attenuates_rumble_and_passes_voice_fundamental() {
        let sr = 48_000u32;
        let n = 48_000usize;
        let mut hpf_low = Biquad::butterworth_highpass(80.0, sr as f64);
        let mut rumble = sine_wave(25.0, 0.5, sr, n);
        for s in &mut rumble {
            *s = hpf_low.process(*s as f64) as f32;
        }
        let rumble_rms = rms(&rumble[n / 2..]);

        let mut hpf_mid = Biquad::butterworth_highpass(80.0, sr as f64);
        let mut voice = sine_wave(400.0, 0.5, sr, n);
        for s in &mut voice {
            *s = hpf_mid.process(*s as f64) as f32;
        }
        let voice_rms = rms(&voice[n / 2..]);

        // 25 Hz should be heavily attenuated (> 18 dB down), 400 Hz virtually untouched.
        assert!(
            rumble_rms < 0.05,
            "expected 25 Hz rumble attenuated, rms={rumble_rms}"
        );
        assert!(
            voice_rms > 0.33,
            "expected 400 Hz voice preserved, rms={voice_rms}"
        );
    }

    #[test]
    fn voice_cleanup_gates_noise_tames_sibilance_and_limits_peaks() {
        let sr = 48_000u32;
        let cfg = VoiceCleanupConfig::default();

        // 1. Quiet background hiss (-58 dBFS) should be gated down significantly.
        let mut quiet = sine_wave(500.0, db_to_linear(-58.0) as f64, sr, 24_000);
        let in_quiet_rms = rms(&quiet[12_000..]);
        cleanup_voice_one_click(&mut quiet, sr, &cfg);
        let out_quiet_rms = rms(&quiet[12_000..]);
        assert!(
            out_quiet_rms < in_quiet_rms * 0.25,
            "noise gate failed to attenuate quiet floor: in={in_quiet_rms}, out={out_quiet_rms}"
        );

        // 2. Harsh 7 kHz sibilance should be attenuated relative to a 1 kHz midtone of equal input.
        let mut sib = sine_wave(7_000.0, 0.4, sr, 24_000);
        let mut mid = sine_wave(1_000.0, 0.4, sr, 24_000);
        cleanup_voice_one_click(&mut sib, sr, &cfg);
        cleanup_voice_one_click(&mut mid, sr, &cfg);
        let sib_rms = rms(&sib[12_000..]);
        let mid_rms = rms(&mid[12_000..]);
        assert!(
            sib_rms < mid_rms * 0.7,
            "de-esser failed to tame 7 kHz sibilance: sib_rms={sib_rms}, mid_rms={mid_rms}"
        );

        // 3. Hot transient (+6 dB over full scale) must be brickwall-limited to ceiling (-1 dBFS).
        let mut hot = sine_wave(300.0, 2.0, sr, 12_000);
        cleanup_voice_one_click(&mut hot, sr, &cfg);
        let ceiling = db_to_linear(cfg.limiter_ceiling_db);
        let peak = hot.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
        assert!(
            peak <= ceiling + 1e-4,
            "limiter exceeded ceiling: peak={peak}, ceiling={ceiling}"
        );
    }
}
