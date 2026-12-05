// SPDX-License-Identifier: GPL-3.0-only
//! Whisper-compatible 16 kHz log-Mel spectrogram front-end (`#![no_std]` + `alloc`).
//!
//! Pipeline:
//! 1. 400-sample (25 ms) periodic Hann window with 160-sample (10 ms) hop at 16 kHz.
//! 2. 400-point DFT power spectrum (201 bins), as Whisper's `N_FFT = 400` (a radix-2 FFT is
//!    used instead when a custom filterbank asks for a power-of-two size).
//! 3. 80 triangular Slaney-scale Mel filterbanks spanning `0..=8000 Hz`.
//! 4. Whisper's scaling: `log10`, clip to `max - 8.0`, then `(x + 4.0) / 4.0`.

use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::{LN_2, PI};

/// Whisper audio sample rate (16 kHz mono).
pub const WHISPER_SAMPLE_RATE: u32 = 16_000;
/// Analysis window length in samples (25 ms at 16 kHz).
pub const WHISPER_WIN_LENGTH: usize = 400;
/// Hop length in samples (10 ms at 16 kHz).
pub const WHISPER_HOP_LENGTH: usize = 160;
/// Transform size (Whisper's `N_FFT`, equal to the window length).
pub const WHISPER_N_FFT: usize = 400;
/// Number of non-negative FFT frequency bins (`N_FFT / 2 + 1`).
pub const WHISPER_N_FREQS: usize = WHISPER_N_FFT / 2 + 1;
/// Number of Whisper Mel frequency bins.
pub const WHISPER_N_MELS: usize = 80;
/// Minimum Mel filterbank frequency (Hz).
pub const WHISPER_F_MIN: f32 = 0.0;
/// Maximum Mel filterbank frequency (Nyquist at 16 kHz).
pub const WHISPER_F_MAX: f32 = 8_000.0;
/// Floor applied before `log10` to avoid `-inf`.
pub const LOG_MEL_FLOOR: f32 = 1.0e-10;
/// Dynamic range in decades (80 dB) retained below the global spectrogram peak.
pub const LOG_MEL_DYNAMIC_RANGE: f32 = 8.0;

// ---------------------------------------------------------------------------
// Pure `no_std` floating-point math helpers (IEEE-754 f64/f32)
// ---------------------------------------------------------------------------

/// Accurate `no_std` `(sin(x), cos(x))` in `f64` using quadrant reduction + Taylor series.
pub(crate) fn sin_cos_f64(x: f64) -> (f64, f64) {
    const TWO_PI: f64 = 2.0 * PI;
    const HALF_PI: f64 = 0.5 * PI;

    // Reduce to [-pi, pi].
    let k = (x / TWO_PI) as i64;
    let mut r = x - (k as f64) * TWO_PI;
    if r > PI {
        r -= TWO_PI;
    } else if r < -PI {
        r += TWO_PI;
    }

    // Reduce to [-pi/2, pi/2] tracking cos sign.
    let mut cos_sign = 1.0_f64;
    if r > HALF_PI {
        r = PI - r;
        cos_sign = -1.0;
    } else if r < -HALF_PI {
        r = -PI - r;
        cos_sign = -1.0;
    }

    // Further reduce to [-pi/4, pi/4] for rapid convergence.
    let swap = r.abs() > 0.25 * PI;
    let t = if swap {
        if r >= 0.0 {
            HALF_PI - r
        } else {
            -HALF_PI - r
        }
    } else {
        r
    };

    let t2 = t * t;
    // sin(t) ~= t - t^3/6 + t^5/120 - t^7/5040 + t^9/362880 - t^11/39916800
    let s = t
        * (1.0
            + t2 * (-1.0 / 6.0
                + t2 * (1.0 / 120.0
                    + t2 * (-1.0 / 5040.0
                        + t2 * (1.0 / 362_880.0 - t2 / 39_916_800.0)))));
    // cos(t) ~= 1 - t^2/2 + t^4/24 - t^6/720 + t^8/40320 - t^10/3628800
    let c = 1.0
        + t2 * (-0.5
            + t2 * (1.0 / 24.0
                + t2 * (-1.0 / 720.0
                    + t2 * (1.0 / 40_320.0 - t2 / 3_628_800.0))));

    if swap {
        let sin_r = if r >= 0.0 { c } else { -c };
        let cos_r = s.abs() * cos_sign;
        (sin_r, cos_r)
    } else {
        (s, c * cos_sign)
    }
}

/// Accurate `no_std` natural logarithm `ln(x)` for `x > 0.0`.
pub(crate) fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 || x.is_nan() {
        return f64::NEG_INFINITY;
    }
    if x == 1.0 {
        return 0.0;
    }
    // Extract IEEE-754 exponent and mantissa m in [1.0, 2.0).
    let bits = x.to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let mut e = exp_bits - 1023;
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | (1023_u64 << 52));

    // Shift m into [sqrt(0.5), sqrt(2.0)] so |y| <= 0.1716.
    if m > 1.414_213_562_373_095_1 {
        m *= 0.5;
        e += 1;
    }

    let y = (m - 1.0) / (m + 1.0);
    let y2 = y * y;
    let series = y
        * (1.0
            + y2 * (1.0 / 3.0
                + y2 * (1.0 / 5.0
                    + y2 * (1.0 / 7.0
                        + y2 * (1.0 / 9.0
                            + y2 * (1.0 / 11.0 + y2 * (1.0 / 13.0 + y2 / 15.0)))))));
    2.0 * series + (e as f64) * LN_2
}

/// Accurate `no_std` base-10 logarithm `log10(x)` for `x > 0.0`.
pub(crate) fn log10_f32(x: f32) -> f32 {
    const INV_LN_10: f64 = 0.434_294_481_903_251_8;
    (ln_f64(x as f64) * INV_LN_10) as f32
}

/// Accurate `no_std` exponential `exp(x)` in `f64`.
pub(crate) fn exp_f64(x: f64) -> f64 {
    if x < -709.0 {
        return 0.0;
    }
    if x > 709.0 {
        return f64::INFINITY;
    }
    let scaled = x / LN_2;
    let k = if scaled >= 0.0 {
        (scaled + 0.5) as i32
    } else {
        (scaled - 0.5) as i32
    };
    let r = x - (k as f64) * LN_2;
    // Horner evaluation of sum_{n=0}^{12} r^n / n!
    let poly = 1.0
        + r * (1.0
            + r * (1.0 / 2.0
                + r * (1.0 / 6.0
                    + r * (1.0 / 24.0
                        + r * (1.0 / 120.0
                            + r * (1.0 / 720.0
                                + r * (1.0 / 5_040.0
                                    + r * (1.0 / 40_320.0
                                        + r * (1.0 / 362_880.0
                                            + r * (1.0 / 3_628_800.0
                                                + r * (1.0 / 39_916_800.0
                                                    + r / 479_001_600.0)))))))))));
    // Scale by 2^k via IEEE-754 exponent.
    let exp_bits = ((k + 1023).clamp(1, 2046) as u64) << 52;
    poly * f64::from_bits(exp_bits)
}

/// Accurate `no_std` square root `sqrt(x)` in `f32`.
pub(crate) fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    // Halve IEEE-754 exponent for a tight initial guess, then 5 Newton iterations in f64.
    let xd = x as f64;
    let bits = xd.to_bits();
    let guess_bits = (bits >> 1) + (0x3ff0_0000_0000_0000_u64 >> 1);
    let mut y = f64::from_bits(guess_bits);
    for _ in 0..5 {
        y = 0.5 * (y + xd / y);
    }
    y as f32
}

// ---------------------------------------------------------------------------
// Slaney Mel scale conversions
// ---------------------------------------------------------------------------

/// Converts frequency in Hz to Slaney Mel scale (linear below 1000 Hz, log above).
pub fn hz_to_mel_slaney(hz: f32) -> f32 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP; // 15.0
    const LOGSTEP: f64 = 0.068_751_777_420_949_12; // ln(6.4) / 27.0

    let f = (hz.max(0.0)) as f64;
    if f >= MIN_LOG_HZ {
        (MIN_LOG_MEL + ln_f64(f / MIN_LOG_HZ) / LOGSTEP) as f32
    } else {
        (f / F_SP) as f32
    }
}

/// Converts Slaney Mel value back to frequency in Hz.
pub fn mel_to_hz_slaney(mel: f32) -> f32 {
    const F_SP: f64 = 200.0 / 3.0;
    const MIN_LOG_HZ: f64 = 1000.0;
    const MIN_LOG_MEL: f64 = MIN_LOG_HZ / F_SP; // 15.0
    const LOGSTEP: f64 = 0.068_751_777_420_949_12; // ln(6.4) / 27.0

    let m = (mel.max(0.0)) as f64;
    if m >= MIN_LOG_MEL {
        (MIN_LOG_HZ * exp_f64(LOGSTEP * (m - MIN_LOG_MEL))) as f32
    } else {
        (m * F_SP) as f32
    }
}

// ---------------------------------------------------------------------------
// Mel Filterbank & Radix-2 FFT
// ---------------------------------------------------------------------------

/// Precomputed Slaney-scale triangular Mel filterbank and periodic Hann window.
#[derive(Clone, Debug)]
pub struct MelFilterbank {
    sample_rate: u32,
    n_fft: usize,
    win_length: usize,
    hop_length: usize,
    n_mels: usize,
    n_freqs: usize,
    f_min: f32,
    f_max: f32,
    /// Periodic Hann window of length `win_length`.
    window: Vec<f32>,
    /// Row-major filter weights of shape `[n_mels, n_freqs]`.
    weights: Vec<f32>,
    /// Center frequencies in Hz for each Mel band (`len == n_mels`).
    center_freqs_hz: Vec<f32>,
    /// `(cos, sin)` of `2*pi*j/n_fft` for `j in 0..n_fft`, for the direct DFT used when
    /// `n_fft` isn't a power of two (empty otherwise).
    twiddles: Vec<(f32, f32)>,
}

impl MelFilterbank {
    /// Creates the standard Whisper 16 kHz front-end filterbank:
    /// 400-sample Hann window, 160-sample hop, 400-point transform, 80 Slaney Mel bins (`0..=8000 Hz`).
    pub fn whisper_default() -> Self {
        Self::new(
            WHISPER_SAMPLE_RATE,
            WHISPER_N_FFT,
            WHISPER_WIN_LENGTH,
            WHISPER_HOP_LENGTH,
            WHISPER_N_MELS,
            WHISPER_F_MIN,
            WHISPER_F_MAX,
        )
    }

    /// Creates a custom Slaney-scale triangular Mel filterbank.
    ///
    /// # Panics
    /// Panics if `n_fft < 2`, `win_length == 0`, `win_length > n_fft`,
    /// `hop_length == 0`, `n_mels == 0`, or `f_max <= f_min`.
    pub fn new(
        sample_rate: u32,
        n_fft: usize,
        win_length: usize,
        hop_length: usize,
        n_mels: usize,
        f_min: f32,
        f_max: f32,
    ) -> Self {
        assert!(n_fft >= 2, "n_fft must be >= 2");
        assert!(win_length > 0 && win_length <= n_fft, "win_length must be in 1..=n_fft");
        assert!(hop_length > 0, "hop_length must be > 0");
        assert!(n_mels > 0, "n_mels must be > 0");
        assert!(f_max > f_min && f_min >= 0.0, "require 0 <= f_min < f_max");

        let n_freqs = n_fft / 2 + 1;

        // Periodic Hann window: w[n] = 0.5 * (1 - cos(2*pi*n / win_length))
        let mut window = Vec::with_capacity(win_length);
        for n in 0..win_length {
            let phase = (2.0 * PI * n as f64) / (win_length as f64);
            let (_, c) = sin_cos_f64(phase);
            window.push((0.5 * (1.0 - c)) as f32);
        }

        // n_mels + 2 equally spaced points on the Slaney Mel scale.
        let mel_min = hz_to_mel_slaney(f_min);
        let mel_max = hz_to_mel_slaney(f_max);
        let mut mel_hz = Vec::with_capacity(n_mels + 2);
        for i in 0..(n_mels + 2) {
            let frac = i as f32 / (n_mels + 1) as f32;
            mel_hz.push(mel_to_hz_slaney(mel_min + frac * (mel_max - mel_min)));
        }

        let center_freqs_hz = mel_hz[1..=n_mels].to_vec();

        // FFT bin frequencies: k * sample_rate / n_fft.
        let bin_hz = sample_rate as f32 / n_fft as f32;
        let mut weights = vec![0.0_f32; n_mels * n_freqs];

        for m in 0..n_mels {
            let f_left = mel_hz[m];
            let f_center = mel_hz[m + 1];
            let f_right = mel_hz[m + 2];
            let denom_left = (f_center - f_left).max(1.0e-12);
            let denom_right = (f_right - f_center).max(1.0e-12);
            // Slaney area normalization: 2 / (f_right - f_left).
            let enorm = 2.0 / (f_right - f_left).max(1.0e-12);

            let row = &mut weights[m * n_freqs..(m + 1) * n_freqs];
            for (k, w) in row.iter_mut().enumerate() {
                let freq = k as f32 * bin_hz;
                let lower = (freq - f_left) / denom_left;
                let upper = (f_right - freq) / denom_right;
                let tri = lower.min(upper);
                if tri > 0.0 {
                    *w = tri * enorm;
                }
            }
        }

        let twiddles = if n_fft.is_power_of_two() {
            Vec::new()
        } else {
            (0..n_fft)
                .map(|j| {
                    let (sn, c) = sin_cos_f64(2.0 * PI * j as f64 / n_fft as f64);
                    (c as f32, sn as f32)
                })
                .collect()
        };

        Self {
            sample_rate,
            n_fft,
            win_length,
            hop_length,
            n_mels,
            n_freqs,
            f_min,
            f_max,
            window,
            weights,
            center_freqs_hz,
            twiddles,
        }
    }

    pub fn sample_rate(&self) -> u32 { self.sample_rate }
    pub fn n_fft(&self) -> usize { self.n_fft }
    pub fn win_length(&self) -> usize { self.win_length }
    pub fn hop_length(&self) -> usize { self.hop_length }
    pub fn n_mels(&self) -> usize { self.n_mels }
    pub fn n_freqs(&self) -> usize { self.n_freqs }
    pub fn f_min(&self) -> f32 { self.f_min }
    pub fn f_max(&self) -> f32 { self.f_max }
    pub fn window(&self) -> &[f32] { &self.window }
    pub fn center_freqs_hz(&self) -> &[f32] { &self.center_freqs_hz }

    /// Filter weights for Mel band `mel` across the `n_freqs` FFT bins.
    pub fn band_weights(&self, mel: usize) -> &[f32] {
        &self.weights[mel * self.n_freqs..(mel + 1) * self.n_freqs]
    }

    /// Projects a single power-spectrum frame (`len >= n_freqs`) onto the Mel bands.
    pub fn apply_power_spectrum(&self, power_spec: &[f32], out_mels: &mut [f32]) {
        debug_assert!(power_spec.len() >= self.n_freqs);
        debug_assert!(out_mels.len() >= self.n_mels);
        for (m, out) in out_mels.iter_mut().take(self.n_mels).enumerate() {
            let row = self.band_weights(m);
            let mut acc = 0.0_f32;
            for k in 0..self.n_freqs {
                acc += row[k] * power_spec[k];
            }
            *out = acc;
        }
    }
}

/// Output of [`compute_log_mel`]: mel-major `[n_mels, n_frames]` tensor normalized to `[-1.0, 1.0]`.
#[derive(Clone, Debug, PartialEq)]
pub struct LogMelSpectrogram {
    pub n_mels: usize,
    pub n_frames: usize,
    /// Mel-major flattened values: `data[mel * n_frames + frame]`.
    pub data: Vec<f32>,
    /// Global maximum `log10` Mel energy observed before dynamic-range clamping.
    pub peak_log10: f32,
}

impl LogMelSpectrogram {
    /// Returns the normalized log-Mel value at `(mel, frame)`.
    #[inline]
    pub fn get(&self, mel: usize, frame: usize) -> f32 {
        self.data[mel * self.n_frames + frame]
    }

    /// Returns the time series slice for Mel band `mel` (`len == n_frames`).
    #[inline]
    pub fn mel_band(&self, mel: usize) -> &[f32] {
        &self.data[mel * self.n_frames..(mel + 1) * self.n_frames]
    }
}

/// In-place iterative Radix-2 Cooley-Tukey decimation-in-time FFT.
///
/// `re.len()` and `im.len()` must be equal powers of two.
pub fn fft_radix2_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    // Butterfly stages.
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle_step = -2.0 * PI / (len as f64);
        let (w_step_im, w_step_re) = sin_cos_f64(angle_step);

        let mut start = 0usize;
        while start < n {
            let mut w_re = 1.0_f64;
            let mut w_im = 0.0_f64;
            for k in 0..half {
                let even = start + k;
                let odd = even + half;

                let o_re = re[odd] as f64;
                let o_im = im[odd] as f64;
                let t_re = w_re * o_re - w_im * o_im;
                let t_im = w_re * o_im + w_im * o_re;

                let e_re = re[even] as f64;
                let e_im = im[even] as f64;

                re[even] = (e_re + t_re) as f32;
                im[even] = (e_im + t_im) as f32;
                re[odd] = (e_re - t_re) as f32;
                im[odd] = (e_im - t_im) as f32;

                let next_re = w_re * w_step_re - w_im * w_step_im;
                let next_im = w_re * w_step_im + w_im * w_step_re;
                w_re = next_re;
                w_im = next_im;
            }
            start += len;
        }
        len <<= 1;
    }
}

/// Power spectrum `|X[k]|^2` for `k in 0..power.len()` of the real signal `x`, by direct
/// DFT with a precomputed `(cos, sin)` table of `2*pi*j/x.len()` (any length).
fn real_dft_power(x: &[f32], twiddles: &[(f32, f32)], power: &mut [f32]) {
    let n = x.len();
    for (k, out) in power.iter_mut().enumerate() {
        let mut re = 0.0_f64;
        let mut im = 0.0_f64;
        let mut j = 0usize;
        for &v in x {
            let (c, s) = twiddles[j];
            re += (v * c) as f64;
            im -= (v * s) as f64;
            j += k;
            if j >= n {
                j -= n;
            }
        }
        *out = (re * re + im * im) as f32;
    }
}

/// Computes a Whisper-compatible log-Mel spectrogram from mono `f32` PCM samples
/// (nominally in `[-1.0, 1.0]` at `filterbank.sample_rate()`, default 16 kHz).
///
/// Framing uses centered zero-padding (`win_length / 2` on each side) with `hop_length`
/// stride, yielding `pcm.len().div_ceil(hop_length)` frames for non-empty input (e.g.
/// 100 frames per second at 16 kHz / 160-sample hop).
pub fn compute_log_mel(pcm: &[f32], filterbank: &MelFilterbank) -> LogMelSpectrogram {
    let n_mels = filterbank.n_mels;
    if pcm.is_empty() {
        return LogMelSpectrogram {
            n_mels,
            n_frames: 0,
            data: Vec::new(),
            peak_log10: log10_f32(LOG_MEL_FLOOR),
        };
    }

    let n_fft = filterbank.n_fft;
    let n_freqs = filterbank.n_freqs;
    let win_len = filterbank.win_length;
    let hop = filterbank.hop_length;
    let half_win = win_len / 2;
    let n_frames = (pcm.len() + hop - 1) / hop;

    let mut data = vec![0.0_f32; n_mels * n_frames];
    let mut re = vec![0.0_f32; n_fft];
    let mut im = vec![0.0_f32; n_fft];
    let mut power = vec![0.0_f32; n_freqs];
    let mut mel_frame = vec![0.0_f32; n_mels];

    let mut peak_log10 = f32::NEG_INFINITY;

    for frame in 0..n_frames {
        let center = (frame * hop) as isize;
        let start = center - (half_win as isize);

        for i in 0..win_len {
            let idx = start + (i as isize);
            let sample = if idx >= 0 && (idx as usize) < pcm.len() {
                pcm[idx as usize]
            } else {
                0.0
            };
            re[i] = sample * filterbank.window[i];
            im[i] = 0.0;
        }
        for i in win_len..n_fft {
            re[i] = 0.0;
            im[i] = 0.0;
        }

        if filterbank.twiddles.is_empty() {
            fft_radix2_in_place(&mut re, &mut im);
            for k in 0..n_freqs {
                power[k] = re[k] * re[k] + im[k] * im[k];
            }
        } else {
            real_dft_power(&re, &filterbank.twiddles, &mut power);
        }

        filterbank.apply_power_spectrum(&power, &mut mel_frame);

        for m in 0..n_mels {
            let energy = mel_frame[m].max(LOG_MEL_FLOOR);
            let lg = log10_f32(energy);
            if lg > peak_log10 {
                peak_log10 = lg;
            }
            data[m * n_frames + frame] = lg;
        }
    }

    // Whisper's scaling (`log_mel_spectrogram` in whisper/audio.py): the peak only sets the
    // clipping floor `max - 8.0`; every value then maps as `(x + 4.0) / 4.0`. Silence
    // (all at the 1e-10 floor) therefore maps to -1.5, as in Whisper.
    let min_log10 = peak_log10 - LOG_MEL_DYNAMIC_RANGE;
    for v in &mut data {
        *v = (v.max(min_log10) + 4.0) / 4.0;
    }

    LogMelSpectrogram {
        n_mels,
        n_frames,
        data,
        peak_log10,
    }
}

/// Convenience wrapper converting signed 16-bit PCM samples (`i16`) to `f32` in `[-1, 1]`
/// and computing the log-Mel spectrogram.
pub fn compute_log_mel_i16(pcm: &[i16], filterbank: &MelFilterbank) -> LogMelSpectrogram {
    let mut scaled = Vec::with_capacity(pcm.len());
    for &s in pcm {
        scaled.push(s as f32 * (1.0 / 32_768.0));
    }
    compute_log_mel(&scaled, filterbank)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_wave(freq_hz: f32, sample_rate: u32, n_samples: usize, amp: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(n_samples);
        for n in 0..n_samples {
            let phase = 2.0 * PI * (freq_hz as f64) * (n as f64) / (sample_rate as f64);
            let (s, _) = sin_cos_f64(phase);
            out.push((s as f32) * amp);
        }
        out
    }

    #[test]
    fn mel_1khz_sine_peak_localization() {
        let fb = MelFilterbank::whisper_default();
        assert_eq!(fb.n_mels(), 80);
        assert_eq!(fb.n_fft(), 400);
        assert_eq!(fb.n_freqs(), 201);
        assert_eq!(fb.win_length(), 400);
        assert_eq!(fb.hop_length(), 160);

        // 0.5 seconds of 1 kHz sine at 16 kHz (8000 samples -> 50 frames).
        let pcm = sine_wave(1_000.0, WHISPER_SAMPLE_RATE, 8_000, 0.8);
        let spec = compute_log_mel(&pcm, &fb);
        assert_eq!(spec.n_mels, 80);
        assert_eq!(spec.n_frames, 50);

        // Inspect an interior frame away from window edges.
        let mid_frame = 25;
        let mut best_mel = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for m in 0..spec.n_mels {
            let v = spec.get(m, mid_frame);
            if v > best_val {
                best_val = v;
                best_mel = m;
            }
        }

        // Expected Mel bin closest to 1000 Hz.
        let mut expected_mel = 0usize;
        let mut min_freq_err = f32::INFINITY;
        for (m, &cf) in fb.center_freqs_hz().iter().enumerate() {
            let err = (cf - 1_000.0).abs();
            if err < min_freq_err {
                min_freq_err = err;
                expected_mel = m;
            }
        }

        assert!(
            (best_mel as isize - expected_mel as isize).abs() <= 1,
            "1 kHz sine peaked at mel bin {best_mel} ({:.1} Hz), expected near bin {expected_mel} ({:.1} Hz)",
            fb.center_freqs_hz()[best_mel],
            fb.center_freqs_hz()[expected_mel],
        );
        // The tone's band holds the spectrogram peak; distant bands sit far below it.
        let global_max = spec.data.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!((best_val - global_max).abs() < 1.0e-6);
        assert!(spec.get(75, mid_frame) < best_val - 1.0, "distant high bin should be quiet");
        assert!(spec.get(0, mid_frame) < best_val - 1.0, "distant DC bin should be quiet");
    }

    #[test]
    fn log_mel_dynamic_range_and_bounds() {
        let fb = MelFilterbank::whisper_default();

        // Combine a strong 1 kHz tone with a very quiet (-100 dB) 4 kHz tone.
        // The -100 dB tone falls below the 80 dB (8.0 decade) dynamic-range clamp,
        // so all values must remain strictly within [-1.0, 1.0].
        let n = 4_800;
        let loud = sine_wave(1_000.0, WHISPER_SAMPLE_RATE, n, 1.0);
        let tiny = sine_wave(4_000.0, WHISPER_SAMPLE_RATE, n, 1.0e-5);
        let pcm: Vec<f32> = loud.iter().zip(tiny.iter()).map(|(a, b)| a + b).collect();

        let spec = compute_log_mel(&pcm, &fb);
        let mut min_v = f32::INFINITY;
        let mut max_v = f32::NEG_INFINITY;
        for &v in &spec.data {
            assert!(v.is_finite(), "log-mel value must be finite");
            if v < min_v { min_v = v; }
            if v > max_v { max_v = v; }
        }
        // Whisper scaling: (log10 + 4) / 4 with the floor clipped at peak - 8 decades.
        let expected_max = (spec.peak_log10 + 4.0) / 4.0;
        assert!((max_v - expected_max).abs() < 1.0e-5, "max {max_v}, expected {expected_max}");
        assert!((min_v - (expected_max - 2.0)).abs() < 1.0e-5, "clipped floor {min_v}");

        // Pure silence: every value is at the 1e-10 floor, so (-10 + 4) / 4 = -1.5.
        let silent = vec![0.0_f32; 1_600];
        let silent_spec = compute_log_mel(&silent, &fb);
        assert_eq!(silent_spec.n_frames, 10);
        assert!(silent_spec.data.iter().all(|&v| (v - (-1.5)).abs() < 1.0e-6));

        // Empty audio produces 0 frames.
        let empty_spec = compute_log_mel(&[], &fb);
        assert_eq!(empty_spec.n_frames, 0);
        assert!(empty_spec.data.is_empty());
    }

    #[test]
    fn whisper_uses_a_400_point_transform_with_matching_filters() {
        let fb = MelFilterbank::whisper_default();
        // 1 kHz is exactly bin 25 of a 400-point transform at 16 kHz (40 Hz bins).
        let x = sine_wave(1_000.0, WHISPER_SAMPLE_RATE, 400, 1.0);
        let mut power = vec![0.0_f32; 201];
        real_dft_power(&x, &fb.twiddles, &mut power);
        let expect = 200.0_f32 * 200.0; // (N/2)^2 for a unit sine
        assert!((power[25] - expect).abs() / expect < 1.0e-3, "bin 25 = {}", power[25]);
        for (k, &p) in power.iter().enumerate() {
            if k != 25 {
                assert!(p < 1.0e-3 * expect, "leakage at bin {k}: {p}");
            }
        }
        // Filters are built on the same 201 bins; the top band reaches the 8 kHz bin.
        assert_eq!(fb.band_weights(0).len(), 201);
        assert!(fb.band_weights(79)[199] > 0.0);
    }

    #[test]
    fn slaney_mel_roundtrip_and_i16_wrapper() {
        for &hz in &[0.0_f32, 250.0, 999.0, 1000.0, 2500.0, 8000.0] {
            let mel = hz_to_mel_slaney(hz);
            let back = mel_to_hz_slaney(mel);
            assert!(
                (back - hz).abs() < 0.05,
                "Slaney roundtrip failed for {hz} Hz -> {mel} mel -> {back} Hz"
            );
        }

        let fb = MelFilterbank::whisper_default();
        let pcm_f32 = sine_wave(2_000.0, WHISPER_SAMPLE_RATE, 3_200, 0.5);
        let pcm_i16: Vec<i16> = pcm_f32.iter().map(|&x| (x * 32_768.0) as i16).collect();
        let s1 = compute_log_mel(&pcm_f32, &fb);
        let s2 = compute_log_mel_i16(&pcm_i16, &fb);
        assert_eq!(s1.n_frames, s2.n_frames);
        let max_diff = s1
            .data
            .iter()
            .zip(s2.data.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(max_diff < 1.0e-2, "i16 vs f32 log-mel diff too large: {max_diff}");
    }
}
