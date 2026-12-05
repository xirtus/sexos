// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust overlap-add spectral subtraction / Wiener noise suppressor
//! (`SpectralDenoiser`).
//!
//! Pure `no_std` + `alloc` with `#![forbid(unsafe_code)]`:
//! - 256-sample Hann-windowed STFT with 50% overlap (128-sample hop)
//! - Continuous noise-PSD tracking during non-speech frames
//! - Ephraim-Malah decision-directed a-priori SNR estimation
//! - Wiener gain with musical-noise floor clamping (`min_gain_db`)
//! - Zero-clipping overlap-add synthesis.

extern crate alloc;

use alloc::vec::Vec;

/// STFT frame size (256 samples = 16 ms at 16 kHz).
pub const FFT_SIZE: usize = 256;
/// STFT hop size (50% overlap = 128 samples = 8 ms at 16 kHz).
pub const HOP_SIZE: usize = FFT_SIZE / 2;
/// Number of unique non-negative frequency bins (`0..=FFT_SIZE/2`).
pub const NUM_BINS: usize = FFT_SIZE / 2 + 1;

/// Default Ephraim-Malah decision-directed smoothing factor (`alpha_dd`).
pub const DEFAULT_DD_ALPHA: f32 = 0.98;
/// Default exponential smoothing factor for noise PSD tracking during non-speech.
pub const DEFAULT_NOISE_ALPHA: f32 = 0.92;
/// Default minimum gain floor in dB to suppress musical noise artifacts.
pub const DEFAULT_MIN_GAIN_DB: f32 = -18.0;
/// Default Wiener over-subtraction factor (`1.0` = MMSE Wiener).
pub const DEFAULT_OVERSUBTRACTION: f32 = 1.0;

const PSD_EPS: f32 = 1.0e-12;
const FFT_LOG2: usize = 8; // 2^8 = 256

/// Configuration for [`SpectralDenoiser`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectralDenoiserConfig {
    /// Ephraim-Malah decision-directed smoothing factor in `[0.0, 0.999]`.
    pub dd_alpha: f32,
    /// Noise PSD exponential moving average factor during non-speech frames.
    pub noise_alpha: f32,
    /// Minimum spectral gain floor in dB (e.g. `-18.0` dB) to prevent musical noise.
    pub min_gain_db: f32,
    /// Wiener denominator aggressiveness factor (`>= 0.5`, `1.0` = standard Wiener).
    pub oversubtraction: f32,
}

impl Default for SpectralDenoiserConfig {
    fn default() -> Self {
        Self {
            dd_alpha: DEFAULT_DD_ALPHA,
            noise_alpha: DEFAULT_NOISE_ALPHA,
            min_gain_db: DEFAULT_MIN_GAIN_DB,
            oversubtraction: DEFAULT_OVERSUBTRACTION,
        }
    }
}

/// Pure-Rust 256-point 50%-overlap STFT Wiener / Ephraim-Malah noise suppressor.
#[derive(Clone, Debug)]
pub struct SpectralDenoiser {
    config: SpectralDenoiserConfig,
    min_gain_linear: f32,
    /// Analysis/synthesis sqrt-Hann window (`sin(pi * n / N)`), whose product
    /// is the exact periodic Hann window with COLA sum = 1.0 at 50% overlap.
    window: [f32; FFT_SIZE],
    /// Precomputed radix-2 twiddle factors: `cos(2*pi*k/N)` and `-sin(2*pi*k/N)`.
    twiddle_re: [f32; HOP_SIZE],
    twiddle_im: [f32; HOP_SIZE],
    /// Rolling 256-sample input buffer (previous hop + current hop).
    input_buf: [f32; FFT_SIZE],
    /// Overlap-add output accumulator.
    ola_buf: [f32; FFT_SIZE],
    /// Tracked noise power spectral density per bin.
    noise_psd: [f32; NUM_BINS],
    /// Previous frame's estimated clean power (`G_prev^2 * Y_prev^2`) per bin.
    prev_clean_power: [f32; NUM_BINS],
    /// Most recently computed spectral gain per bin.
    last_gains: [f32; NUM_BINS],
    /// Scratch FFT real/imaginary buffers (no per-hop heap allocations).
    fft_re: [f32; FFT_SIZE],
    fft_im: [f32; FFT_SIZE],
    noise_initialized: bool,
    hops_processed: u64,
}

impl SpectralDenoiser {
    /// Creates a new [`SpectralDenoiser`] with the given configuration.
    pub fn new(config: SpectralDenoiserConfig) -> Self {
        let mut cfg = config;
        cfg.dd_alpha = cfg.dd_alpha.clamp(0.0, 0.999);
        cfg.noise_alpha = cfg.noise_alpha.clamp(0.0, 0.999);
        cfg.min_gain_db = cfg.min_gain_db.clamp(-60.0, 0.0);
        cfg.oversubtraction = cfg.oversubtraction.clamp(0.5, 4.0);

        let min_gain_linear = db_to_linear(cfg.min_gain_db).clamp(1.0e-3, 1.0);

        let mut window = [0.0f32; FFT_SIZE];
        let mut n = 0;
        while n < FFT_SIZE {
            // sqrt(0.5 * (1 - cos(2*pi*n/N))) == sin(pi*n/N) for 0 <= n < N.
            let angle = core::f64::consts::PI * (n as f64) / (FFT_SIZE as f64);
            let (s, _) = sin_cos_f64(angle);
            window[n] = s as f32;
            n += 1;
        }

        let mut twiddle_re = [0.0f32; HOP_SIZE];
        let mut twiddle_im = [0.0f32; HOP_SIZE];
        let mut k = 0;
        while k < HOP_SIZE {
            let angle = (2.0 * core::f64::consts::PI * (k as f64)) / (FFT_SIZE as f64);
            let (s, c) = sin_cos_f64(angle);
            twiddle_re[k] = c as f32;
            twiddle_im[k] = (-s) as f32;
            k += 1;
        }

        Self {
            config: cfg,
            min_gain_linear,
            window,
            twiddle_re,
            twiddle_im,
            input_buf: [0.0; FFT_SIZE],
            ola_buf: [0.0; FFT_SIZE],
            noise_psd: [PSD_EPS; NUM_BINS],
            prev_clean_power: [0.0; NUM_BINS],
            last_gains: [1.0; NUM_BINS],
            fft_re: [0.0; FFT_SIZE],
            fft_im: [0.0; FFT_SIZE],
            noise_initialized: false,
            hops_processed: 0,
        }
    }

    /// Creates a [`SpectralDenoiser`] with [`SpectralDenoiserConfig::default`].
    pub fn with_defaults() -> Self {
        Self::new(SpectralDenoiserConfig::default())
    }

    /// Resets overlap-add buffers and noise-PSD tracking state.
    pub fn reset(&mut self) {
        self.input_buf.fill(0.0);
        self.ola_buf.fill(0.0);
        self.noise_psd.fill(PSD_EPS);
        self.prev_clean_power.fill(0.0);
        self.last_gains.fill(1.0);
        self.fft_re.fill(0.0);
        self.fft_im.fill(0.0);
        self.noise_initialized = false;
        self.hops_processed = 0;
    }

    /// Returns the active denoiser configuration.
    #[inline]
    pub const fn config(&self) -> SpectralDenoiserConfig {
        self.config
    }

    /// Returns the current linear minimum gain floor corresponding to `min_gain_db`.
    #[inline]
    pub const fn min_gain_linear(&self) -> f32 {
        self.min_gain_linear
    }

    /// Returns the current noise PSD estimate across all 129 frequency bins.
    #[inline]
    pub const fn noise_psd(&self) -> &[f32; NUM_BINS] {
        &self.noise_psd
    }

    /// Returns the spectral gains applied on the most recent hop.
    #[inline]
    pub const fn last_gains(&self) -> &[f32; NUM_BINS] {
        &self.last_gains
    }

    /// Returns `true` once at least one non-speech frame has seeded the noise PSD.
    #[inline]
    pub const fn is_noise_initialized(&self) -> bool {
        self.noise_initialized
    }

    /// Returns total 128-sample hops processed.
    #[inline]
    pub const fn hops_processed(&self) -> u64 {
        self.hops_processed
    }

    /// Processes a single 128-sample normalized `f32` hop (`[-1.0, 1.0]`) and
    /// returns the synthesized, zero-clipped 128-sample denoised hop.
    ///
    /// Pass `is_speech = false` during non-speech frames (e.g. from `StreamVad`)
    /// so the noise-PSD tracker continuously adapts to background noise.
    pub fn process_hop_f32(&mut self, input: &[f32; HOP_SIZE], is_speech: bool) -> [f32; HOP_SIZE] {
        self.hops_processed = self.hops_processed.saturating_add(1);

        // 1. Shift input sliding window left by HOP_SIZE and append new hop.
        self.input_buf.copy_within(HOP_SIZE..FFT_SIZE, 0);
        self.input_buf[HOP_SIZE..FFT_SIZE].copy_from_slice(input);

        // 2. Apply analysis window into FFT scratch buffers.
        for i in 0..FFT_SIZE {
            self.fft_re[i] = self.input_buf[i] * self.window[i];
            self.fft_im[i] = 0.0;
        }

        // 3. Forward 256-point radix-2 FFT.
        fft_inplace(&mut self.fft_re, &mut self.fft_im, &self.twiddle_re, &self.twiddle_im, false);

        // 4. Update noise PSD (on non-speech frames) and compute Ephraim-Malah
        //    decision-directed a-priori SNR + Wiener gain with floor clamping.
        let dd_alpha = self.config.dd_alpha;
        let noise_alpha = self.config.noise_alpha;
        let beta = self.config.oversubtraction;
        let min_gain = self.min_gain_linear;

        for k in 0..NUM_BINS {
            let re = self.fft_re[k];
            let im = self.fft_im[k];
            let y2 = re * re + im * im;

            if !is_speech {
                if !self.noise_initialized {
                    self.noise_psd[k] = y2.max(PSD_EPS);
                } else {
                    self.noise_psd[k] =
                        (noise_alpha * self.noise_psd[k] + (1.0 - noise_alpha) * y2).max(PSD_EPS);
                }
            }

            let gain = if self.noise_initialized || !is_speech {
                let n2 = self.noise_psd[k].max(PSD_EPS);
                let gamma = y2 / n2;
                let post_excess = if gamma > 1.0 { gamma - 1.0 } else { 0.0 };
                let xi = (dd_alpha * (self.prev_clean_power[k] / n2)
                    + (1.0 - dd_alpha) * post_excess)
                    .max(0.0);
                let wiener = xi / (xi + beta);
                wiener.clamp(min_gain, 1.0)
            } else {
                // Before any non-speech frame has been observed, pass through cleanly.
                1.0
            };

            self.last_gains[k] = gain;
            self.prev_clean_power[k] = gain * gain * y2;

            // Apply real gain while preserving Hermitian conjugate symmetry.
            self.fft_re[k] *= gain;
            self.fft_im[k] *= gain;
            if k > 0 && k < HOP_SIZE {
                let mirror = FFT_SIZE - k;
                self.fft_re[mirror] *= gain;
                self.fft_im[mirror] *= gain;
            }
        }

        if !is_speech {
            self.noise_initialized = true;
        }

        // 5. Inverse 256-point radix-2 FFT.
        fft_inplace(&mut self.fft_re, &mut self.fft_im, &self.twiddle_re, &self.twiddle_im, true);

        // 6. Apply synthesis window and overlap-add into accumulator.
        for i in 0..FFT_SIZE {
            self.ola_buf[i] += self.fft_re[i] * self.window[i];
        }

        // 7. Extract output hop with strict zero-clipping clamp and shift OLA buffer.
        let mut out = [0.0f32; HOP_SIZE];
        for i in 0..HOP_SIZE {
            let s = self.ola_buf[i];
            out[i] = if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            };
        }
        self.ola_buf.copy_within(HOP_SIZE..FFT_SIZE, 0);
        self.ola_buf[HOP_SIZE..FFT_SIZE].fill(0.0);

        out
    }

    /// Processes a single 128-sample `i16` PCM hop and returns a zero-clipping
    /// denoised `i16` hop.
    pub fn process_hop_i16(&mut self, input: &[i16; HOP_SIZE], is_speech: bool) -> [i16; HOP_SIZE] {
        let mut norm_in = [0.0f32; HOP_SIZE];
        for i in 0..HOP_SIZE {
            norm_in[i] = (input[i] as f32) / 32768.0;
        }
        let norm_out = self.process_hop_f32(&norm_in, is_speech);
        let mut out = [0i16; HOP_SIZE];
        for i in 0..HOP_SIZE {
            let scaled = norm_out[i] * 32767.0;
            let rounded = if scaled >= 0.0 {
                scaled + 0.5
            } else {
                scaled - 0.5
            };
            out[i] = rounded.clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        }
        out
    }

    /// Convenience helper that processes all complete 128-sample hops in
    /// `samples` with a uniform `is_speech` flag.
    pub fn process_slice_i16(&mut self, samples: &[i16], is_speech: bool) -> Vec<i16> {
        let num_hops = samples.len() / HOP_SIZE;
        let mut out = Vec::with_capacity(num_hops * HOP_SIZE);
        let mut hop = [0i16; HOP_SIZE];
        for h in 0..num_hops {
            let start = h * HOP_SIZE;
            hop.copy_from_slice(&samples[start..start + HOP_SIZE]);
            let denoised = self.process_hop_i16(&hop, is_speech);
            out.extend_from_slice(&denoised);
        }
        out
    }
}

/// In-place 256-point radix-2 Cooley-Tukey FFT / IFFT.
fn fft_inplace(
    re: &mut [f32; FFT_SIZE],
    im: &mut [f32; FFT_SIZE],
    twiddle_re: &[f32; HOP_SIZE],
    twiddle_im: &[f32; HOP_SIZE],
    inverse: bool,
) {
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..FFT_SIZE {
        let mut bit = FFT_SIZE >> 1;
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
    let mut half_size = 1usize;
    let mut step = FFT_SIZE >> 1;
    for _stage in 0..FFT_LOG2 {
        let size = half_size << 1;
        let mut start = 0usize;
        while start < FFT_SIZE {
            let mut tw_idx = 0usize;
            for k in 0..half_size {
                let even = start + k;
                let odd = even + half_size;
                let wr = twiddle_re[tw_idx];
                let wi = if inverse {
                    -twiddle_im[tw_idx]
                } else {
                    twiddle_im[tw_idx]
                };
                let tr = wr * re[odd] - wi * im[odd];
                let ti = wr * im[odd] + wi * re[odd];

                let er = re[even];
                let ei = im[even];
                re[even] = er + tr;
                im[even] = ei + ti;
                re[odd] = er - tr;
                im[odd] = ei - ti;

                tw_idx += step;
            }
            start += size;
        }
        half_size = size;
        step >>= 1;
    }

    if inverse {
        let inv_n = 1.0 / (FFT_SIZE as f32);
        for i in 0..FFT_SIZE {
            re[i] *= inv_n;
            im[i] *= inv_n;
        }
    }
}

/// Converts decibels to linear amplitude (`10^(db / 20)`).
fn db_to_linear(db: f32) -> f32 {
    exp_f32((db / 20.0) * core::f32::consts::LN_10)
}

/// Pure-Rust `no_std` exponential function (`e^x`) with full `f32` precision.
fn exp_f32(x: f32) -> f32 {
    let xd = (x.clamp(-87.0, 88.0)) as f64;
    let scaled = xd * core::f64::consts::LOG2_E;
    let ki = if scaled >= 0.0 {
        (scaled + 0.5) as i32
    } else {
        (scaled - 0.5) as i32
    };
    let r = xd - (ki as f64) * core::f64::consts::LN_2;
    let er = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0
                    + r * (1.0 / 24.0
                        + r * (1.0 / 120.0
                            + r * (1.0 / 720.0
                                + r * (1.0 / 5040.0 + r * (1.0 / 40320.0))))))));
    let scale = f64::from_bits(((ki + 1023) as u64) << 52);
    (er * scale) as f32
}

/// Pure-Rust `no_std` `(sin(angle), cos(angle))` using quadrant reduction and
/// degree-13/12 Taylor polynomials.
fn sin_cos_f64(angle: f64) -> (f64, f64) {
    let tau = core::f64::consts::TAU;
    let pi = core::f64::consts::PI;
    let half_pi = core::f64::consts::FRAC_PI_2;

    let mut x = angle % tau;
    if x > pi {
        x -= tau;
    } else if x < -pi {
        x += tau;
    }

    let cos_sign = if x > half_pi {
        x = pi - x;
        -1.0
    } else if x < -half_pi {
        x = -pi - x;
        -1.0
    } else {
        1.0
    };

    let x2 = x * x;
    let sin_x = x
        * (1.0
            + x2 * (-1.0 / 6.0
                + x2 * (1.0 / 120.0
                    + x2 * (-1.0 / 5040.0
                        + x2 * (1.0 / 362_880.0
                            + x2 * (-1.0 / 39_916_800.0 + x2 * (1.0 / 6_227_020_800.0)))))));
    let cos_x = cos_sign
        * (1.0
            + x2 * (-0.5
                + x2 * (1.0 / 24.0
                    + x2 * (-1.0 / 720.0
                        + x2 * (1.0 / 40_320.0
                            + x2 * (-1.0 / 3_628_800.0 + x2 * (1.0 / 479_001_600.0)))))));
    (sin_x, cos_x)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prng_noise_f32(len: usize, amplitude: f32, seed: &mut u64) -> Vec<f32> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let u = ((*seed >> 33) as f64) / ((1u64 << 31) as f64) * 2.0 - 1.0;
            out.push((u as f32) * amplitude);
        }
        out
    }

    fn sine_wave_f32(len: usize, freq_hz: f64, sample_rate_hz: f64, amplitude: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let angle = core::f64::consts::TAU * freq_hz * (i as f64) / sample_rate_hz;
            let (s, _) = sin_cos_f64(angle);
            out.push((s as f32) * amplitude);
        }
        out
    }

    fn log10_test(x: f64) -> f64 {
        // Host tests have std; use f64::log10 directly for exact dB assertions.
        x.log10()
    }

    #[test]
    fn fft_roundtrip_identity() {
        let den = SpectralDenoiser::with_defaults();
        let mut re = [0.0f32; FFT_SIZE];
        let mut im = [0.0f32; FFT_SIZE];
        let mut orig = [0.0f32; FFT_SIZE];
        for i in 0..FFT_SIZE {
            let (s, c) = sin_cos_f64(0.13 * (i as f64));
            orig[i] = (0.6 * s + 0.3 * c) as f32;
            re[i] = orig[i];
        }

        fft_inplace(&mut re, &mut im, &den.twiddle_re, &den.twiddle_im, false);
        fft_inplace(&mut re, &mut im, &den.twiddle_re, &den.twiddle_im, true);

        for i in 0..FFT_SIZE {
            assert!(
                (re[i] - orig[i]).abs() < 1.0e-4,
                "bin {i}: got {} expected {}",
                re[i],
                orig[i]
            );
            assert!(im[i].abs() < 1.0e-4, "bin {i}: imag {}", im[i]);
        }
    }

    #[test]
    fn unity_gain_overlap_add_perfect_reconstruction() {
        // Before noise is initialized, is_speech = true passes unity gain (G = 1.0).
        // With sqrt-Hann analysis/synthesis at 50% overlap, output equals input
        // delayed by exactly HOP_SIZE (128 samples).
        let mut den = SpectralDenoiser::with_defaults();
        let total_hops = 8;
        let sig = sine_wave_f32(total_hops * HOP_SIZE, 1000.0, 16_000.0, 0.75);
        let mut out = Vec::with_capacity(sig.len());

        for h in 0..total_hops {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&sig[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let y = den.process_hop_f32(&hop, true);
            out.extend_from_slice(&y);
        }

        // Compare output[HOP_SIZE..] against input[..len - HOP_SIZE].
        let mut max_err = 0.0f32;
        for i in HOP_SIZE..sig.len() {
            let err = (out[i] - sig[i - HOP_SIZE]).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(
            max_err < 1.0e-4,
            "expected near-exact COLA reconstruction, max_err={max_err}"
        );
    }

    #[test]
    fn spectral_snr_improves_on_sine_plus_noise() {
        let cfg = SpectralDenoiserConfig {
            dd_alpha: 0.96,
            noise_alpha: 0.85,
            min_gain_db: -20.0,
            oversubtraction: 1.5,
        };
        let mut den = SpectralDenoiser::new(cfg);
        let mut seed = 0x1357_9BDFu64;

        // Phase 1: 16 hops of pure broadband noise (non-speech) to train noise PSD.
        let noise_train = prng_noise_f32(16 * HOP_SIZE, 0.12, &mut seed);
        for h in 0..16 {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&noise_train[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let _ = den.process_hop_f32(&hop, false);
        }
        assert!(den.is_noise_initialized());

        // Phase 2: 40 hops of 1 kHz sine + broadband noise (speech).
        let num_hops = 40;
        let len = num_hops * HOP_SIZE;
        let clean = sine_wave_f32(len, 1000.0, 16_000.0, 0.35);
        let noise = prng_noise_f32(len, 0.12, &mut seed);
        let mut noisy = Vec::with_capacity(len);
        for i in 0..len {
            noisy.push((clean[i] + noise[i]).clamp(-1.0, 1.0));
        }

        let mut denoised = Vec::with_capacity(len);
        for h in 0..num_hops {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&noisy[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let y = den.process_hop_f32(&hop, true);
            for &s in &y {
                assert!(s >= -1.0 && s <= 1.0, "output clipped/out of range: {s}");
            }
            denoised.extend_from_slice(&y);
        }

        // Measure input SNR vs output SNR on the steady-state region (skipping
        // initial transient and accounting for HOP_SIZE latency).
        let eval_start = 8 * HOP_SIZE;
        let eval_end = len - HOP_SIZE;
        let mut sig_pow = 0.0f64;
        let mut in_err_pow = 0.0f64;
        let mut out_err_pow = 0.0f64;

        for i in eval_start..eval_end {
            let c = clean[i] as f64;
            let n_err = (noisy[i] as f64) - c;
            let d_err = (denoised[i + HOP_SIZE] as f64) - c;
            sig_pow += c * c;
            in_err_pow += n_err * n_err;
            out_err_pow += d_err * d_err;
        }

        let input_snr_db = 10.0 * log10_test(sig_pow / in_err_pow);
        let output_snr_db = 10.0 * log10_test(sig_pow / out_err_pow);
        let improvement_db = output_snr_db - input_snr_db;

        assert!(
            improvement_db >= 6.0,
            "expected >= 6 dB SNR improvement, got {improvement_db:.2} dB (in={input_snr_db:.2} dB, out={output_snr_db:.2} dB)"
        );
    }

    #[test]
    fn min_gain_floor_and_zero_clipping_i16_synthesis() {
        let cfg = SpectralDenoiserConfig {
            min_gain_db: -18.0,
            ..SpectralDenoiserConfig::default()
        };
        let mut den = SpectralDenoiser::new(cfg);
        let mut seed = 0x9988_7766u64;

        // Feed pure noise as non-speech: every bin's gain should clamp at or above min_gain_linear.
        let noise = prng_noise_f32(12 * HOP_SIZE, 0.25, &mut seed);
        for h in 0..12 {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&noise[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let _ = den.process_hop_f32(&hop, false);
        }
        let floor = den.min_gain_linear();
        assert!((floor - 0.12589).abs() < 0.002, "min_gain_linear={floor}");
        for &g in den.last_gains() {
            assert!(
                g >= floor - 1.0e-6 && g <= 1.0,
                "gain {g} violated floor {floor}"
            );
        }

        // Full-scale i16 impulse / square input must synthesize cleanly with no panic or wrap.
        let mut loud = [0i16; HOP_SIZE];
        for i in 0..HOP_SIZE {
            loud[i] = if i % 2 == 0 { i16::MAX } else { i16::MIN };
        }
        let out = den.process_hop_i16(&loud, true);
        assert_eq!(out.len(), HOP_SIZE);
    }

    #[test]
    fn noise_psd_tracks_non_speech_and_holds_during_speech() {
        let mut den = SpectralDenoiser::with_defaults();
        let mut seed = 0xABCD_EF01u64;

        let noise = prng_noise_f32(10 * HOP_SIZE, 0.05, &mut seed);
        for h in 0..10 {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&noise[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let _ = den.process_hop_f32(&hop, false);
        }
        let frozen_psd = *den.noise_psd();

        // Feed loud speech frames: noise PSD must remain frozen.
        let speech = sine_wave_f32(6 * HOP_SIZE, 1000.0, 16_000.0, 0.8);
        for h in 0..6 {
            let mut hop = [0.0f32; HOP_SIZE];
            hop.copy_from_slice(&speech[h * HOP_SIZE..(h + 1) * HOP_SIZE]);
            let _ = den.process_hop_f32(&hop, true);
        }
        assert_eq!(den.noise_psd(), &frozen_psd);

        // Reset clears initialization flag and hop counter.
        den.reset();
        assert!(!den.is_noise_initialized());
        assert_eq!(den.hops_processed(), 0);
    }

    #[test]
    fn vad_driven_streaming_denoise_pipeline_i16() {
        use crate::vad_stream::{StreamVad, StreamVadConfig, VadState};

        let mut vad = StreamVad::new(StreamVadConfig {
            frame_samples: HOP_SIZE,
            trigger_frames: 2,
            hangover_frames: 4,
            pre_roll_frames: 4,
            ..StreamVadConfig::default()
        });
        let mut den = SpectralDenoiser::with_defaults();
        let mut seed = 0x2468_ACE0u64;

        // 16 hops of noise-only preamble, then 24 hops of noisy 1 kHz tone.
        let noise_pre = prng_noise_f32(16 * HOP_SIZE, 0.04, &mut seed);
        let tone = sine_wave_f32(24 * HOP_SIZE, 1000.0, 16_000.0, 0.40);
        let noise_speech = prng_noise_f32(24 * HOP_SIZE, 0.04, &mut seed);

        let mut saw_speech_start = false;
        let mut pre_roll_captured = 0usize;

        for h in 0..16 {
            let mut hop = [0i16; HOP_SIZE];
            for i in 0..HOP_SIZE {
                hop[i] = (noise_pre[h * HOP_SIZE + i] * 32767.0) as i16;
            }
            let dec = vad.process_frame(&hop);
            assert!(!dec.is_speech);
            let _ = den.process_hop_i16(&hop, dec.is_speech);
        }
        assert!(den.is_noise_initialized());

        let mut denoised_speech_hops = 0usize;
        for h in 0..24 {
            let mut hop = [0i16; HOP_SIZE];
            for i in 0..HOP_SIZE {
                let s = (tone[h * HOP_SIZE + i] + noise_speech[h * HOP_SIZE + i]).clamp(-1.0, 1.0);
                hop[i] = (s * 32767.0) as i16;
            }
            let dec = vad.process_frame(&hop);
            if dec.state == VadState::SpeechStart {
                saw_speech_start = true;
                pre_roll_captured = vad.take_pre_roll().len();
            }
            let out = den.process_hop_i16(&hop, dec.is_speech);
            if dec.is_speech {
                assert_eq!(out.len(), HOP_SIZE);
                denoised_speech_hops += 1;
            }
        }

        assert!(saw_speech_start);
        assert_eq!(pre_roll_captured, 4 * HOP_SIZE);
        assert!(denoised_speech_hops >= 20);
    }
}
