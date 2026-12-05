// SPDX-License-Identifier: GPL-3.0-only
//! WSOLA Time-Stretching & Hermite Pitch-Shifting (`#![no_std]` + `alloc`).
//!
//! Features:
//! - [`WsolaStretcher`]: Waveform Similarity Overlap-Add (WSOLA) time-stretcher
//!   supporting `tempo_ratio` in `0.25..=4.0` using periodic Hann windows (50%
//!   overlap COLA) and normalized cross-correlation similarity alignment to prevent
//!   phase-smearing and metallic artifacts.
//! - Stereo-linked stretching ([`WsolaStretcher::stretch_stereo`]) that aligns both
//!   channels using the mono-sum similarity offset to preserve stereo imaging.
//! - 4-point cubic Hermite (Catmull-Rom) resampling ([`hermite_interpolate`],
//!   [`resample_hermite_mono`], [`resample_hermite_stereo`]).
//! - [`PitchShifter`]: duration-preserving pitch shifter (`semitones` in
//!   `-12.0..=+12.0`) combining WSOLA time-stretching with cubic Hermite resampling.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, TAU};

use crate::synth_engine::{exp2_f32, sin_f32};

/// Minimum supported WSOLA tempo ratio (`0.25x` speed = `4x` duration).
pub const MIN_TEMPO_RATIO: f32 = 0.25;
/// Maximum supported WSOLA tempo ratio (`4.0x` speed = `0.25x` duration).
pub const MAX_TEMPO_RATIO: f32 = 4.0;

/// Minimum supported pitch shift in semitones (`-1` octave).
pub const MIN_PITCH_SEMITONES: f32 = -12.0;
/// Maximum supported pitch shift in semitones (`+1` octave).
pub const MAX_PITCH_SEMITONES: f32 = 12.0;

/// Default WSOLA analysis/synthesis window length in samples (~23.2 ms at 44.1 kHz).
pub const DEFAULT_WINDOW_SIZE: usize = 1024;
/// Default WSOLA similarity search radius in samples (`±256` samples).
pub const DEFAULT_SEARCH_TOLERANCE: usize = 256;

#[inline]
fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

#[inline]
fn round_f64_to_usize(x: f64) -> usize {
    if x <= 0.0 {
        0
    } else {
        (x + 0.5) as usize
    }
}

#[inline]
fn round_f64_to_isize(x: f64) -> isize {
    if x >= 0.0 {
        (x + 0.5) as isize
    } else {
        (x - 0.5) as isize
    }
}

/// Build a periodic Hann window of length `len` (`w[i] + w[i + len/2] == 1.0`).
fn build_hann_window(len: usize) -> Vec<f32> {
    let mut win = vec![0.0f32; len];
    if len == 0 {
        return win;
    }
    let inv_len = TAU / (len as f32);
    for (i, slot) in win.iter_mut().enumerate() {
        *slot = 0.5 * (1.0 - cos_f32((i as f32) * inv_len));
    }
    win
}

/// Configuration for [`WsolaStretcher`] and [`PitchShifter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WsolaConfig {
    /// Analysis/synthesis window length in samples (forced even, >= 16).
    pub window_size: usize,
    /// Maximum similarity search offset `±search_tolerance` samples around nominal position.
    pub search_tolerance: usize,
}

impl Default for WsolaConfig {
    fn default() -> Self {
        Self {
            window_size: DEFAULT_WINDOW_SIZE,
            search_tolerance: DEFAULT_SEARCH_TOLERANCE,
        }
    }
}

impl WsolaConfig {
    /// Create a validated [`WsolaConfig`] with an even `window_size >= 16`.
    pub const fn new(window_size: usize, search_tolerance: usize) -> Self {
        let mut w = if window_size < 16 { 16 } else { window_size };
        if w % 2 != 0 {
            w += 1;
        }
        Self {
            window_size: w,
            search_tolerance,
        }
    }
}

/// Pure-Rust `#![no_std]` WSOLA (Waveform Similarity Overlap-Add) time-stretcher.
#[derive(Clone, Debug)]
pub struct WsolaStretcher {
    config: WsolaConfig,
    hann: Vec<f32>,
}

impl Default for WsolaStretcher {
    fn default() -> Self {
        Self::new(WsolaConfig::default())
    }
}

impl WsolaStretcher {
    /// Construct a new WSOLA time-stretcher with precomputed periodic Hann window.
    pub fn new(config: WsolaConfig) -> Self {
        let cfg = WsolaConfig::new(config.window_size, config.search_tolerance);
        let hann = build_hann_window(cfg.window_size);
        Self { config: cfg, hann }
    }

    /// Return the validated configuration.
    #[inline]
    pub const fn config(&self) -> WsolaConfig {
        self.config
    }

    /// Time-stretch a mono audio buffer by `tempo_ratio` (`0.25..=4.0`).
    ///
    /// - `tempo_ratio = 1.0`: preserves duration and waveform.
    /// - `tempo_ratio = 2.0`: plays 2x faster (`output.len() ≈ input.len() / 2`).
    /// - `tempo_ratio = 0.5`: plays 0.5x slower (`output.len() ≈ input.len() * 2`).
    pub fn stretch_mono(&self, input: &[f32], tempo_ratio: f32) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let ratio = clamp_tempo_ratio(tempo_ratio);
        if (ratio - 1.0).abs() < 1e-6 {
            return input.to_vec();
        }

        let target_len = round_f64_to_usize((input.len() as f64) / (ratio as f64)).max(1);
        if input.len() < 16 {
            return resample_hermite_mono(input, target_len);
        }

        let (win_size, custom_hann) = self.effective_window(input.len());
        let hann = custom_hann.as_deref().unwrap_or(&self.hann);
        let hs = win_size / 2;
        let max_start = input.len() - win_size;
        let delta = self.config.search_tolerance.min(win_size / 2);

        let mut out = vec![0.0f32; target_len];
        let mut weights = vec![0.0f32; target_len];

        // Frame 0: place at input offset 0
        overlap_add_mono(input, 0, &mut out, &mut weights, 0, hann);
        let mut prev_actual: usize = 0;

        let mut frame_idx: usize = 1;
        let mut out_pos: usize = hs;
        while out_pos < target_len {
            let nominal = round_f64_to_isize((frame_idx as f64) * (hs as f64) * (ratio as f64));
            let natural_pos = prev_actual + hs;
            let best_offset = find_best_offset_mono(
                input,
                natural_pos,
                nominal,
                delta,
                max_start,
                hs,
            );
            overlap_add_mono(input, best_offset, &mut out, &mut weights, out_pos, hann);
            prev_actual = best_offset;
            frame_idx += 1;
            out_pos += hs;
        }

        normalize_overlap(&mut out, &weights);
        out
    }

    /// Time-stretch a stereo audio buffer by `tempo_ratio` (`0.25..=4.0`).
    ///
    /// Cross-correlation similarity is computed on the mono sum so left and right
    /// channels always share the exact same splice offset, preserving stereo imaging.
    pub fn stretch_stereo(
        &self,
        left: &[f32],
        right: &[f32],
        tempo_ratio: f32,
    ) -> (Vec<f32>, Vec<f32>) {
        let len = left.len().min(right.len());
        if len == 0 {
            return (Vec::new(), Vec::new());
        }
        let left = &left[..len];
        let right = &right[..len];

        let ratio = clamp_tempo_ratio(tempo_ratio);
        if (ratio - 1.0).abs() < 1e-6 {
            return (left.to_vec(), right.to_vec());
        }

        let target_len = round_f64_to_usize((len as f64) / (ratio as f64)).max(1);
        if len < 16 {
            return resample_hermite_stereo(left, right, target_len);
        }

        let (win_size, custom_hann) = self.effective_window(len);
        let hann = custom_hann.as_deref().unwrap_or(&self.hann);
        let hs = win_size / 2;
        let max_start = len - win_size;
        let delta = self.config.search_tolerance.min(win_size / 2);

        // Mono sum for phase-coherent stereo cross-correlation.
        let mut mono = Vec::with_capacity(len);
        for i in 0..len {
            mono.push(0.5 * (left[i] + right[i]));
        }

        let mut out_l = vec![0.0f32; target_len];
        let mut out_r = vec![0.0f32; target_len];
        let mut weights = vec![0.0f32; target_len];

        overlap_add_stereo(left, right, 0, &mut out_l, &mut out_r, &mut weights, 0, hann);
        let mut prev_actual: usize = 0;

        let mut frame_idx: usize = 1;
        let mut out_pos: usize = hs;
        while out_pos < target_len {
            let nominal = round_f64_to_isize((frame_idx as f64) * (hs as f64) * (ratio as f64));
            let natural_pos = prev_actual + hs;
            let best_offset = find_best_offset_mono(
                &mono,
                natural_pos,
                nominal,
                delta,
                max_start,
                hs,
            );
            overlap_add_stereo(
                left,
                right,
                best_offset,
                &mut out_l,
                &mut out_r,
                &mut weights,
                out_pos,
                hann,
            );
            prev_actual = best_offset;
            frame_idx += 1;
            out_pos += hs;
        }

        normalize_overlap(&mut out_l, &weights);
        normalize_overlap(&mut out_r, &weights);
        (out_l, out_r)
    }

    fn effective_window(&self, input_len: usize) -> (usize, Option<Vec<f32>>) {
        if input_len >= self.config.window_size {
            (self.config.window_size, None)
        } else {
            let w = (input_len & !1).max(16).min(input_len & !1);
            (w, Some(build_hann_window(w)))
        }
    }
}

/// Clamp `tempo_ratio` to the supported `[MIN_TEMPO_RATIO, MAX_TEMPO_RATIO]` range.
#[inline]
pub fn clamp_tempo_ratio(tempo_ratio: f32) -> f32 {
    if !tempo_ratio.is_finite() {
        1.0
    } else {
        tempo_ratio.clamp(MIN_TEMPO_RATIO, MAX_TEMPO_RATIO)
    }
}

/// Clamp pitch shift in semitones to `[MIN_PITCH_SEMITONES, MAX_PITCH_SEMITONES]`.
#[inline]
pub fn clamp_pitch_semitones(semitones: f32) -> f32 {
    if !semitones.is_finite() {
        0.0
    } else {
        semitones.clamp(MIN_PITCH_SEMITONES, MAX_PITCH_SEMITONES)
    }
}

/// Find the input start offset in `[nominal - delta, nominal + delta]` (clamped to
/// `0..=max_start`) that maximizes normalized cross-correlation with the natural
/// continuation segment `input[natural_pos .. natural_pos + compare_len]`.
fn find_best_offset_mono(
    input: &[f32],
    natural_pos: usize,
    nominal: isize,
    delta: usize,
    max_start: usize,
    hs: usize,
) -> usize {
    let min_off = (nominal - delta as isize).max(0) as usize;
    let max_off = (nominal + delta as isize).clamp(0, max_start as isize) as usize;
    let clamped_nominal = nominal.clamp(0, max_start as isize) as usize;

    if min_off >= max_off {
        return clamped_nominal;
    }

    let compare_len = hs.min(input.len().saturating_sub(natural_pos));
    if compare_len < 4 {
        return clamped_nominal;
    }

    let template = &input[natural_pos..natural_pos + compare_len];
    let mut ref_energy = 0.0f32;
    for &s in template {
        ref_energy += s * s;
    }
    // If the natural continuation is effectively silent, stay at nominal position.
    if ref_energy < 1e-12 {
        return clamped_nominal;
    }

    // Two-stage coarse-to-fine search:
    // Stage 1: stride 4 over candidate offsets (and stride 2 over samples) to find
    // the best neighborhood quickly.
    let mut best_off = clamped_nominal;
    let mut best_score = f32::NEG_INFINITY;

    let mut off = min_off;
    while off <= max_off {
        let score = ncc_score(template, &input[off..off + compare_len], 2);
        if score > best_score {
            best_score = score;
            best_off = off;
        }
        off += 4;
    }

    // Stage 2: exact sample-accurate refinement around `best_off` (and `clamped_nominal`).
    let mut refine_best = best_off;
    let mut refine_score = f32::NEG_INFINITY;

    let r_min = best_off.saturating_sub(4).max(min_off);
    let r_max = (best_off + 4).min(max_off);
    for cand in r_min..=r_max {
        let score = ncc_score(template, &input[cand..cand + compare_len], 1);
        if score > refine_score {
            refine_score = score;
            refine_best = cand;
        }
    }

    // Also evaluate exact `clamped_nominal` in case of a tie or 1.0x pass-through.
    let nom_score = ncc_score(template, &input[clamped_nominal..clamped_nominal + compare_len], 1);
    if nom_score >= refine_score - 1e-6 {
        return clamped_nominal;
    }

    refine_best
}

/// Signed squared normalized cross-correlation proxy:
/// `sign(dot) * dot^2 / (energy_b + eps)`.
/// Strictly monotonic with NCC (since `energy_a` is constant across candidates),
/// avoiding `sqrt` in the inner search loop.
#[inline]
fn ncc_score(a: &[f32], b: &[f32], step: usize) -> f32 {
    let mut dot = 0.0f32;
    let mut energy_b = 0.0f32;
    let mut i = 0;
    let len = a.len().min(b.len());
    while i < len {
        let av = a[i];
        let bv = b[i];
        dot += av * bv;
        energy_b += bv * bv;
        i += step;
    }
    let denom = energy_b + 1e-12;
    if dot >= 0.0 {
        (dot * dot) / denom
    } else {
        -(dot * dot) / denom
    }
}

#[inline]
fn overlap_add_mono(
    input: &[f32],
    in_start: usize,
    out: &mut [f32],
    weights: &mut [f32],
    out_start: usize,
    hann: &[f32],
) {
    let max_n = hann
        .len()
        .min(input.len().saturating_sub(in_start))
        .min(out.len().saturating_sub(out_start));
    for i in 0..max_n {
        let w = hann[i];
        out[out_start + i] += input[in_start + i] * w;
        weights[out_start + i] += w;
    }
}

#[allow(clippy::too_many_arguments)]
#[inline]
fn overlap_add_stereo(
    in_l: &[f32],
    in_r: &[f32],
    in_start: usize,
    out_l: &mut [f32],
    out_r: &mut [f32],
    weights: &mut [f32],
    out_start: usize,
    hann: &[f32],
) {
    let max_n = hann
        .len()
        .min(in_l.len().saturating_sub(in_start))
        .min(in_r.len().saturating_sub(in_start))
        .min(out_l.len().saturating_sub(out_start));
    for i in 0..max_n {
        let w = hann[i];
        out_l[out_start + i] += in_l[in_start + i] * w;
        out_r[out_start + i] += in_r[in_start + i] * w;
        weights[out_start + i] += w;
    }
}

#[inline]
fn normalize_overlap(out: &mut [f32], weights: &[f32]) {
    for (sample, &w) in out.iter_mut().zip(weights.iter()) {
        if w > 1e-6 {
            *sample /= w;
        }
    }
}

// ---------------------------------------------------------------------------
// 4-Point Cubic Hermite (Catmull-Rom) Interpolation & Resampling
// ---------------------------------------------------------------------------

/// 4-point cubic Hermite (Catmull-Rom) interpolation between `y1` (`frac = 0.0`)
/// and `y2` (`frac = 1.0`), using neighbors `y0` and `y3` for C1-continuous tangents.
#[inline]
pub fn hermite_interpolate(y0: f32, y1: f32, y2: f32, y3: f32, frac: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * frac + c2) * frac + c1) * frac + c0
}

#[inline]
fn sample_clamped(buf: &[f32], idx: isize) -> f32 {
    if buf.is_empty() {
        return 0.0;
    }
    let clamped = idx.clamp(0, (buf.len() - 1) as isize) as usize;
    buf[clamped]
}

/// Resample a mono buffer to `target_len` samples using 4-point cubic Hermite interpolation.
pub fn resample_hermite_mono(input: &[f32], target_len: usize) -> Vec<f32> {
    if input.is_empty() || target_len == 0 {
        return Vec::new();
    }
    if target_len == input.len() {
        return input.to_vec();
    }
    if input.len() == 1 {
        return vec![input[0]; target_len];
    }

    let mut out = Vec::with_capacity(target_len);
    let step = if target_len > 1 {
        ((input.len() - 1) as f64) / ((target_len - 1) as f64)
    } else {
        0.0
    };

    for i in 0..target_len {
        let pos = (i as f64) * step;
        let idx = pos as isize;
        let frac = (pos - (idx as f64)) as f32;
        let y0 = sample_clamped(input, idx - 1);
        let y1 = sample_clamped(input, idx);
        let y2 = sample_clamped(input, idx + 1);
        let y3 = sample_clamped(input, idx + 2);
        out.push(hermite_interpolate(y0, y1, y2, y3, frac));
    }
    out
}

/// Resample a stereo buffer to `target_len` frames using 4-point cubic Hermite interpolation.
pub fn resample_hermite_stereo(
    left: &[f32],
    right: &[f32],
    target_len: usize,
) -> (Vec<f32>, Vec<f32>) {
    (
        resample_hermite_mono(left, target_len),
        resample_hermite_mono(right, target_len),
    )
}

// ---------------------------------------------------------------------------
// Duration-Preserving Pitch Shifter (WSOLA + Hermite Resampling)
// ---------------------------------------------------------------------------

/// Duration-preserving pitch shifter (`semitones` in `-12.0..=+12.0`).
///
/// Shifts pitch by `p = 2^(semitones / 12)` while preserving exact buffer length:
/// 1. Time-stretches the signal via [`WsolaStretcher`] with `tempo_ratio = 1 / p`
///    (yielding length `≈ N * p` at original pitch).
/// 2. Resamples back to exact length `N` via 4-point cubic Hermite interpolation
///    (scaling pitch by `p` and restoring original duration).
#[derive(Clone, Debug)]
pub struct PitchShifter {
    stretcher: WsolaStretcher,
}

impl Default for PitchShifter {
    fn default() -> Self {
        Self::new(WsolaConfig::default())
    }
}

impl PitchShifter {
    /// Create a new [`PitchShifter`] backed by [`WsolaStretcher`].
    pub fn new(config: WsolaConfig) -> Self {
        Self {
            stretcher: WsolaStretcher::new(config),
        }
    }

    /// Borrow the underlying [`WsolaStretcher`].
    #[inline]
    pub fn stretcher(&self) -> &WsolaStretcher {
        &self.stretcher
    }

    /// Pitch-shift a mono buffer by `semitones` (`-12.0..=+12.0`), preserving exact duration.
    pub fn shift_mono(&self, input: &[f32], semitones: f32) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let s = clamp_pitch_semitones(semitones);
        if s.abs() < 1e-6 {
            return input.to_vec();
        }
        let pitch_factor = exp2_f32(s / 12.0);
        let tempo_ratio = 1.0 / pitch_factor;
        let stretched = self.stretcher.stretch_mono(input, tempo_ratio);
        resample_hermite_mono(&stretched, input.len())
    }

    /// Pitch-shift a stereo buffer by `semitones` (`-12.0..=+12.0`), preserving exact duration
    /// and stereo phase coherence.
    pub fn shift_stereo(
        &self,
        left: &[f32],
        right: &[f32],
        semitones: f32,
    ) -> (Vec<f32>, Vec<f32>) {
        let len = left.len().min(right.len());
        if len == 0 {
            return (Vec::new(), Vec::new());
        }
        let left = &left[..len];
        let right = &right[..len];

        let s = clamp_pitch_semitones(semitones);
        if s.abs() < 1e-6 {
            return (left.to_vec(), right.to_vec());
        }
        let pitch_factor = exp2_f32(s / 12.0);
        let tempo_ratio = 1.0 / pitch_factor;
        let (sl, sr) = self.stretcher.stretch_stereo(left, right, tempo_ratio);
        resample_hermite_stereo(&sl, &sr, len)
    }

    /// Simultaneously time-stretch (`tempo_ratio` in `0.25..=4.0`) and pitch-shift
    /// (`semitones` in `-12.0..=+12.0`) a mono buffer.
    pub fn stretch_and_shift_mono(
        &self,
        input: &[f32],
        tempo_ratio: f32,
        semitones: f32,
    ) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        let ratio = clamp_tempo_ratio(tempo_ratio);
        let s = clamp_pitch_semitones(semitones);
        let target_len = round_f64_to_usize((input.len() as f64) / (ratio as f64)).max(1);
        let pitch_factor = exp2_f32(s / 12.0);
        // Combined WSOLA ratio = tempo_ratio / pitch_factor, clamped to valid WSOLA bounds.
        let wsola_ratio = clamp_tempo_ratio(ratio / pitch_factor);
        let stretched = self.stretcher.stretch_mono(input, wsola_ratio);
        resample_hermite_mono(&stretched, target_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SR: f32 = 44_100.0;

    fn sine_wave(freq_hz: f32, len: usize, sample_rate: f32) -> Vec<f32> {
        let mut buf = Vec::with_capacity(len);
        for i in 0..len {
            buf.push(sin_f32(TAU * freq_hz * (i as f32) / sample_rate));
        }
        buf
    }

    /// Estimate fundamental frequency in Hz from positive-going zero crossings in the
    /// interior of `buf` (skipping edge transients).
    fn estimate_freq_hz(buf: &[f32], sample_rate: f32) -> f32 {
        let margin = (buf.len() / 8).max(64).min(buf.len() / 3);
        let slice = &buf[margin..buf.len().saturating_sub(margin)];
        let mut crossings = Vec::new();
        for i in 1..slice.len() {
            let a = slice[i - 1];
            let b = slice[i];
            if a <= 0.0 && b > 0.0 {
                let frac = -a / (b - a);
                crossings.push((i - 1) as f32 + frac);
            }
        }
        assert!(
            crossings.len() >= 4,
            "not enough zero crossings ({}) to estimate frequency",
            crossings.len()
        );
        let span = crossings[crossings.len() - 1] - crossings[0];
        let cycles = (crossings.len() - 1) as f32;
        (cycles / span) * sample_rate
    }

    #[test]
    fn wsola_identity_reconstructs_signal_and_clamps_bounds() {
        let stretcher = WsolaStretcher::default();
        let src = sine_wave(440.0, 8192, TEST_SR);

        let id = stretcher.stretch_mono(&src, 1.0);
        assert_eq!(id.len(), src.len());
        let max_err = id
            .iter()
            .zip(src.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err < 1e-6, "1.0x stretch should be exact, got err={max_err}");

        // Extreme ratios clamp safely to [0.25, 4.0] and produce finite bounded output.
        let slow = stretcher.stretch_mono(&src, 0.1); // clamps to 0.25 -> 4x len
        assert_eq!(slow.len(), src.len() * 4);
        assert!(slow.iter().all(|s| s.is_finite() && s.abs() <= 1.2));

        let fast = stretcher.stretch_mono(&src, 10.0); // clamps to 4.0 -> 0.25x len
        assert_eq!(fast.len(), src.len() / 4);
        assert!(fast.iter().all(|s| s.is_finite() && s.abs() <= 1.2));
    }

    #[test]
    fn wsola_time_stretch_changes_duration_while_preserving_pitch() {
        let stretcher = WsolaStretcher::default();
        let src = sine_wave(440.0, 22_050, TEST_SR); // 0.5s at 440 Hz

        // 0.5x tempo -> double duration, same 440 Hz pitch
        let slower = stretcher.stretch_mono(&src, 0.5);
        assert_eq!(slower.len(), 44_100);
        let freq_slower = estimate_freq_hz(&slower, TEST_SR);
        assert!(
            (freq_slower - 440.0).abs() < 6.0,
            "expected ~440 Hz at 0.5x tempo, got {freq_slower:.2} Hz"
        );

        // 2.0x tempo -> half duration, same 440 Hz pitch
        let faster = stretcher.stretch_mono(&src, 2.0);
        assert_eq!(faster.len(), 11_025);
        let freq_faster = estimate_freq_hz(&faster, TEST_SR);
        assert!(
            (freq_faster - 440.0).abs() < 6.0,
            "expected ~440 Hz at 2.0x tempo, got {freq_faster:.2} Hz"
        );
    }

    #[test]
    fn wsola_stereo_stretch_preserves_inter_channel_coherence() {
        let stretcher = WsolaStretcher::default();
        let len = 16_384;
        let left = sine_wave(330.0, len, TEST_SR);
        // Right channel is an inverted-polarity / attenuated copy of left.
        let right: Vec<f32> = left.iter().map(|&s| -0.5 * s).collect();

        let (out_l, out_r) = stretcher.stretch_stereo(&left, &right, 0.75);
        assert_eq!(out_l.len(), out_r.len());
        assert!((out_l.len() as isize - ((len as f64 / 0.75) as isize)).abs() <= 2);

        // Because both channels share identical splice offsets, out_r == -0.5 * out_l.
        let max_stereo_err = out_l
            .iter()
            .zip(out_r.iter())
            .map(|(&l, &r)| (r + 0.5 * l).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_stereo_err < 1e-5,
            "stereo phase/gain relationship drifted: err={max_stereo_err}"
        );
    }

    #[test]
    fn pitch_shifter_shifts_frequency_while_preserving_exact_duration() {
        let shifter = PitchShifter::default();
        let src = sine_wave(440.0, 22_050, TEST_SR);

        // +12 semitones -> +1 octave (880 Hz), exact same length
        let up_oct = shifter.shift_mono(&src, 12.0);
        assert_eq!(up_oct.len(), src.len());
        let f_up = estimate_freq_hz(&up_oct, TEST_SR);
        assert!(
            (f_up - 880.0).abs() < 12.0,
            "expected ~880 Hz at +12 st, got {f_up:.2} Hz"
        );

        // -12 semitones -> -1 octave (220 Hz), exact same length
        let down_oct = shifter.shift_mono(&src, -12.0);
        assert_eq!(down_oct.len(), src.len());
        let f_down = estimate_freq_hz(&down_oct, TEST_SR);
        assert!(
            (f_down - 220.0).abs() < 6.0,
            "expected ~220 Hz at -12 st, got {f_down:.2} Hz"
        );

        // +7 semitones -> perfect fifth (~659.25 Hz), exact same length
        let up_fifth = shifter.shift_mono(&src, 7.0);
        assert_eq!(up_fifth.len(), src.len());
        let f_fifth = estimate_freq_hz(&up_fifth, TEST_SR);
        assert!(
            (f_fifth - 659.25).abs() < 10.0,
            "expected ~659.25 Hz at +7 st, got {f_fifth:.2} Hz"
        );
    }

    #[test]
    fn hermite_interpolation_hits_control_points_and_quadratic_exactness() {
        // Endpoints t=0 -> y1, t=1 -> y2
        assert!((hermite_interpolate(0.0, 1.0, 2.0, 3.0, 0.0) - 1.0).abs() < 1e-6);
        assert!((hermite_interpolate(0.0, 1.0, 2.0, 3.0, 1.0) - 2.0).abs() < 1e-6);
        // Linear signal y(x) = x at x = -1, 0, 1, 2 -> y(0.25) = 0.25
        assert!((hermite_interpolate(-1.0, 0.0, 1.0, 2.0, 0.25) - 0.25).abs() < 1e-6);
        // Quadratic signal y(x) = x^2 at x = -1, 0, 1, 2 -> y(0.5) = 0.25
        assert!((hermite_interpolate(1.0, 0.0, 1.0, 4.0, 0.5) - 0.25).abs() < 1e-6);
    }
}
