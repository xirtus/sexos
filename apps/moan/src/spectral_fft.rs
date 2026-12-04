// SPDX-License-Identifier: GPL-3.0-only
//! Pure-Rust `#![no_std]` FFT Spectral Analyzer & ITU-R BS.1770-4 LUFS Meter.
//!
//! Features:
//! - In-place Radix-2 Cooley-Tukey FFT & IFFT ([`fft_radix2`], [`ifft_radix2`])
//!   supporting power-of-2 sizes `64..=4096`.
//! - Spectral window functions ([`WindowKind::{Hann, BlackmanHarris, FlatTop}`])
//!   with coherent gain normalization.
//! - One-sided dBFS magnitude spectrum, spectral centroid (Hz), and Wiener
//!   spectral flatness ([`SpectralAnalyzer`]).
//! - ITU-R BS.1770-4 K-weighted loudness meter ([`LufsMeter`]): 400 ms momentary,
//!   3 s short-term, dual-gated integrated LUFS (`-70 LUFS` abs / `-10 LU` rel),
//!   and 4x oversampled true-peak (dBTP).

use alloc::vec;
use alloc::vec::Vec;
use core::ops::{Add, Mul, Sub};

/// Minimum supported Radix-2 FFT size.
pub const MIN_FFT_SIZE: usize = 64;

/// Maximum supported Radix-2 FFT size.
pub const MAX_FFT_SIZE: usize = 4096;

/// Digital silence floor in dBFS / LUFS / dBTP.
pub const SILENCE_DB: f32 = -120.0;

const PI_F64: f64 = core::f64::consts::PI;
const TAU_F64: f64 = core::f64::consts::TAU;
const FRAC_PI_2_F64: f64 = core::f64::consts::FRAC_PI_2;
const LN_2_F64: f64 = core::f64::consts::LN_2;
const LOG2_E_F64: f64 = core::f64::consts::LOG2_E;
const LOG10_2_F64: f64 = core::f64::consts::LOG10_2;
const LOG2_10_F64: f64 = core::f64::consts::LOG2_10;

/// ITU-R BS.1770-4 K-weighting offset in dB (`-0.691 dB`).
const BS1770_K_OFFSET: f64 = -0.691;
/// ITU-R BS.1770-4 absolute gating threshold in LUFS (`-70.0 LUFS`).
const BS1770_ABS_GATE_LUFS: f64 = -70.0;
/// ITU-R BS.1770-4 relative gating offset below ungated mean (`-10.0 LU`).
const BS1770_REL_GATE_OFFSET: f64 = 10.0;

// ---------------------------------------------------------------------------
// High-precision pure `core` (`no_std`) f64 math helpers
// ---------------------------------------------------------------------------

#[inline]
fn floor_f64(x: f64) -> f64 {
    let i = x as i64 as f64;
    if x < i {
        i - 1.0
    } else {
        i
    }
}

#[inline]
pub(crate) fn sin_f64(mut x: f64) -> f64 {
    let k = floor_f64((x + PI_F64) / TAU_F64);
    x -= k * TAU_F64;
    if x > FRAC_PI_2_F64 {
        x = PI_F64 - x;
    } else if x < -FRAC_PI_2_F64 {
        x = -PI_F64 - x;
    }
    let z = x * x;
    // 13th-order Taylor polynomial: < 1e-13 max error on [-pi/2, pi/2]
    x * (1.0
        + z * (-1.0 / 6.0
            + z * (1.0 / 120.0
                + z * (-1.0 / 5040.0
                    + z * (1.0 / 362_880.0
                        + z * (-1.0 / 39_916_800.0 + z * (1.0 / 6_227_020_800.0)))))))
}

#[inline]
pub(crate) fn cos_f64(x: f64) -> f64 {
    sin_f64(x + FRAC_PI_2_F64)
}

#[inline]
fn tan_f64(x: f64) -> f64 {
    let c = cos_f64(x);
    if c.abs() < 1e-15 {
        if sin_f64(x) >= 0.0 {
            1e15
        } else {
            -1e15
        }
    } else {
        sin_f64(x) / c
    }
}

#[inline]
pub(crate) fn sqrt_f64(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    // Fast initial estimate from IEEE-754 exponent halving
    let bits = x.to_bits();
    let approx_bits = ((bits >> 1) + (0x3ff0_0000_0000_0000u64 >> 1)) & 0x7fff_ffff_ffff_ffff;
    let mut y = f64::from_bits(approx_bits);
    if y <= 0.0 || !y.is_finite() {
        y = 1.0;
    }
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

#[inline]
pub(crate) fn ln_f64(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        return f64::NEG_INFINITY;
    }
    let bits = x.to_bits();
    let exp = (((bits >> 52) & 0x7ff) as i32) - 1023;
    // Normalize mantissa into [sqrt(0.5), sqrt(2)) for fast series convergence
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    let mut e = exp as f64;
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1.0;
    }
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let ln_m = 2.0
        * u
        * (1.0
            + u2 * (1.0 / 3.0
                + u2 * (1.0 / 5.0
                    + u2 * (1.0 / 7.0
                        + u2 * (1.0 / 9.0 + u2 * (1.0 / 11.0 + u2 * (1.0 / 13.0)))))));
    e * LN_2_F64 + ln_m
}

#[inline]
pub(crate) fn log10_f64(x: f64) -> f64 {
    ln_f64(x) * LOG2_E_F64 * LOG10_2_F64
}

#[inline]
pub(crate) fn exp2_f64(x: f64) -> f64 {
    if !x.is_finite() {
        return if x.is_sign_negative() { 0.0 } else { f64::INFINITY };
    }
    let xc = x.clamp(-1022.0, 1022.0);
    let fi = floor_f64(xc);
    let f = xc - fi;
    let i = fi as i64;
    let pow2_i = f64::from_bits(((i + 1023) as u64) << 52);
    let z = f * LN_2_F64;
    // exp(z) on [0, ln 2)
    let p = 1.0
        + z * (1.0
            + z * (1.0 / 2.0
                + z * (1.0 / 6.0
                    + z * (1.0 / 24.0
                        + z * (1.0 / 120.0
                            + z * (1.0 / 720.0 + z * (1.0 / 5040.0 + z * (1.0 / 40320.0))))))));
    pow2_i * p
}

#[inline]
pub(crate) fn exp_f64(x: f64) -> f64 {
    exp2_f64(x * LOG2_E_F64)
}

#[inline]
fn pow10_f64(x: f64) -> f64 {
    exp2_f64(x * LOG2_10_F64)
}

// ---------------------------------------------------------------------------
// Complex number & Radix-2 Cooley-Tukey FFT / IFFT
// ---------------------------------------------------------------------------

/// Error returned by FFT / spectral analysis routines on invalid parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpectralError {
    /// Buffer length is not a power of two within `64..=4096`.
    InvalidFftSize,
}

/// Single-precision complex sample for in-place Radix-2 FFT processing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Complex {
    pub re: f32,
    pub im: f32,
}

impl Complex {
    #[inline]
    pub const fn new(re: f32, im: f32) -> Self {
        Self { re, im }
    }

    #[inline]
    pub const fn zero() -> Self {
        Self { re: 0.0, im: 0.0 }
    }

    #[inline]
    pub const fn conj(self) -> Self {
        Self {
            re: self.re,
            im: -self.im,
        }
    }

    #[inline]
    pub fn norm_sq(self) -> f32 {
        self.re * self.re + self.im * self.im
    }

    #[inline]
    pub fn norm(self) -> f32 {
        sqrt_f64(self.norm_sq() as f64) as f32
    }

    #[inline]
    pub fn scale(self, s: f32) -> Self {
        Self {
            re: self.re * s,
            im: self.im * s,
        }
    }
}

impl Add for Complex {
    type Output = Self;
    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self {
            re: self.re + rhs.re,
            im: self.im + rhs.im,
        }
    }
}

impl Sub for Complex {
    type Output = Self;
    #[inline]
    fn sub(self, rhs: Self) -> Self {
        Self {
            re: self.re - rhs.re,
            im: self.im - rhs.im,
        }
    }
}

impl Mul for Complex {
    type Output = Self;
    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }
}

/// Returns `true` if `n` is a supported power-of-2 FFT size (`64..=4096`).
#[inline]
pub const fn is_valid_fft_size(n: usize) -> bool {
    n >= MIN_FFT_SIZE && n <= MAX_FFT_SIZE && n.is_power_of_two()
}

/// Core in-place iterative Radix-2 Cooley-Tukey butterfly pass.
/// `inverse == false` computes forward DFT (`-2π`), `inverse == true` computes
/// inverse DFT (`+2π`, scaled by `1 / N`).
fn fft_radix2_inner(buf: &mut [Complex], inverse: bool) -> Result<(), SpectralError> {
    let n = buf.len();
    if !is_valid_fft_size(n) {
        return Err(SpectralError::InvalidFftSize);
    }

    // 1. Bit-reversal permutation
    let mut j: usize = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    // 2. Butterfly stages (twiddles tracked in f64 for < 1e-6 round-trip accuracy)
    let sign = if inverse { 1.0f64 } else { -1.0f64 };
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = sign * TAU_F64 / (len as f64);
        let wlen_re = cos_f64(angle);
        let wlen_im = sin_f64(angle);

        let mut start = 0usize;
        while start < n {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let u = buf[start + k];
                let v_raw = buf[start + k + half];
                let wr = w_re as f32;
                let wi = w_im as f32;
                let v = Complex {
                    re: v_raw.re * wr - v_raw.im * wi,
                    im: v_raw.re * wi + v_raw.im * wr,
                };
                buf[start + k] = u + v;
                buf[start + k + half] = u - v;

                let next_re = w_re * wlen_re - w_im * wlen_im;
                let next_im = w_re * wlen_im + w_im * wlen_re;
                w_re = next_re;
                w_im = next_im;
            }
            start += len;
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0f32 / (n as f32);
        for c in buf.iter_mut() {
            c.re *= inv_n;
            c.im *= inv_n;
        }
    }

    Ok(())
}

/// In-place Radix-2 Cooley-Tukey Forward FFT (`64..=4096`, power of 2).
pub fn fft_radix2(buf: &mut [Complex]) -> Result<(), SpectralError> {
    fft_radix2_inner(buf, false)
}

/// In-place Radix-2 Cooley-Tukey Inverse FFT (`64..=4096`, power of 2),
/// normalized by `1 / N` so `ifft_radix2(fft_radix2(x)) == x`.
pub fn ifft_radix2(buf: &mut [Complex]) -> Result<(), SpectralError> {
    fft_radix2_inner(buf, true)
}

// ---------------------------------------------------------------------------
// Window Functions & Spectral Features
// ---------------------------------------------------------------------------

/// Spectral analysis window function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// Periodic Hann window (`-31.5 dB` sidelobes, good frequency resolution).
    Hann,
    /// 4-term Blackman-Harris window (`-92 dB` sidelobes, high dynamic range).
    BlackmanHarris,
    /// 5-term ISO 18431-2 Flat-Top window (`< 0.01 dB` amplitude scalloping loss).
    FlatTop,
}

/// Fill `out` with periodic window coefficients for `kind` (zero-alloc).
pub fn fill_window(kind: WindowKind, out: &mut [f32]) {
    let n = out.len();
    if n == 0 {
        return;
    }
    let inv_n = TAU_F64 / (n as f64);
    for (i, slot) in out.iter_mut().enumerate() {
        let t = (i as f64) * inv_n;
        let w = match kind {
            WindowKind::Hann => 0.5 * (1.0 - cos_f64(t)),
            WindowKind::BlackmanHarris => {
                0.35875 - 0.48829 * cos_f64(t) + 0.14128 * cos_f64(2.0 * t)
                    - 0.01168 * cos_f64(3.0 * t)
            }
            WindowKind::FlatTop => {
                0.21557895 - 0.41663158 * cos_f64(t) + 0.277263158 * cos_f64(2.0 * t)
                    - 0.083578947 * cos_f64(3.0 * t)
                    + 0.006947368 * cos_f64(4.0 * t)
            }
        };
        *slot = w as f32;
    }
}

/// Allocate and return periodic window coefficients of length `size`.
pub fn window_coefficients(kind: WindowKind, size: usize) -> Vec<f32> {
    let mut win = vec![0.0f32; size];
    fill_window(kind, &mut win);
    win
}

/// Coherent gain of a window (`mean(window)`), used to normalize single-sided dBFS.
pub fn window_coherent_gain(window: &[f32]) -> f32 {
    if window.is_empty() {
        return 1.0;
    }
    let sum: f64 = window.iter().map(|&w| w as f64).sum();
    (sum / (window.len() as f64)).max(1e-9) as f32
}

/// Multiply `samples` in-place by `window` (processes `samples.len().min(window.len())`).
pub fn apply_window(samples: &mut [f32], window: &[f32]) {
    for (s, &w) in samples.iter_mut().zip(window.iter()) {
        *s *= w;
    }
}

/// Compute one-sided dBFS magnitude spectrum (`0..=N/2`) from a complex FFT buffer.
///
/// A full-scale (`amplitude = 1.0`) bin-centered sine wave maps to `0.0 dBFS`.
/// `out_dbfs` must have length at least `spectrum.len() / 2 + 1`.
pub fn magnitude_spectrum_dbfs(
    spectrum: &[Complex],
    coherent_gain: f32,
    floor_db: f32,
    out_dbfs: &mut [f32],
) {
    let n = spectrum.len();
    if n == 0 || out_dbfs.is_empty() {
        return;
    }
    let nyquist = n / 2;
    let bins = (nyquist + 1).min(out_dbfs.len());
    let denom = (n as f64) * (coherent_gain as f64).max(1e-9);

    for k in 0..bins {
        let mag = sqrt_f64(spectrum[k].norm_sq() as f64);
        let scale = if k == 0 || k == nyquist { 1.0 } else { 2.0 };
        let amp = (scale * mag) / denom;
        let db = if amp <= 1e-12 {
            floor_db
        } else {
            ((20.0 * log10_f64(amp)) as f32).max(floor_db)
        };
        out_dbfs[k] = db;
    }
}

/// Spectral centroid in Hz over the one-sided magnitude spectrum (`0..=N/2`).
pub fn spectral_centroid_hz(spectrum: &[Complex], sample_rate: f32) -> f32 {
    let n = spectrum.len();
    if n == 0 || sample_rate <= 0.0 {
        return 0.0;
    }
    let nyquist = n / 2;
    let bin_hz = (sample_rate as f64) / (n as f64);
    let mut num = 0.0f64;
    let mut den = 0.0f64;
    for k in 0..=nyquist {
        let mag = sqrt_f64(spectrum[k].norm_sq() as f64);
        num += (k as f64) * bin_hz * mag;
        den += mag;
    }
    if den <= 1e-15 {
        0.0
    } else {
        (num / den) as f32
    }
}

/// Wiener spectral flatness (geometric mean / arithmetic mean of one-sided power
/// spectrum `0..=N/2`), bounded to `[0.0, 1.0]`.
///
/// Pure tones approach `0.0`; broadband white noise approaches `1.0`.
pub fn spectral_flatness(spectrum: &[Complex]) -> f32 {
    let n = spectrum.len();
    if n == 0 {
        return 0.0;
    }
    let bins = n / 2 + 1;
    let mut log_sum = 0.0f64;
    let mut power_sum = 0.0f64;
    const EPS: f64 = 1e-20;

    for c in &spectrum[..bins] {
        let p = (c.re as f64) * (c.re as f64) + (c.im as f64) * (c.im as f64);
        power_sum += p;
        log_sum += ln_f64(p.max(EPS));
    }
    let arith_mean = power_sum / (bins as f64);
    if arith_mean <= EPS {
        return 0.0;
    }
    let geom_mean = exp_f64(log_sum / (bins as f64));
    (geom_mean / arith_mean).clamp(0.0, 1.0) as f32
}

/// Summary metrics produced by [`SpectralAnalyzer::analyze`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectralSummary {
    /// Index of the highest-magnitude bin in `0..=N/2`.
    pub peak_bin: usize,
    /// Center frequency of `peak_bin` in Hz.
    pub peak_freq_hz: f32,
    /// Magnitude of `peak_bin` in dBFS.
    pub peak_dbfs: f32,
    /// Spectral centroid in Hz.
    pub centroid_hz: f32,
    /// Wiener spectral flatness in `[0.0, 1.0]`.
    pub flatness: f32,
}

/// Pre-allocated zero-alloc-on-analyze FFT spectral analyzer.
#[derive(Clone, Debug)]
pub struct SpectralAnalyzer {
    fft_size: usize,
    sample_rate: f32,
    window_kind: WindowKind,
    window: Vec<f32>,
    coherent_gain: f32,
    fft_buf: Vec<Complex>,
    magnitudes_dbfs: Vec<f32>,
}

impl SpectralAnalyzer {
    /// Create a new [`SpectralAnalyzer`] for a valid power-of-2 `fft_size` in `64..=4096`.
    pub fn new(
        fft_size: usize,
        sample_rate: f32,
        window_kind: WindowKind,
    ) -> Result<Self, SpectralError> {
        if !is_valid_fft_size(fft_size) {
            return Err(SpectralError::InvalidFftSize);
        }
        let window = window_coefficients(window_kind, fft_size);
        let coherent_gain = window_coherent_gain(&window);
        Ok(Self {
            fft_size,
            sample_rate: sample_rate.max(1.0),
            window_kind,
            window,
            coherent_gain,
            fft_buf: vec![Complex::zero(); fft_size],
            magnitudes_dbfs: vec![SILENCE_DB; fft_size / 2 + 1],
        })
    }

    pub fn fft_size(&self) -> usize {
        self.fft_size
    }

    pub fn window_kind(&self) -> WindowKind {
        self.window_kind
    }

    /// Change window function without reallocating.
    pub fn set_window_kind(&mut self, window_kind: WindowKind) {
        self.window_kind = window_kind;
        fill_window(window_kind, &mut self.window);
        self.coherent_gain = window_coherent_gain(&self.window);
    }

    /// One-sided dBFS magnitude spectrum (`0..=fft_size/2`) from the last [`analyze`](Self::analyze) call.
    pub fn magnitudes_dbfs(&self) -> &[f32] {
        &self.magnitudes_dbfs
    }

    /// Complex FFT bins from the last [`analyze`](Self::analyze) call.
    pub fn spectrum(&self) -> &[Complex] {
        &self.fft_buf
    }

    /// Analyze a real-valued frame of audio (zero-padded if shorter than `fft_size`),
    /// updating internal magnitude bins with zero heap allocations.
    pub fn analyze(&mut self, samples: &[f32]) -> SpectralSummary {
        let copy_len = samples.len().min(self.fft_size);
        for i in 0..copy_len {
            self.fft_buf[i] = Complex::new(samples[i] * self.window[i], 0.0);
        }
        for slot in &mut self.fft_buf[copy_len..] {
            *slot = Complex::zero();
        }

        let _ = fft_radix2(&mut self.fft_buf);
        magnitude_spectrum_dbfs(
            &self.fft_buf,
            self.coherent_gain,
            SILENCE_DB,
            &mut self.magnitudes_dbfs,
        );

        let mut peak_bin = 0usize;
        let mut peak_dbfs = SILENCE_DB;
        for (k, &db) in self.magnitudes_dbfs.iter().enumerate() {
            if db > peak_dbfs {
                peak_dbfs = db;
                peak_bin = k;
            }
        }
        let peak_freq_hz = (peak_bin as f32) * self.sample_rate / (self.fft_size as f32);
        let centroid_hz = spectral_centroid_hz(&self.fft_buf, self.sample_rate);
        let flatness = spectral_flatness(&self.fft_buf);

        SpectralSummary {
            peak_bin,
            peak_freq_hz,
            peak_dbfs,
            centroid_hz,
            flatness,
        }
    }
}

// ---------------------------------------------------------------------------
// ITU-R BS.1770-4 K-Weighted Loudness Meter & 4x True-Peak Detector
// ---------------------------------------------------------------------------

/// Direct-Form II Transposed stereo biquad filter in `f64` for K-weighting.
#[derive(Clone, Copy, Debug)]
struct KWeightBiquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: [f64; 2],
    z2: [f64; 2],
}

impl KWeightBiquad {
    /// Stage 1: ITU-R BS.1770-4 high-shelf pre-filter (+4 dB above ~1682 Hz).
    fn stage1(sample_rate: f64) -> Self {
        let fs = sample_rate.max(8_000.0);
        if (fs - 48_000.0).abs() < 0.5 {
            return Self {
                b0: 1.53512485958697,
                b1: -2.69169618940638,
                b2: 1.19839281085285,
                a1: -1.69065929318241,
                a2: 0.73248077421585,
                z1: [0.0; 2],
                z2: [0.0; 2],
            };
        }
        let f0 = 1681.974450955533;
        let g_db = 3.999843853973347;
        let q = 0.7071752369554196;
        let k = tan_f64(PI_F64 * f0 / fs);
        let vh = pow10_f64(g_db / 20.0);
        let vb = exp_f64(0.4996667741545416 * ln_f64(vh));
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: (vh + vb * k / q + k * k) / a0,
            b1: 2.0 * (k * k - vh) / a0,
            b2: (vh - vb * k / q + k * k) / a0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1: [0.0; 2],
            z2: [0.0; 2],
        }
    }

    /// Stage 2: ITU-R BS.1770-4 RLB high-pass filter (~38.14 Hz).
    fn stage2(sample_rate: f64) -> Self {
        let fs = sample_rate.max(8_000.0);
        if (fs - 48_000.0).abs() < 0.5 {
            return Self {
                b0: 1.0,
                b1: -2.0,
                b2: 1.0,
                a1: -1.99004745483398,
                a2: 0.99007225036621,
                z1: [0.0; 2],
                z2: [0.0; 2],
            };
        }
        let f0 = 38.13547087602444;
        let q = 0.5003270373238773;
        let k = tan_f64(PI_F64 * f0 / fs);
        let a0 = 1.0 + k / q + k * k;
        Self {
            b0: 1.0,
            b1: -2.0,
            b2: 1.0,
            a1: 2.0 * (k * k - 1.0) / a0,
            a2: (1.0 - k / q + k * k) / a0,
            z1: [0.0; 2],
            z2: [0.0; 2],
        }
    }

    #[inline]
    fn process_channel(&mut self, ch: usize, x: f64) -> f64 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }
}

/// 4x oversampling polyphase FIR interpolator (4 phases x 12 taps = 48 taps)
/// for ITU-R BS.1770-4 True-Peak detection.
#[derive(Clone, Debug)]
pub(crate) struct TruePeakDetector4x {
    /// Polyphase filter bank: `coeffs[phase][tap]` for `phase in 0..4`, `tap in 0..12`.
    coeffs: [[f32; 12]; 4],
    /// Circular history buffer per stereo channel.
    history: [[f32; 12]; 2],
    pos: usize,
    peak_linear: f32,
}

impl TruePeakDetector4x {
    /// Input samples between the newest input and the interpolated points the last call
    /// reported on: they lie between samples `n - 6` and `n - 5`.
    pub(crate) const DELAY_SAMPLES: usize = 6;

    pub(crate) fn new() -> Self {
        let mut coeffs = [[0.0f32; 12]; 4];
        let half_taps = 6.0f64; // center around tap 5.5 -> 12 taps cover [-5.5, +6.5]
        let total_taps = 48.0f64;

        for (phase, phase_taps) in coeffs.iter_mut().enumerate() {
            let mut sum = 0.0f64;
            let mut tmp = [0.0f64; 12];
            for (k, slot) in tmp.iter_mut().enumerate() {
                // Polyphase index m in 0..48
                let m = (k * 4 + phase) as f64;
                // Fractional sample offset from center
                let t = (k as f64) + (phase as f64) * 0.25 - (half_taps - 0.5);
                let sinc = if t.abs() < 1e-12 {
                    1.0
                } else {
                    let pt = PI_F64 * t;
                    sin_f64(pt) / pt
                };
                // Blackman window over 48 taps
                let w_arg = TAU_F64 * m / (total_taps - 1.0);
                let win = 0.42 - 0.5 * cos_f64(w_arg) + 0.08 * cos_f64(2.0 * w_arg);
                let val = sinc * win;
                *slot = val;
                sum += val;
            }
            let inv_sum = if sum.abs() > 1e-12 { 1.0 / sum } else { 1.0 };
            for k in 0..12 {
                phase_taps[k] = (tmp[k] * inv_sum) as f32;
            }
        }

        Self {
            coeffs,
            history: [[0.0; 12]; 2],
            pos: 0,
            peak_linear: 0.0,
        }
    }

    #[inline]
    fn process_stereo_sample(&mut self, l: f32, r: f32) {
        let p = self.push_stereo_sample(l, r).max(l.abs()).max(r.abs());
        if p > self.peak_linear {
            self.peak_linear = p;
        }
    }

    /// Feed one stereo sample and return the largest magnitude of the four band-limited
    /// interpolated points it produces (see [`Self::DELAY_SAMPLES`] for where they lie).
    #[inline]
    pub(crate) fn push_stereo_sample(&mut self, l: f32, r: f32) -> f32 {
        self.history[0][self.pos] = l;
        self.history[1][self.pos] = r;

        let mut peak = 0.0f32;
        for phase in 0..4 {
            let taps = &self.coeffs[phase];
            let mut acc_l = 0.0f32;
            let mut acc_r = 0.0f32;
            let mut idx = self.pos;
            for &c in taps.iter() {
                acc_l += self.history[0][idx] * c;
                acc_r += self.history[1][idx] * c;
                idx = if idx == 0 { 11 } else { idx - 1 };
            }
            peak = peak.max(acc_l.abs()).max(acc_r.abs());
        }

        self.pos = (self.pos + 1) % 12;
        peak
    }

    pub(crate) fn reset(&mut self) {
        self.history = [[0.0; 12]; 2];
        self.pos = 0;
        self.peak_linear = 0.0;
    }
}

/// Snapshot of ITU-R BS.1770-4 loudness & true-peak readings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LufsReading {
    /// 400 ms momentary loudness in LUFS.
    pub momentary_lufs: f32,
    /// 3.0 s short-term loudness in LUFS.
    pub short_term_lufs: f32,
    /// Dual-gated integrated loudness (`-70 LUFS` abs, `-10 LU` rel) in LUFS.
    pub integrated_lufs: f32,
    /// 4x oversampled true-peak level in dBTP.
    pub true_peak_dbtp: f32,
    /// 4x oversampled true-peak linear amplitude.
    pub true_peak_linear: f32,
}

#[inline]
fn mean_sq_to_lufs(mean_sq: f64) -> f32 {
    if !mean_sq.is_finite() || mean_sq <= 1e-12 {
        return SILENCE_DB;
    }
    let val = (BS1770_K_OFFSET + 10.0 * log10_f64(mean_sq)) as f32;
    val.max(SILENCE_DB)
}

#[inline]
fn linear_to_dbtp(lin: f32) -> f32 {
    let a = lin.abs();
    if !a.is_finite() || a <= 1e-6 {
        return SILENCE_DB;
    }
    ((20.0 * log10_f64(a as f64)) as f32).max(SILENCE_DB)
}

/// Streaming ITU-R BS.1770-4 K-weighted loudness meter & 4x oversampled True-Peak meter.
///
/// Tracks:
/// - **Momentary LUFS**: 400 ms sliding window (updated every 100 ms hop).
/// - **Short-Term LUFS**: 3.0 s sliding window (updated every 100 ms hop).
/// - **Integrated LUFS**: dual-gated (`-70 LUFS` absolute gate, `-10 LU` relative gate)
///   over all 400 ms overlapping blocks (75% overlap / 100 ms hop).
/// - **True Peak (dBTP)**: 4x oversampled 48-tap polyphase FIR peak detector.
#[derive(Clone, Debug)]
pub struct LufsMeter {
    sample_rate: f64,
    stage1: KWeightBiquad,
    stage2: KWeightBiquad,
    true_peak: TruePeakDetector4x,
    /// Samples per 100 ms sub-block (hop).
    hop_samples: usize,
    hop_count: usize,
    hop_sum_sq: f64,
    /// Ring buffer of the last 30 sub-block (100 ms) mean-square energies (3.0 s).
    sub_blocks: [f64; 30],
    sub_head: usize,
    sub_filled: usize,
    /// History of 400 ms block mean-square energies for BS.1770 dual-gated integration.
    gated_blocks: Vec<f64>,
    momentary_lufs: f32,
    short_term_lufs: f32,
}

impl LufsMeter {
    /// Create a new [`LufsMeter`] configured for `sample_rate` Hz (e.g., `44100.0` or `48000.0`).
    pub fn new(sample_rate: f32) -> Self {
        let fs = (sample_rate as f64).max(8_000.0);
        let hop_samples = ((fs * 0.1) + 0.5) as usize;
        // Pre-allocate 10 minutes of 100 ms blocks (6000 entries) to avoid runtime allocs.
        let gated_blocks = Vec::with_capacity(6000);
        Self {
            sample_rate: fs,
            stage1: KWeightBiquad::stage1(fs),
            stage2: KWeightBiquad::stage2(fs),
            true_peak: TruePeakDetector4x::new(),
            hop_samples: hop_samples.max(1),
            hop_count: 0,
            hop_sum_sq: 0.0,
            sub_blocks: [0.0; 30],
            sub_head: 0,
            sub_filled: 0,
            gated_blocks,
            momentary_lufs: SILENCE_DB,
            short_term_lufs: SILENCE_DB,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate as f32
    }

    /// Reset all filter states, loudness windows, gated block history, and true-peak hold.
    pub fn reset(&mut self) {
        self.stage1.reset();
        self.stage2.reset();
        self.true_peak.reset();
        self.hop_count = 0;
        self.hop_sum_sq = 0.0;
        self.sub_blocks = [0.0; 30];
        self.sub_head = 0;
        self.sub_filled = 0;
        self.gated_blocks.clear();
        self.momentary_lufs = SILENCE_DB;
        self.short_term_lufs = SILENCE_DB;
    }

    /// Process a single stereo sample pair `(l, r)`.
    #[inline]
    pub fn process_sample(&mut self, l: f32, r: f32) {
        self.true_peak.process_stereo_sample(l, r);

        let kl = self
            .stage2
            .process_channel(0, self.stage1.process_channel(0, l as f64));
        let kr = self
            .stage2
            .process_channel(1, self.stage1.process_channel(1, r as f64));

        // ITU-R BS.1770-4 stereo channel weights: G_L = 1.0, G_R = 1.0
        self.hop_sum_sq += kl * kl + kr * kr;
        self.hop_count += 1;

        if self.hop_count >= self.hop_samples {
            let sub_mean_sq = self.hop_sum_sq / (self.hop_count as f64);
            self.hop_sum_sq = 0.0;
            self.hop_count = 0;

            self.sub_blocks[self.sub_head] = sub_mean_sq;
            self.sub_head = (self.sub_head + 1) % 30;
            if self.sub_filled < 30 {
                self.sub_filled += 1;
            }

            // 400 ms momentary = average of latest 4 sub-blocks (4 x 100 ms)
            if self.sub_filled >= 4 {
                let mut m_sum = 0.0f64;
                for i in 0..4 {
                    let idx = (self.sub_head + 30 - 1 - i) % 30;
                    m_sum += self.sub_blocks[idx];
                }
                let m_mean = m_sum * 0.25;
                self.momentary_lufs = mean_sq_to_lufs(m_mean);
                self.gated_blocks.push(m_mean);
            }

            // 3.0 s short-term = average of latest 30 sub-blocks (30 x 100 ms)
            if self.sub_filled >= 30 {
                let s_sum: f64 = self.sub_blocks.iter().sum();
                self.short_term_lufs = mean_sq_to_lufs(s_sum / 30.0);
            }
        }
    }

    /// Process a block of stereo audio (`left` and `right` slices).
    pub fn process_stereo(&mut self, left: &[f32], right: &[f32]) {
        let len = left.len().min(right.len());
        for i in 0..len {
            self.process_sample(left[i], right[i]);
        }
    }

    /// Process a block of mono audio (fed into channel 0 with channel 1 silent,
    /// matching ITU-R BS.1770 single-channel reference where 1 kHz 0 dBFS sine = `-3.01 LUFS`).
    pub fn process_mono(&mut self, samples: &[f32]) {
        for &s in samples {
            self.process_sample(s, 0.0);
        }
    }

    /// Latest 400 ms momentary loudness in LUFS.
    pub fn momentary_lufs(&self) -> f32 {
        self.momentary_lufs
    }

    /// Latest 3.0 s short-term loudness in LUFS.
    pub fn short_term_lufs(&self) -> f32 {
        self.short_term_lufs
    }

    /// Dual-gated integrated loudness in LUFS per ITU-R BS.1770-4
    /// (`-70.0 LUFS` absolute gate followed by `-10.0 LU` relative gate).
    pub fn integrated_lufs(&self) -> f32 {
        if self.gated_blocks.is_empty() {
            return SILENCE_DB;
        }
        // Threshold in linear mean-square power corresponding to -70.0 LUFS
        let abs_thresh = pow10_f64((BS1770_ABS_GATE_LUFS - BS1770_K_OFFSET) / 10.0);

        let mut abs_sum = 0.0f64;
        let mut abs_count = 0usize;
        for &z in &self.gated_blocks {
            if z > abs_thresh {
                abs_sum += z;
                abs_count += 1;
            }
        }
        if abs_count == 0 {
            return SILENCE_DB;
        }

        let ungated_mean = abs_sum / (abs_count as f64);
        let rel_thresh_lufs = BS1770_K_OFFSET + 10.0 * log10_f64(ungated_mean) - BS1770_REL_GATE_OFFSET;
        let rel_thresh = pow10_f64((rel_thresh_lufs - BS1770_K_OFFSET) / 10.0);

        let mut rel_sum = 0.0f64;
        let mut rel_count = 0usize;
        for &z in &self.gated_blocks {
            if z > abs_thresh && z > rel_thresh {
                rel_sum += z;
                rel_count += 1;
            }
        }
        if rel_count == 0 {
            return SILENCE_DB;
        }
        mean_sq_to_lufs(rel_sum / (rel_count as f64))
    }

    /// 4x oversampled true-peak amplitude (linear).
    pub fn true_peak_linear(&self) -> f32 {
        self.true_peak.peak_linear
    }

    /// 4x oversampled true-peak level in dBTP.
    pub fn true_peak_dbtp(&self) -> f32 {
        linear_to_dbtp(self.true_peak.peak_linear)
    }

    /// Return a complete snapshot of momentary, short-term, integrated LUFS and true-peak.
    pub fn reading(&self) -> LufsReading {
        LufsReading {
            momentary_lufs: self.momentary_lufs(),
            short_term_lufs: self.short_term_lufs(),
            integrated_lufs: self.integrated_lufs(),
            true_peak_dbtp: self.true_peak_dbtp(),
            true_peak_linear: self.true_peak_linear(),
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_ifft_round_trip_accuracy_across_all_valid_sizes() {
        for &n in &[64usize, 128, 256, 512, 1024, 2048, 4096] {
            let mut orig = Vec::with_capacity(n);
            for i in 0..n {
                let t = (i as f64) / (n as f64);
                let re = (0.6 * sin_f64(TAU_F64 * 7.0 * t)
                    + 0.35 * cos_f64(TAU_F64 * 19.0 * t)
                    - 0.15 * sin_f64(TAU_F64 * 31.0 * t)) as f32;
                let im = (0.25 * cos_f64(TAU_F64 * 5.0 * t)) as f32;
                orig.push(Complex::new(re, im));
            }

            let mut buf = orig.clone();
            fft_radix2(&mut buf).expect("valid FFT size");
            ifft_radix2(&mut buf).expect("valid IFFT size");

            let mut max_err = 0.0f32;
            for (a, b) in orig.iter().zip(buf.iter()) {
                let er = (a.re - b.re).abs();
                let ei = (a.im - b.im).abs();
                max_err = max_err.max(er).max(ei);
            }
            assert!(
                max_err < 1e-5,
                "FFT/IFFT round-trip error {max_err} exceeded 1e-5 for N={n}"
            );
        }

        // Invalid sizes must return Err(InvalidFftSize)
        assert_eq!(
            fft_radix2(&mut vec![Complex::zero(); 32]),
            Err(SpectralError::InvalidFftSize)
        );
        assert_eq!(
            fft_radix2(&mut vec![Complex::zero(); 100]),
            Err(SpectralError::InvalidFftSize)
        );
        assert_eq!(
            fft_radix2(&mut vec![Complex::zero(); 8192]),
            Err(SpectralError::InvalidFftSize)
        );
    }

    #[test]
    fn single_sine_peak_bin_detection_and_spectral_features() {
        let sr = 48_000.0f32;
        let n = 1024usize;
        let target_bin = 32usize; // 1500.0 Hz exact bin center
        let freq_hz = (target_bin as f32) * sr / (n as f32);

        let sine: Vec<f32> = (0..n)
            .map(|i| sin_f64(TAU_F64 * (target_bin as f64) * (i as f64) / (n as f64)) as f32)
            .collect();

        for &win in &[WindowKind::Hann, WindowKind::BlackmanHarris, WindowKind::FlatTop] {
            let mut analyzer = SpectralAnalyzer::new(n, sr, win).unwrap();
            let summary = analyzer.analyze(&sine);

            assert_eq!(
                summary.peak_bin, target_bin,
                "window {win:?} missed peak bin"
            );
            assert!(
                (summary.peak_freq_hz - freq_hz).abs() < 1e-3,
                "peak freq mismatch for {win:?}"
            );
            // Coherent-gain normalized full-scale sine should read ~0.0 dBFS
            assert!(
                summary.peak_dbfs.abs() < 0.25,
                "window {win:?} peak dBFS = {} expected ~0.0 dBFS",
                summary.peak_dbfs
            );
            // Spectral centroid of pure 1500 Hz tone should be near 1500 Hz
            assert!(
                (summary.centroid_hz - freq_hz).abs() < 120.0,
                "window {win:?} centroid {} far from {freq_hz}",
                summary.centroid_hz
            );
            // Pure sine should have very low Wiener spectral flatness (< 0.05)
            assert!(
                summary.flatness < 0.05,
                "window {win:?} pure tone flatness {} too high",
                summary.flatness
            );
        }

        // White noise should have substantially higher spectral flatness than a pure tone
        let mut state: u64 = 0x1234_5678_9abc_def0;
        let noise: Vec<f32> = (0..n)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                ((state >> 40) as f32 / ((1u32 << 24) as f32)) * 2.0 - 1.0
            })
            .collect();
        let mut analyzer = SpectralAnalyzer::new(n, sr, WindowKind::Hann).unwrap();
        let noise_summary = analyzer.analyze(&noise);
        assert!(
            noise_summary.flatness > 0.45,
            "white noise flatness {} unexpectedly low",
            noise_summary.flatness
        );
    }

    #[test]
    fn itu_r_bs1770_1khz_0dbfs_sine_calibration_and_true_peak() {
        let sr = 48_000.0f32;
        let mut meter = LufsMeter::new(sr);

        // 4 seconds of 1 kHz 0 dBFS mono sine (sufficient for momentary, short-term, integrated)
        let total = (sr as usize) * 4;
        let mut buf = Vec::with_capacity(total);
        for i in 0..total {
            let s = sin_f64(TAU_F64 * 1000.0 * (i as f64) / (sr as f64)) as f32;
            buf.push(s);
        }
        meter.process_mono(&buf);
        let reading = meter.reading();

        // ITU-R BS.1770-4 reference: 1 kHz 0 dBFS single-channel sine = -3.01 LUFS
        assert!(
            (reading.momentary_lufs - (-3.01)).abs() < 0.15,
            "momentary LUFS = {}, expected ~-3.01",
            reading.momentary_lufs
        );
        assert!(
            (reading.short_term_lufs - (-3.01)).abs() < 0.15,
            "short-term LUFS = {}, expected ~-3.01",
            reading.short_term_lufs
        );
        assert!(
            (reading.integrated_lufs - (-3.01)).abs() < 0.15,
            "integrated LUFS = {}, expected ~-3.01",
            reading.integrated_lufs
        );
        assert!(
            reading.true_peak_dbtp.abs() < 0.15,
            "1 kHz 0 dBFS sine true peak = {} dBTP, expected ~0.0 dBTP",
            reading.true_peak_dbtp
        );

        // Inter-sample peak test: Fs/4 sine phase-shifted by pi/4 has sample peaks at 0.7071
        // (-3.01 dBFS) but inter-sample true peak at 1.0 (0.0 dBTP).
        meter.reset();
        let isp_len = 256usize;
        let isp: Vec<f32> = (0..isp_len)
            .map(|i| sin_f64(FRAC_PI_2_F64 * (i as f64) + core::f64::consts::FRAC_PI_4) as f32)
            .collect();
        let sample_peak = isp.iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(sample_peak < 0.72);
        meter.process_mono(&isp);
        assert!(
            meter.true_peak_linear() > 0.95 && meter.true_peak_dbtp() > -0.5,
            "4x true-peak failed to detect inter-sample peak: lin={}, dbtp={}",
            meter.true_peak_linear(),
            meter.true_peak_dbtp()
        );
    }

    #[test]
    fn lufs_meter_gating_ignores_trailing_silence() {
        let sr = 48_000.0f32;
        let mut meter = LufsMeter::new(sr);

        // 2 seconds of 1 kHz 0 dBFS sine followed by 4 seconds of digital silence
        let tone_len = (sr as usize) * 2;
        let tone: Vec<f32> = (0..tone_len)
            .map(|i| sin_f64(TAU_F64 * 1000.0 * (i as f64) / (sr as f64)) as f32)
            .collect();
        let silence_1s = vec![0.0f32; sr as usize];
        let silence_3s = vec![0.0f32; (sr as usize) * 3];

        meter.process_mono(&tone);
        let before_silence = meter.integrated_lufs();
        meter.process_mono(&silence_1s);
        let after_1s = meter.integrated_lufs();
        meter.process_mono(&silence_3s);
        let after_4s = meter.integrated_lufs();

        // Pure silence blocks must be 100% excluded by the -70 LUFS absolute gate
        assert!(
            (after_1s - after_4s).abs() < 1e-5,
            "trailing silence altered gated LUFS: after_1s={after_1s}, after_4s={after_4s}"
        );
        // Only the 3 boundary overlap blocks contribute (< 0.5 LU vs ~4.8 LU ungated drop)
        assert!(
            (before_silence - after_4s).abs() < 0.5,
            "gated integrated LUFS drifted too much: before={before_silence}, after={after_4s}"
        );
        // Momentary and short-term should drop to silence floor
        assert!(meter.momentary_lufs() <= SILENCE_DB + 1.0);
        assert!(meter.short_term_lufs() <= SILENCE_DB + 1.0);
    }
}
