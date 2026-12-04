// SPDX-License-Identifier: GPL-3.0-only
//! Sidechain dialogue-aware Auto-Ducker and ITU-R BS.1770-4 / EBU R128 Loudness Normalizer.
//!
//! Pure `no_std` + `alloc`, `#![forbid(unsafe_code)]` DSP primitives for Splicy:
//! - [`AutoDucker`]: attack/hold/release sidechain envelope follower that attenuates a
//!   music bed by `duck_db` whenever dialogue RMS exceeds `threshold_db`.
//! - [`measure_integrated_lufs`]: K-weighted (ITU-R BS.1770-4) gated integrated loudness
//!   measurement in LUFS.
//! - [`measure_true_peak_dbtp`]: 4x-oversampled inter-sample true-peak meter in dBTP.
//! - [`normalize_to_lufs`]: normalizes stereo audio to a target LUFS (e.g. `-14.0 LUFS`
//!   for YouTube/web delivery) while respecting a true-peak ceiling (e.g. `-1.0 dBTP`).

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::{LN_10, LN_2, PI};

/// Standard YouTube / web streaming integrated loudness target (`-14.0 LUFS`).
pub const YOUTUBE_TARGET_LUFS: f32 = -14.0;
/// Standard streaming true-peak ceiling (`-1.0 dBTP`).
pub const DEFAULT_TRUE_PEAK_CEILING_DBTP: f32 = -1.0;

// ---------------------------------------------------------------------------
// Pure `no_std`, `#![forbid(unsafe_code)]` math helpers
// ---------------------------------------------------------------------------

#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return 0.0;
    }
    // Initial guess from IEEE-754 exponent halving, then 6 Newton-Raphson steps.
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
    // Decompose x = m * 2^e with m in [1.0, 2.0).
    let bits = x.to_bits();
    let exp_raw = ((bits >> 52) & 0x7ff) as i32;
    let mut e = exp_raw - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffffu64) | 0x3ff0_0000_0000_0000u64);
    // Center m around 1.0 in [sqrt(0.5), sqrt(2.0)] for rapid atanh convergence.
    if m > core::f64::consts::SQRT_2 {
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
fn log10_f64(x: f64) -> f64 {
    ln_f64(x) / LN_10
}

#[inline]
fn exp_f64(x: f64) -> f64 {
    if x < -700.0 {
        return 0.0;
    }
    if x > 700.0 {
        return f64::INFINITY;
    }
    // Range reduction: x = k * ln(2) + r, |r| <= ln(2)/2
    let k_f = (x / LN_2) + if x >= 0.0 { 0.5 } else { -0.5 };
    let k = k_f as i32;
    let r = x - (k as f64) * LN_2;

    // Degree-12 Taylor polynomial for exp(r)
    let mut sum = 1.0;
    let mut term = 1.0;
    for i in 1..=12 {
        term *= r / (i as f64);
        sum += term;
    }

    // Scale by 2^k via IEEE-754 exponent bits
    let exp_bits = ((k + 1023) as u64) << 52;
    sum * f64::from_bits(exp_bits)
}

#[inline]
fn tan_f64(x: f64) -> f64 {
    // Valid for |x| < pi/2 (filter frequencies well below Nyquist).
    let x2 = x * x;
    // Sin and cos via Taylor series (exact to <1e-13 for |x| < pi/2).
    let mut sin_sum = x;
    let mut sin_term = x;
    let mut cos_sum = 1.0;
    let mut cos_term = 1.0;
    for k in 1..=10 {
        cos_term = -cos_term * x2 / ((2 * k - 1) * (2 * k)) as f64;
        cos_sum += cos_term;
        sin_term = -sin_term * x2 / ((2 * k) * (2 * k + 1)) as f64;
        sin_sum += sin_term;
    }
    sin_sum / cos_sum
}

/// Convert decibels to linear amplitude gain (`10^(db / 20)`).
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return if db.is_sign_negative() { 0.0 } else { f32::INFINITY };
    }
    exp_f64(f64::from(db) * LN_10 / 20.0) as f32
}

/// Convert linear amplitude (`>= 0.0`) to decibels (`20 * log10(linear)`).
/// Returns `f32::NEG_INFINITY` for `linear <= 0.0`.
#[inline]
pub fn linear_to_db(linear: f32) -> f32 {
    if linear <= 0.0 || !linear.is_finite() {
        return f32::NEG_INFINITY;
    }
    (20.0 * log10_f64(f64::from(linear))) as f32
}

// ---------------------------------------------------------------------------
// Sidechain Dialogue-Aware Auto-Ducker
// ---------------------------------------------------------------------------

/// Configuration for [`AutoDucker`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoDuckerConfig {
    /// Audio sample rate in Hz (e.g. `48_000`).
    pub sample_rate: u32,
    /// Sidechain voice RMS threshold in dBFS above which ducking engages (e.g. `-30.0`).
    pub threshold_db: f32,
    /// Attenuation depth in dB applied to the music bed when voice is active (e.g. `-12.0`).
    /// Both negative (`-12.0`) and positive (`12.0`) values are interpreted as attenuation
    /// so ducking never accidentally amplifies the music bed.
    pub duck_db: f32,
    /// Attack time constant in milliseconds (how fast music ducks when voice starts).
    pub attack_ms: f32,
    /// Hold time in milliseconds (how long ducking stays engaged after voice drops below threshold).
    pub hold_ms: f32,
    /// Release time constant in milliseconds (how fast music returns to 0 dB after hold expires).
    pub release_ms: f32,
    /// Sliding RMS detection window in milliseconds (default `10.0`).
    pub rms_window_ms: f32,
}

impl Default for AutoDuckerConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            threshold_db: -30.0,
            duck_db: -12.0,
            attack_ms: 25.0,
            hold_ms: 150.0,
            release_ms: 250.0,
            rms_window_ms: 10.0,
        }
    }
}

/// Sidechain dialogue-aware Auto-Ducker with sliding-RMS voice detector and
/// attack/hold/release gain-reduction envelope follower.
#[derive(Clone, Debug)]
pub struct AutoDucker {
    config: AutoDuckerConfig,
    rms_ring: Vec<f32>,
    rms_pos: usize,
    rms_sq_sum: f64,
    threshold_lin_sq: f64,
    target_duck_db: f32,
    attack_coeff: f32,
    release_coeff: f32,
    hold_samples: usize,
    hold_remaining: usize,
    gain_db: f32,
}

impl AutoDucker {
    /// Construct a new [`AutoDucker`] from `config`.
    pub fn new(config: AutoDuckerConfig) -> Self {
        let sr = config.sample_rate.max(1) as f64;
        let window_samples = ((sr * f64::from(config.rms_window_ms.max(0.5)) / 1000.0) as usize).max(1);
        let hold_samples = (sr * f64::from(config.hold_ms.max(0.0)) / 1000.0) as usize;
        let attack_coeff = time_const_coeff(config.attack_ms, sr);
        let release_coeff = time_const_coeff(config.release_ms, sr);
        let threshold_lin = f64::from(db_to_linear(config.threshold_db));
        let target_duck_db = -config.duck_db.abs();

        Self {
            config,
            rms_ring: vec![0.0; window_samples],
            rms_pos: 0,
            rms_sq_sum: 0.0,
            threshold_lin_sq: threshold_lin * threshold_lin,
            target_duck_db,
            attack_coeff,
            release_coeff,
            hold_samples,
            hold_remaining: 0,
            gain_db: 0.0,
        }
    }

    /// Return the active configuration.
    pub const fn config(&self) -> AutoDuckerConfig {
        self.config
    }

    /// Reset envelope state and RMS detector history to unity gain (`0.0 dB`).
    pub fn reset(&mut self) {
        for s in &mut self.rms_ring {
            *s = 0.0;
        }
        self.rms_pos = 0;
        self.rms_sq_sum = 0.0;
        self.hold_remaining = 0;
        self.gain_db = 0.0;
    }

    /// Current gain reduction in dB (`<= 0.0`, where `0.0` is unity gain).
    #[inline]
    pub const fn current_gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Current linear gain multiplier (`<= 1.0`).
    #[inline]
    pub fn current_gain_linear(&self) -> f32 {
        db_to_linear(self.gain_db)
    }

    /// Advance the sidechain detector and envelope follower by one sample of voice power `voice_sq`.
    #[inline]
    fn step_envelope(&mut self, voice_sq: f32) -> f32 {
        let old = self.rms_ring[self.rms_pos];
        self.rms_ring[self.rms_pos] = voice_sq;
        self.rms_pos += 1;
        if self.rms_pos >= self.rms_ring.len() {
            self.rms_pos = 0;
        }
        self.rms_sq_sum = (self.rms_sq_sum + f64::from(voice_sq) - f64::from(old)).max(0.0);
        let mean_sq = self.rms_sq_sum / (self.rms_ring.len() as f64);

        if mean_sq > self.threshold_lin_sq {
            // Voice active: attack toward target_duck_db and reload hold timer.
            self.hold_remaining = self.hold_samples;
            self.gain_db =
                self.target_duck_db + self.attack_coeff * (self.gain_db - self.target_duck_db);
        } else if self.hold_remaining > 0 {
            // Hold phase: keep current ducking level until hold timer expires.
            self.hold_remaining -= 1;
        } else {
            // Release phase: smoothly return toward 0.0 dB.
            self.gain_db *= self.release_coeff;
            if self.gain_db.abs() < 1e-4 {
                self.gain_db = 0.0;
            }
        }

        db_to_linear(self.gain_db)
    }

    /// Process a single stereo music frame against a stereo voice sidechain frame.
    #[inline]
    pub fn process_sample(&mut self, music: [f32; 2], voice_sidechain: [f32; 2]) -> [f32; 2] {
        let voice_sq = 0.5
            * (voice_sidechain[0] * voice_sidechain[0]
                + voice_sidechain[1] * voice_sidechain[1]);
        let gain = self.step_envelope(voice_sq);
        [music[0] * gain, music[1] * gain]
    }

    /// Process stereo music frames in place using `voice_sidechain` as the dialogue detector.
    ///
    /// Processes `music.len().min(voice_sidechain.len())` frames.
    pub fn process_stereo_in_place(
        &mut self,
        music: &mut [[f32; 2]],
        voice_sidechain: &[[f32; 2]],
    ) {
        let len = music.len().min(voice_sidechain.len());
        for i in 0..len {
            music[i] = self.process_sample(music[i], voice_sidechain[i]);
        }
    }

    /// Process mono music samples in place using mono `voice_sidechain`.
    pub fn process_mono_in_place(&mut self, music: &mut [f32], voice_sidechain: &[f32]) {
        let len = music.len().min(voice_sidechain.len());
        for i in 0..len {
            let v = voice_sidechain[i];
            let gain = self.step_envelope(v * v);
            music[i] *= gain;
        }
    }
}

#[inline]
fn time_const_coeff(time_ms: f32, sample_rate: f64) -> f32 {
    if time_ms <= 0.0 || !time_ms.is_finite() {
        return 0.0;
    }
    let samples = sample_rate * f64::from(time_ms) / 1000.0;
    exp_f64(-1.0 / samples) as f32
}

// ---------------------------------------------------------------------------
// ITU-R BS.1770-4 K-Weighting + Gated Integrated LUFS + True-Peak Normalizer
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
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
    const fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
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
}

/// Construct the 2-stage ITU-R BS.1770-4 K-weighting filter pair for `sample_rate`.
fn k_weighting_filters(sample_rate: u32) -> (Biquad, Biquad) {
    if sample_rate == 48_000 {
        // Exact ITU-R BS.1770-4 reference coefficients at 48 kHz.
        let shelf = Biquad::new(
            1.53512485958697,
            -2.69169618940638,
            1.19839281085285,
            -1.69065929318241,
            0.73248077421585,
        );
        let rlb = Biquad::new(
            1.0,
            -2.0,
            1.0,
            -1.99004745483398,
            0.99007225036621,
        );
        return (shelf, rlb);
    }

    let fs = sample_rate.max(8_000) as f64;

    // Stage 1: High-shelf pre-filter (+3.999843853973347 dB, f0 = 1681.974450955533 Hz, Q = 0.7071752369554196)
    let db = 3.999843853973347;
    let f0_s = 1681.974450955533;
    let q_s = 0.7071752369554196;
    let k_s = tan_f64(PI * f0_s / fs);
    let vh = exp_f64(db * LN_10 / 20.0);
    let vb = exp_f64(0.4996667741545416 * db * LN_10 / 20.0);
    let a0_s = 1.0 + k_s / q_s + k_s * k_s;
    let shelf = Biquad::new(
        (vh + vb * k_s / q_s + k_s * k_s) / a0_s,
        2.0 * (k_s * k_s - vh) / a0_s,
        (vh - vb * k_s / q_s + k_s * k_s) / a0_s,
        2.0 * (k_s * k_s - 1.0) / a0_s,
        (1.0 - k_s / q_s + k_s * k_s) / a0_s,
    );

    // Stage 2: High-pass RLB weighting filter (f0 = 38.13547087602444 Hz, Q = 0.5003270373238773)
    let f0_h = 38.13547087602444;
    let q_h = 0.5003270373238773;
    let k_h = tan_f64(PI * f0_h / fs);
    let a0_h = 1.0 + k_h / q_h + k_h * k_h;
    let rlb = Biquad::new(
        1.0,
        -2.0,
        1.0,
        2.0 * (k_h * k_h - 1.0) / a0_h,
        (1.0 - k_h / q_h + k_h * k_h) / a0_h,
    );

    (shelf, rlb)
}

/// Measure ITU-R BS.1770-4 / EBU R128 gated integrated loudness in LUFS.
///
/// Uses 2-stage K-weighting, 400 ms gating blocks with 75% overlap (100 ms hop),
/// `-70.0 LUFS` absolute gate, and `-10.0 LU` relative gate.
///
/// For buffers shorter than 400 ms, falls back to a single K-weighted block over
/// the available samples so short clips still report a valid LUFS value.
/// Returns `f32::NEG_INFINITY` for silence or empty input.
pub fn measure_integrated_lufs(samples: &[[f32; 2]], sample_rate: u32) -> f32 {
    if samples.is_empty() || sample_rate == 0 {
        return f32::NEG_INFINITY;
    }

    let (mut shelf_l, mut rlb_l) = k_weighting_filters(sample_rate);
    let (mut shelf_r, mut rlb_r) = k_weighting_filters(sample_rate);

    let mut filtered = Vec::with_capacity(samples.len());
    for &[l, r] in samples {
        let fl = rlb_l.process(shelf_l.process(f64::from(l)));
        let fr = rlb_r.process(shelf_r.process(f64::from(r)));
        filtered.push(fl * fl + fr * fr);
    }

    let block_len = ((sample_rate as usize) * 400 / 1000).max(1);
    let hop_len = (block_len / 4).max(1);

    // Short buffer fallback (< 400 ms): single K-weighted block.
    if filtered.len() < block_len {
        let sum: f64 = filtered.iter().copied().sum();
        let mean_energy = sum / (filtered.len() as f64);
        if mean_energy <= 0.0 {
            return f32::NEG_INFINITY;
        }
        let lufs = -0.691 + 10.0 * log10_f64(mean_energy);
        return if lufs <= -70.0 {
            f32::NEG_INFINITY
        } else {
            lufs as f32
        };
    }

    // Build prefix sums for O(1) block energy queries across 75%-overlapping 400 ms blocks.
    let mut prefix = Vec::with_capacity(filtered.len() + 1);
    prefix.push(0.0f64);
    let mut acc = 0.0f64;
    for &e in &filtered {
        acc += e;
        prefix.push(acc);
    }

    let mut block_energies: Vec<(f64, f64)> = Vec::new();
    let mut start = 0usize;
    while start + block_len <= filtered.len() {
        let block_sum = prefix[start + block_len] - prefix[start];
        let mean_energy = block_sum / (block_len as f64);
        if mean_energy > 0.0 {
            let l_j = -0.691 + 10.0 * log10_f64(mean_energy);
            if l_j > -70.0 {
                block_energies.push((mean_energy, l_j));
            }
        }
        start += hop_len;
    }

    if block_energies.is_empty() {
        return f32::NEG_INFINITY;
    }

    // Relative gate threshold = ungated_lufs - 10.0 LU.
    let abs_mean: f64 =
        block_energies.iter().map(|&(e, _)| e).sum::<f64>() / (block_energies.len() as f64);
    let rel_threshold = -0.691 + 10.0 * log10_f64(abs_mean) - 10.0;

    let mut rel_sum = 0.0f64;
    let mut rel_count = 0usize;
    for &(e, l_j) in &block_energies {
        if l_j > rel_threshold {
            rel_sum += e;
            rel_count += 1;
        }
    }

    if rel_count == 0 {
        return f32::NEG_INFINITY;
    }

    let integrated = -0.691 + 10.0 * log10_f64(rel_sum / (rel_count as f64));
    integrated as f32
}

/// Measure 4x-oversampled inter-sample true peak in dBTP using cubic Catmull-Rom interpolation.
///
/// Returns `f32::NEG_INFINITY` for silence or empty input.
pub fn measure_true_peak_dbtp(samples: &[[f32; 2]]) -> f32 {
    if samples.is_empty() {
        return f32::NEG_INFINITY;
    }

    let mut peak = 0.0f32;
    let n = samples.len();

    for ch in 0..2 {
        for i in 0..n {
            let s0 = samples[i][ch].abs();
            if s0 > peak {
                peak = s0;
            }
            // 4x oversampling sub-samples at t = 0.25, 0.50, 0.75 between i and i + 1.
            if i + 1 < n {
                let p0 = if i > 0 { samples[i - 1][ch] } else { samples[i][ch] };
                let p1 = samples[i][ch];
                let p2 = samples[i + 1][ch];
                let p3 = if i + 2 < n { samples[i + 2][ch] } else { samples[i + 1][ch] };

                for &t in &[0.25f32, 0.50f32, 0.75f32] {
                    let t2 = t * t;
                    let t3 = t2 * t;
                    let y = 0.5
                        * ((2.0 * p1)
                            + (-p0 + p2) * t
                            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
                    let ay = y.abs();
                    if ay > peak {
                        peak = ay;
                    }
                }
            }
        }
    }

    linear_to_db(peak)
}

/// Report returned by [`normalize_to_lufs`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizationResult {
    /// Measured integrated loudness before normalization (LUFS).
    pub input_lufs: f32,
    /// Measured integrated loudness after normalization (LUFS).
    pub output_lufs: f32,
    /// Measured true peak before normalization (dBTP).
    pub input_true_peak_dbtp: f32,
    /// Measured true peak after normalization (dBTP).
    pub output_true_peak_dbtp: f32,
    /// Linear gain applied in dB.
    pub applied_gain_db: f32,
    /// `true` if gain was capped to prevent exceeding `true_peak_ceiling_dbtp`.
    pub peak_limited: bool,
}

/// Normalize stereo audio in place to `target_lufs` (e.g. [`YOUTUBE_TARGET_LUFS`] = `-14.0 LUFS`)
/// while capping gain so the 4x true peak never exceeds `true_peak_ceiling_dbtp`
/// (e.g. [`DEFAULT_TRUE_PEAK_CEILING_DBTP`] = `-1.0 dBTP`).
pub fn normalize_to_lufs(
    samples: &mut [[f32; 2]],
    sample_rate: u32,
    target_lufs: f32,
    true_peak_ceiling_dbtp: f32,
) -> NormalizationResult {
    let input_lufs = measure_integrated_lufs(samples, sample_rate);
    let input_true_peak_dbtp = measure_true_peak_dbtp(samples);

    if !input_lufs.is_finite() || !input_true_peak_dbtp.is_finite() {
        return NormalizationResult {
            input_lufs,
            output_lufs: input_lufs,
            input_true_peak_dbtp,
            output_true_peak_dbtp: input_true_peak_dbtp,
            applied_gain_db: 0.0,
            peak_limited: false,
        };
    }

    let desired_gain_db = target_lufs - input_lufs;
    let max_gain_db = true_peak_ceiling_dbtp - input_true_peak_dbtp;
    let (applied_gain_db, peak_limited) = if desired_gain_db > max_gain_db {
        (max_gain_db, true)
    } else {
        (desired_gain_db, false)
    };

    let gain_lin = db_to_linear(applied_gain_db);
    for frame in samples.iter_mut() {
        frame[0] *= gain_lin;
        frame[1] *= gain_lin;
    }

    let output_lufs = measure_integrated_lufs(samples, sample_rate);
    let output_true_peak_dbtp = measure_true_peak_dbtp(samples);

    NormalizationResult {
        input_lufs,
        output_lufs,
        input_true_peak_dbtp,
        output_true_peak_dbtp,
        applied_gain_db,
        peak_limited,
    }
}

/// Compute RMS amplitude of a stereo slice (utility for tests and meters).
pub fn stereo_rms(samples: &[[f32; 2]]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for &[l, r] in samples {
        sum += 0.5 * (f64::from(l) * f64::from(l) + f64::from(r) * f64::from(r));
    }
    sqrt_f64(sum / (samples.len() as f64)) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_stereo(freq_hz: f64, amp: f32, sample_rate: u32, len: usize) -> Vec<[f32; 2]> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            // Simple no_std-friendly phase via core sin approximation is not needed in std tests,
            // but let's use f64::sin which is available when std is linked in host tests, or Taylor.
            let phase = 2.0 * PI * freq_hz * (i as f64) / (sample_rate as f64);
            let s = (phase.sin() as f32) * amp;
            out.push([s, s]);
        }
        out
    }

    #[test]
    fn auto_ducker_attenuates_holds_and_releases() {
        let sr = 48_000u32;
        let cfg = AutoDuckerConfig {
            sample_rate: sr,
            threshold_db: -26.0,
            duck_db: -12.0,
            attack_ms: 10.0,
            hold_ms: 50.0,
            release_ms: 40.0,
            rms_window_ms: 5.0,
        };
        let mut ducker = AutoDucker::new(cfg);

        // 1.0 s total:
        // [0.0..0.1s]: voice silent -> music untouched (~0 dB)
        // [0.1..0.4s]: loud dialogue (0.3 amp, ~-13 dBFS RMS) -> music ducked by ~-12 dB
        // [0.4..0.44s]: voice silent, inside 50 ms hold -> stays ducked near -12 dB
        // [0.44..1.0s]: voice silent, after hold -> releases smoothly back toward 0 dB
        let n = sr as usize;
        let mut music = vec![[0.5f32, 0.5f32]; n];
        let mut voice = vec![[0.0f32, 0.0f32]; n];
        for i in (sr as usize / 10)..(sr as usize * 4 / 10) {
            let phase = 2.0 * PI * 300.0 * (i as f64) / (sr as f64);
            let s = (phase.sin() as f32) * 0.3;
            voice[i] = [s, s];
        }

        ducker.process_stereo_in_place(&mut music, &voice);

        // Before dialogue: unity gain
        let pre_rms = stereo_rms(&music[0..4000]);
        assert!((pre_rms - 0.5).abs() < 1e-4, "pre-dialogue music should be untouched: {pre_rms}");

        // Steady-state during dialogue (0.3s..0.38s): attenuated by ~12 dB (~0.251 * 0.5 = 0.1256)
        let ducked_rms = stereo_rms(&music[14_400..18_240]);
        let expected_ducked = 0.5 * db_to_linear(-12.0);
        assert!(
            (ducked_rms - expected_ducked).abs() < 0.01,
            "expected ducked RMS ~{expected_ducked}, got {ducked_rms}"
        );

        // Inside hold window (0.41s..0.43s): still strongly ducked
        let hold_rms = stereo_rms(&music[19_680..20_640]);
        assert!(
            hold_rms < 0.2,
            "music should remain ducked during hold window, got {hold_rms}"
        );

        // End of release (0.9s..1.0s): recovered back near 0.5
        let post_rms = stereo_rms(&music[43_200..48_000]);
        assert!(
            (post_rms - 0.5).abs() < 0.01,
            "music should recover after release, got {post_rms}"
        );
    }

    #[test]
    fn measure_lufs_and_normalize_to_youtube_target() {
        let sr = 48_000u32;
        // 1.5 seconds of quiet 1 kHz stereo sine (-28 dBFS peak -> ~-28 LUFS)
        let mut audio = sine_stereo(1000.0, 0.04, sr, sr as usize * 3 / 2);

        let before = measure_integrated_lufs(&audio, sr);
        assert!(
            before > -32.0 && before < -24.0,
            "unexpected initial LUFS for 0.04 amp 1kHz sine: {before}"
        );

        let report = normalize_to_lufs(
            &mut audio,
            sr,
            YOUTUBE_TARGET_LUFS,
            DEFAULT_TRUE_PEAK_CEILING_DBTP,
        );
        assert!(!report.peak_limited, "moderate sine should not hit -1 dBTP ceiling");
        assert!(
            (report.output_lufs - YOUTUBE_TARGET_LUFS).abs() < 0.15,
            "expected output LUFS ~{}, got {}",
            YOUTUBE_TARGET_LUFS,
            report.output_lufs
        );
        assert!(
            report.output_true_peak_dbtp <= DEFAULT_TRUE_PEAK_CEILING_DBTP + 0.01,
            "true peak exceeded ceiling: {}",
            report.output_true_peak_dbtp
        );
    }

    #[test]
    fn normalize_respects_true_peak_ceiling_on_spiky_signal() {
        let sr = 48_000u32;
        // Very quiet body with a sharp transient spike so reaching -14 LUFS would clip > -1 dBTP.
        let mut audio = sine_stereo(1000.0, 0.02, sr, sr as usize);
        audio[24_000] = [0.9, 0.9];

        let report = normalize_to_lufs(
            &mut audio,
            sr,
            YOUTUBE_TARGET_LUFS,
            DEFAULT_TRUE_PEAK_CEILING_DBTP,
        );
        assert!(report.peak_limited, "spiky signal should engage true-peak ceiling");
        assert!(
            report.output_true_peak_dbtp <= DEFAULT_TRUE_PEAK_CEILING_DBTP + 0.05,
            "true peak {} exceeded ceiling {}",
            report.output_true_peak_dbtp,
            DEFAULT_TRUE_PEAK_CEILING_DBTP
        );
    }

    #[test]
    fn silence_is_handled_gracefully() {
        let mut silence = vec![[0.0f32, 0.0f32]; 24_000];
        assert!(measure_integrated_lufs(&silence, 48_000).is_infinite());
        assert!(measure_true_peak_dbtp(&silence).is_infinite());
        let res = normalize_to_lufs(
            &mut silence,
            48_000,
            YOUTUBE_TARGET_LUFS,
            DEFAULT_TRUE_PEAK_CEILING_DBTP,
        );
        assert_eq!(res.applied_gain_db, 0.0);
        assert!(!res.peak_limited);
        assert!(silence.iter().all(|&f| f == [0.0, 0.0]));
    }
}
