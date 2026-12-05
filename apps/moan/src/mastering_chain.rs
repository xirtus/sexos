// SPDX-License-Identifier: GPL-3.0-only
//! All-in-One Real-Time Stereo Mastering Strip (`#![no_std]` + `alloc`, zero-alloc on audio process).
//!
//! Four-stage mastering signal flow ([`MasteringChain`]):
//! 1. **Tilt EQ** ([`TiltEq`]): Complementary RBJ low-shelf and high-shelf biquads
//!    pivoted at `1 kHz` (configurable) for smooth tonal balance without phase dip.
//! 2. **Stereo-Linked Glue Bus Compressor** ([`GlueCompressor`]): Soft-knee VCA-style
//!    stereo-linked compressor with configurable threshold, ratio, knee, attack/release,
//!    makeup gain, and real-time / peak gain-reduction metering.
//! 3. **Mid/Side Stereo Imager** ([`MidSideImager`]): Stereo width control (`0.0..=2.0`)
//!    paired with a Linkwitz-Riley 4th-order (`LR4`) mono-bass crossover (default `120 Hz`)
//!    so sub-bass remains phase-coherent across playback systems.
//! 4. **Lookahead True-Peak Brickwall Limiter + TPDF Dither** ([`LookaheadLimiter`],
//!    [`TpdfDither`]): 4x oversampled true-peak detector, O(1) amortized monotonic-deque
//!    lookahead window, configurable brickwall ceiling (`-1.0 dBTP` / `-0.3 dBTP` / custom),
//!    and 16-bit / 24-bit Triangular Probability Density Function (TPDF) export dithering.

use alloc::vec;
use alloc::vec::Vec;

use crate::spectral_fft::{
    cos_f64, exp2_f64, exp_f64, log10_f64, sin_f64, sqrt_f64, TruePeakDetector4x, SILENCE_DB,
};

/// Default Tilt EQ pivot frequency in Hz (`1000 Hz`).
pub const DEFAULT_TILT_PIVOT_HZ: f32 = 1_000.0;

/// Default mono-bass crossover frequency in Hz (`120 Hz`).
pub const DEFAULT_MONO_BASS_HZ: f32 = 120.0;

/// Streaming / broadcast true-peak ceiling preset (`-1.0 dBTP`).
pub const CEILING_STREAMING_DBTP: f32 = -1.0;

/// Loud club / CD master true-peak ceiling preset (`-0.3 dBTP`).
pub const CEILING_LOUD_DBTP: f32 = -0.3;

/// Default lookahead window in milliseconds (`5.0 ms`).
pub const DEFAULT_LOOKAHEAD_MS: f32 = 5.0;

/// Maximum lookahead delay buffer length in samples (supports up to ~20 ms at 48 kHz).
pub const MAX_LOOKAHEAD_SAMPLES: usize = 1024;

#[inline]
pub(crate) fn db_to_linear(db: f32) -> f32 {
    exp2_f64((db as f64) * core::f64::consts::LOG2_10 / 20.0) as f32
}

#[inline]
pub(crate) fn linear_to_db(lin: f32) -> f32 {
    let a = lin.abs();
    if !a.is_finite() || a <= 1e-6 {
        return SILENCE_DB;
    }
    ((20.0 * log10_f64(a as f64)) as f32).max(SILENCE_DB)
}

#[inline]
fn sanitize_sample(x: f32) -> f32 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

#[inline]
fn round_f32(x: f32) -> f32 {
    if x >= 0.0 {
        (x + 0.5) as i64 as f32
    } else {
        (x - 0.5) as i64 as f32
    }
}

// ---------------------------------------------------------------------------
// Direct Form II Transposed Biquad (f64 coefficients & state for precision)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    const UNITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    fn low_shelf(sample_rate: f64, freq_hz: f64, gain_db: f64, slope: f64) -> Self {
        if gain_db.abs() < 1e-4 {
            return Self::UNITY;
        }
        let f = freq_hz.clamp(20.0, sample_rate * 0.45);
        let a = exp2_f64(gain_db * core::f64::consts::LOG2_10 / 40.0);
        let w0 = core::f64::consts::TAU * f / sample_rate;
        let cos_w0 = cos_f64(w0);
        let sin_w0 = sin_f64(w0);
        let s = slope.clamp(0.2, 1.0);
        let alpha = 0.5 * sin_w0 * sqrt_f64((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0);
        let two_sqrt_a_alpha = 2.0 * sqrt_f64(a) * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn high_shelf(sample_rate: f64, freq_hz: f64, gain_db: f64, slope: f64) -> Self {
        if gain_db.abs() < 1e-4 {
            return Self::UNITY;
        }
        let f = freq_hz.clamp(20.0, sample_rate * 0.45);
        let a = exp2_f64(gain_db * core::f64::consts::LOG2_10 / 40.0);
        let w0 = core::f64::consts::TAU * f / sample_rate;
        let cos_w0 = cos_f64(w0);
        let sin_w0 = sin_f64(w0);
        let s = slope.clamp(0.2, 1.0);
        let alpha = 0.5 * sin_w0 * sqrt_f64((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0);
        let two_sqrt_a_alpha = 2.0 * sqrt_f64(a) * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w0);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn butterworth_lowpass(sample_rate: f64, freq_hz: f64) -> Self {
        let f = freq_hz.clamp(10.0, sample_rate * 0.45);
        let w0 = core::f64::consts::TAU * f / sample_rate;
        let cos_w0 = cos_f64(w0);
        let sin_w0 = sin_f64(w0);
        let q = core::f64::consts::FRAC_1_SQRT_2;
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 0.5 * (1.0 - cos_w0);
        let b1 = 1.0 - cos_w0;
        let b2 = 0.5 * (1.0 - cos_w0);
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    fn butterworth_highpass(sample_rate: f64, freq_hz: f64) -> Self {
        let f = freq_hz.clamp(10.0, sample_rate * 0.45);
        let w0 = core::f64::consts::TAU * f / sample_rate;
        let cos_w0 = cos_f64(w0);
        let sin_w0 = sin_f64(w0);
        let q = core::f64::consts::FRAC_1_SQRT_2;
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 0.5 * (1.0 + cos_w0);
        let b1 = -(1.0 + cos_w0);
        let b2 = 0.5 * (1.0 + cos_w0);
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[inline]
    fn process(&mut self, c: &BiquadCoeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }
}

// ---------------------------------------------------------------------------
// Stage 1: Tilt EQ (Smooth Low/High Shelf Balance around 1 kHz Pivot)
// ---------------------------------------------------------------------------

/// Configuration for Stage 1 ([`TiltEq`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TiltEqConfig {
    /// Enable/bypass toggle.
    pub enabled: bool,
    /// Tilt amount in dB (`-6.0..=+6.0`). Positive = brighter (+HF / -LF), negative = warmer (-HF / +LF).
    pub tilt_db: f32,
    /// Pivot frequency in Hz where gain stays at `0 dB` (default `1000 Hz`).
    pub pivot_hz: f32,
}

impl Default for TiltEqConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tilt_db: 0.0,
            pivot_hz: DEFAULT_TILT_PIVOT_HZ,
        }
    }
}

/// Zero-alloc stereo Tilt EQ using complementary RBJ low/high shelves around `pivot_hz`.
#[derive(Clone, Debug)]
pub struct TiltEq {
    sample_rate: f64,
    config: TiltEqConfig,
    low_coeffs: BiquadCoeffs,
    high_coeffs: BiquadCoeffs,
    low_l: BiquadState,
    low_r: BiquadState,
    high_l: BiquadState,
    high_r: BiquadState,
}

impl TiltEq {
    /// Create a new [`TiltEq`] for the given sample rate and configuration.
    pub fn new(sample_rate: f32, config: TiltEqConfig) -> Self {
        let sr = (sample_rate as f64).max(8_000.0);
        let mut eq = Self {
            sample_rate: sr,
            config,
            low_coeffs: BiquadCoeffs::UNITY,
            high_coeffs: BiquadCoeffs::UNITY,
            low_l: BiquadState::default(),
            low_r: BiquadState::default(),
            high_l: BiquadState::default(),
            high_r: BiquadState::default(),
        };
        eq.set_config(config);
        eq
    }

    /// Update Tilt EQ parameters without allocating.
    pub fn set_config(&mut self, mut config: TiltEqConfig) {
        config.tilt_db = if config.tilt_db.is_finite() {
            config.tilt_db.clamp(-12.0, 12.0)
        } else {
            0.0
        };
        config.pivot_hz = if config.pivot_hz.is_finite() {
            config.pivot_hz.clamp(100.0, (self.sample_rate as f32) * 0.4)
        } else {
            DEFAULT_TILT_PIVOT_HZ
        };
        self.config = config;
        // Complementary low/high shelves: +tilt_db boosts highs and cuts lows equally,
        // crossing through exact 0.0 dB at pivot_hz.
        let slope = 0.65;
        self.low_coeffs = BiquadCoeffs::low_shelf(
            self.sample_rate,
            config.pivot_hz as f64,
            -(config.tilt_db as f64),
            slope,
        );
        self.high_coeffs = BiquadCoeffs::high_shelf(
            self.sample_rate,
            config.pivot_hz as f64,
            config.tilt_db as f64,
            slope,
        );
    }

    /// Current Tilt EQ configuration.
    #[inline]
    pub fn config(&self) -> TiltEqConfig {
        self.config
    }

    /// Clear filter delay states.
    pub fn reset(&mut self) {
        self.low_l.reset();
        self.low_r.reset();
        self.high_l.reset();
        self.high_r.reset();
    }

    /// Process one stereo sample pair in place (zero-alloc).
    #[inline]
    pub fn process_sample(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.config.enabled || self.config.tilt_db.abs() < 1e-4 {
            return (left, right);
        }
        let l1 = self.low_l.process(&self.low_coeffs, left as f64);
        let r1 = self.low_r.process(&self.low_coeffs, right as f64);
        let l2 = self.high_l.process(&self.high_coeffs, l1);
        let r2 = self.high_r.process(&self.high_coeffs, r1);
        (l2 as f32, r2 as f32)
    }
}

// ---------------------------------------------------------------------------
// Stage 2: Stereo-Linked Glue Bus Compressor
// ---------------------------------------------------------------------------

/// Configuration for Stage 2 ([`GlueCompressor`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlueCompressorConfig {
    /// Enable/bypass toggle.
    pub enabled: bool,
    /// Compression threshold in dBFS (`-40.0..=0.0`, default `-14.0`).
    pub threshold_db: f32,
    /// Compression ratio (`1.0..=20.0`, default `2.5`).
    pub ratio: f32,
    /// Soft-knee width in dB (`0.0..=24.0`, default `6.0`).
    pub knee_db: f32,
    /// Attack time in milliseconds (`0.1..=100.0`, default `10.0`).
    pub attack_ms: f32,
    /// Release time in milliseconds (`10.0..=1000.0`, default `100.0`).
    pub release_ms: f32,
    /// Output makeup gain in dB (`-12.0..=24.0`, default `0.0`).
    pub makeup_db: f32,
}

impl Default for GlueCompressorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_db: -14.0,
            ratio: 2.5,
            knee_db: 6.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            makeup_db: 0.0,
        }
    }
}

/// Zero-alloc stereo-linked VCA-style glue bus compressor with soft knee and GR metering.
#[derive(Clone, Debug)]
pub struct GlueCompressor {
    sample_rate: f64,
    config: GlueCompressorConfig,
    attack_coeff: f32,
    release_coeff: f32,
    makeup_linear: f32,
    env_gr_db: f32,
    peak_gr_db: f32,
}

impl GlueCompressor {
    /// Create a new [`GlueCompressor`] for the given sample rate and configuration.
    pub fn new(sample_rate: f32, config: GlueCompressorConfig) -> Self {
        let sr = (sample_rate as f64).max(8_000.0);
        let mut comp = Self {
            sample_rate: sr,
            config,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            makeup_linear: 1.0,
            env_gr_db: 0.0,
            peak_gr_db: 0.0,
        };
        comp.set_config(config);
        comp
    }

    /// Update compressor parameters without allocating.
    pub fn set_config(&mut self, mut config: GlueCompressorConfig) {
        config.threshold_db = if config.threshold_db.is_finite() {
            config.threshold_db.clamp(-60.0, 0.0)
        } else {
            -14.0
        };
        config.ratio = if config.ratio.is_finite() {
            config.ratio.clamp(1.0, 20.0)
        } else {
            2.5
        };
        config.knee_db = if config.knee_db.is_finite() {
            config.knee_db.clamp(0.0, 24.0)
        } else {
            6.0
        };
        config.attack_ms = if config.attack_ms.is_finite() {
            config.attack_ms.clamp(0.1, 200.0)
        } else {
            10.0
        };
        config.release_ms = if config.release_ms.is_finite() {
            config.release_ms.clamp(5.0, 2000.0)
        } else {
            100.0
        };
        config.makeup_db = if config.makeup_db.is_finite() {
            config.makeup_db.clamp(-12.0, 24.0)
        } else {
            0.0
        };
        self.config = config;
        self.attack_coeff =
            exp_f64(-1.0 / ((config.attack_ms as f64) * 0.001 * self.sample_rate)) as f32;
        self.release_coeff =
            exp_f64(-1.0 / ((config.release_ms as f64) * 0.001 * self.sample_rate)) as f32;
        self.makeup_linear = db_to_linear(config.makeup_db);
    }

    /// Current compressor configuration.
    #[inline]
    pub fn config(&self) -> GlueCompressorConfig {
        self.config
    }

    /// Instantaneous gain reduction meter in positive dB (`0.0` = no compression).
    #[inline]
    pub fn current_gr_db(&self) -> f32 {
        self.env_gr_db
    }

    /// Peak gain reduction recorded since last [`Self::reset`] or [`Self::reset_peak_gr`].
    #[inline]
    pub fn peak_gr_db(&self) -> f32 {
        self.peak_gr_db
    }

    /// Reset peak GR meter while keeping envelope state intact.
    #[inline]
    pub fn reset_peak_gr(&mut self) {
        self.peak_gr_db = self.env_gr_db;
    }

    /// Reset envelope and GR meters.
    pub fn reset(&mut self) {
        self.env_gr_db = 0.0;
        self.peak_gr_db = 0.0;
    }

    #[inline]
    fn compute_gain_reduction_db(&self, in_db: f32) -> f32 {
        let slope = 1.0 - 1.0 / self.config.ratio;
        let overshoot = in_db - self.config.threshold_db;
        let w = self.config.knee_db;
        if w <= 1e-3 {
            if overshoot > 0.0 {
                overshoot * slope
            } else {
                0.0
            }
        } else if 2.0 * overshoot < -w {
            0.0
        } else if 2.0 * overshoot <= w {
            let x = overshoot + 0.5 * w;
            slope * (x * x) / (2.0 * w)
        } else {
            overshoot * slope
        }
    }

    /// Process one stereo sample pair with stereo-linked detection (zero-alloc).
    #[inline]
    pub fn process_sample(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.config.enabled {
            self.env_gr_db = 0.0;
            return (left, right);
        }
        let detector = left.abs().max(right.abs());
        let in_db = linear_to_db(detector);
        let target_gr = self.compute_gain_reduction_db(in_db);
        let coeff = if target_gr > self.env_gr_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_gr_db = coeff * self.env_gr_db + (1.0 - coeff) * target_gr;
        if self.env_gr_db > self.peak_gr_db {
            self.peak_gr_db = self.env_gr_db;
        }
        let gain = db_to_linear(-self.env_gr_db) * self.makeup_linear;
        (left * gain, right * gain)
    }
}

// ---------------------------------------------------------------------------
// Stage 3: Mid/Side Stereo Imager with LR4 Mono-Bass Crossover
// ---------------------------------------------------------------------------

/// Configuration for Stage 3 ([`MidSideImager`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidSideImagerConfig {
    /// Enable/bypass toggle.
    pub enabled: bool,
    /// Stereo width (`0.0..=2.0`): `0.0` = mono fold-down, `1.0` = unity, `2.0` = max wide.
    pub width: f32,
    /// Mono-bass crossover frequency in Hz (default `120.0 Hz`; `0.0` disables crossover).
    pub mono_bass_hz: f32,
}

impl Default for MidSideImagerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            width: 1.0,
            mono_bass_hz: DEFAULT_MONO_BASS_HZ,
        }
    }
}

/// Zero-alloc Mid/Side stereo imager with Linkwitz-Riley 4th-order (`LR4`) mono-bass crossover.
#[derive(Clone, Debug)]
pub struct MidSideImager {
    sample_rate: f64,
    config: MidSideImagerConfig,
    lp_coeffs: BiquadCoeffs,
    hp_coeffs: BiquadCoeffs,
    // Cascaded 2nd-order Butterworth stages form exact Linkwitz-Riley 4th-order (LR4):
    // LP4 + HP4 sums constructively to flat 0 dB across the crossover frequency.
    lp1_l: BiquadState,
    lp2_l: BiquadState,
    lp1_r: BiquadState,
    lp2_r: BiquadState,
    hp1_l: BiquadState,
    hp2_l: BiquadState,
    hp1_r: BiquadState,
    hp2_r: BiquadState,
}

impl MidSideImager {
    /// Create a new [`MidSideImager`] for the given sample rate and configuration.
    pub fn new(sample_rate: f32, config: MidSideImagerConfig) -> Self {
        let sr = (sample_rate as f64).max(8_000.0);
        let mut imager = Self {
            sample_rate: sr,
            config,
            lp_coeffs: BiquadCoeffs::UNITY,
            hp_coeffs: BiquadCoeffs::UNITY,
            lp1_l: BiquadState::default(),
            lp2_l: BiquadState::default(),
            lp1_r: BiquadState::default(),
            lp2_r: BiquadState::default(),
            hp1_l: BiquadState::default(),
            hp2_l: BiquadState::default(),
            hp1_r: BiquadState::default(),
            hp2_r: BiquadState::default(),
        };
        imager.set_config(config);
        imager
    }

    /// Update imager width and mono-bass crossover frequency without allocating.
    pub fn set_config(&mut self, mut config: MidSideImagerConfig) {
        config.width = if config.width.is_finite() {
            config.width.clamp(0.0, 2.0)
        } else {
            1.0
        };
        config.mono_bass_hz = if config.mono_bass_hz.is_finite() && config.mono_bass_hz > 0.0 {
            config.mono_bass_hz.clamp(20.0, 500.0)
        } else {
            0.0
        };
        self.config = config;
        if config.mono_bass_hz > 0.0 {
            let fc = config.mono_bass_hz as f64;
            self.lp_coeffs = BiquadCoeffs::butterworth_lowpass(self.sample_rate, fc);
            self.hp_coeffs = BiquadCoeffs::butterworth_highpass(self.sample_rate, fc);
        }
    }

    /// Current imager configuration.
    #[inline]
    pub fn config(&self) -> MidSideImagerConfig {
        self.config
    }

    /// Clear LR4 crossover filter states.
    pub fn reset(&mut self) {
        self.lp1_l.reset();
        self.lp2_l.reset();
        self.lp1_r.reset();
        self.lp2_r.reset();
        self.hp1_l.reset();
        self.hp2_l.reset();
        self.hp1_r.reset();
        self.hp2_r.reset();
    }

    /// Process one stereo sample pair (zero-alloc).
    #[inline]
    pub fn process_sample(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.config.enabled {
            return (left, right);
        }
        let w = self.config.width as f64;
        if self.config.mono_bass_hz <= 0.0 {
            let mid = 0.5 * (left as f64 + right as f64);
            let side = 0.5 * (left as f64 - right as f64) * w;
            return ((mid + side) as f32, (mid - side) as f32);
        }

        let xl = left as f64;
        let xr = right as f64;

        // LR4 lowpass band -> summed to phase-coherent mono
        let low_l = self
            .lp2_l
            .process(&self.lp_coeffs, self.lp1_l.process(&self.lp_coeffs, xl));
        let low_r = self
            .lp2_r
            .process(&self.lp_coeffs, self.lp1_r.process(&self.lp_coeffs, xr));
        let low_mono = 0.5 * (low_l + low_r);

        // LR4 highpass band -> Mid/Side width scaling
        let hi_l = self
            .hp2_l
            .process(&self.hp_coeffs, self.hp1_l.process(&self.hp_coeffs, xl));
        let hi_r = self
            .hp2_r
            .process(&self.hp_coeffs, self.hp1_r.process(&self.hp_coeffs, xr));
        let mid_hi = 0.5 * (hi_l + hi_r);
        let side_hi = 0.5 * (hi_l - hi_r) * w;

        ((low_mono + mid_hi + side_hi) as f32, (low_mono + mid_hi - side_hi) as f32)
    }
}

// ---------------------------------------------------------------------------
// Stage 4a: TPDF Dithering (16-bit / 24-bit Export)
// ---------------------------------------------------------------------------

/// Export dithering bit depth for [`TpdfDither`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherBitDepth {
    /// Bypass dithering (32-bit float passthrough).
    Off,
    /// 16-bit signed PCM TPDF dither (`1 LSB = 1 / 32768`).
    Bit16,
    /// 24-bit signed PCM TPDF dither (`1 LSB = 1 / 8388608`).
    Bit24,
}

impl DitherBitDepth {
    /// Step size of one least-significant bit in normalized `[-1.0, 1.0]` float units.
    #[inline]
    pub const fn lsb_amplitude(self) -> f32 {
        match self {
            DitherBitDepth::Off => 0.0,
            DitherBitDepth::Bit16 => 1.0 / 32_768.0,
            DitherBitDepth::Bit24 => 1.0 / 8_388_608.0,
        }
    }
}

/// Zero-alloc stereo Triangular Probability Density Function (TPDF) ditherer.
///
/// Generates decorrelated stereo triangular noise strictly bounded in `[-1 LSB, +1 LSB]`
/// with zero mean (`E[d] = 0`) and variance `1/6 LSB^2`, eliminating quantization harmonic
/// distortion on 16-bit and 24-bit master exports.
#[derive(Clone, Debug)]
pub struct TpdfDither {
    bit_depth: DitherBitDepth,
    state_l: u64,
    state_r: u64,
    initial_seed: u64,
}

impl TpdfDither {
    /// Default deterministic PRNG seed.
    pub const DEFAULT_SEED: u64 = 0x9E37_79B9_7F4A_7C15;

    /// Create a new [`TpdfDither`] with the specified bit depth and deterministic seed.
    pub fn new(bit_depth: DitherBitDepth, seed: u64) -> Self {
        let base = if seed == 0 { Self::DEFAULT_SEED } else { seed };
        Self {
            bit_depth,
            state_l: base,
            state_r: base ^ 0xD1B5_4A32_D192_ED03,
            initial_seed: base,
        }
    }

    /// Current dithering bit depth.
    #[inline]
    pub fn bit_depth(&self) -> DitherBitDepth {
        self.bit_depth
    }

    /// Update dithering bit depth.
    #[inline]
    pub fn set_bit_depth(&mut self, bit_depth: DitherBitDepth) {
        self.bit_depth = bit_depth;
    }

    /// Reset PRNG states to their initial deterministic seed.
    pub fn reset(&mut self) {
        self.state_l = self.initial_seed;
        self.state_r = self.initial_seed ^ 0xD1B5_4A32_D192_ED03;
    }

    #[inline]
    fn next_u32(state: &mut u64) -> u32 {
        // xorshift64* (fast, high quality, pure integer, no_std)
        let mut x = *state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *state = x;
        ((x.wrapping_mul(0x2545_F491_4F6C_DD1D)) >> 32) as u32
    }

    /// Generate one TPDF sample in `[-1.0, +1.0]` (in units of 1 LSB).
    #[inline]
    fn next_tpdf_lsb(state: &mut u64) -> f32 {
        // Two independent uniform variables in [0.0, 1.0): u1 - u2 is in (-1.0, +1.0)
        // with exact triangular PDF centered at 0.
        const INV_2_32: f32 = 1.0 / 4_294_967_296.0;
        let u1 = (Self::next_u32(state) as f32) * INV_2_32;
        let u2 = (Self::next_u32(state) as f32) * INV_2_32;
        (u1 - u2).clamp(-1.0, 1.0)
    }

    /// Generate one TPDF noise pair `(noise_l, noise_r)` scaled to `[-1 LSB, +1 LSB]`.
    #[inline]
    pub fn next_noise_pair(&mut self) -> (f32, f32) {
        let lsb = self.bit_depth.lsb_amplitude();
        if lsb == 0.0 {
            return (0.0, 0.0);
        }
        (
            Self::next_tpdf_lsb(&mut self.state_l) * lsb,
            Self::next_tpdf_lsb(&mut self.state_r) * lsb,
        )
    }

    /// Apply TPDF dither to a stereo float sample without quantization.
    #[inline]
    pub fn dither_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let (nl, nr) = self.next_noise_pair();
        (left + nl, right + nr)
    }

    /// Apply TPDF dither and quantize a stereo float sample to 16-bit signed PCM (`i16`).
    #[inline]
    pub fn quantize_stereo_i16(&mut self, left: f32, right: f32) -> [i16; 2] {
        let nl = Self::next_tpdf_lsb(&mut self.state_l);
        let nr = Self::next_tpdf_lsb(&mut self.state_r);
        let ql = round_f32(sanitize_sample(left) * 32_768.0 + nl).clamp(-32_768.0, 32_767.0) as i16;
        let qr = round_f32(sanitize_sample(right) * 32_768.0 + nr).clamp(-32_768.0, 32_767.0) as i16;
        [ql, qr]
    }

    /// Apply TPDF dither and quantize a stereo float sample to 24-bit signed PCM (`i32` in `[-8388608, 8388607]`).
    #[inline]
    pub fn quantize_stereo_i24(&mut self, left: f32, right: f32) -> [i32; 2] {
        let nl = Self::next_tpdf_lsb(&mut self.state_l);
        let nr = Self::next_tpdf_lsb(&mut self.state_r);
        let ql = round_f32(sanitize_sample(left) * 8_388_608.0 + nl)
            .clamp(-8_388_608.0, 8_388_607.0) as i32;
        let qr = round_f32(sanitize_sample(right) * 8_388_608.0 + nr)
            .clamp(-8_388_608.0, 8_388_607.0) as i32;
        [ql, qr]
    }
}

// ---------------------------------------------------------------------------
// Stage 4b: Lookahead 4x True-Peak Brickwall Limiter
// ---------------------------------------------------------------------------

/// Configuration for Stage 4 ([`LookaheadLimiter`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimiterConfig {
    /// Enable/bypass toggle.
    pub enabled: bool,
    /// True-peak brickwall ceiling in dBTP (e.g. `-1.0` for streaming, `-0.3` for loud masters).
    pub ceiling_dbtp: f32,
    /// Lookahead window in milliseconds (`0.5..=20.0`, default `5.0`).
    pub lookahead_ms: f32,
    /// Gain recovery release time in milliseconds (`10.0..=500.0`, default `80.0`).
    pub release_ms: f32,
}

impl Default for LimiterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ceiling_dbtp: CEILING_STREAMING_DBTP,
            lookahead_ms: DEFAULT_LOOKAHEAD_MS,
            release_ms: 80.0,
        }
    }
}

/// Zero-alloc lookahead 4x true-peak brickwall limiter.
///
/// Uses a pre-allocated ring buffer and an O(1)-amortized monotonic deque to track the
/// maximum true peak over the lookahead window, ramping gain smoothly before transients
/// arrive and strictly enforcing `|out| <= ceiling_linear` on every single output sample.
#[derive(Clone, Debug)]
pub struct LookaheadLimiter {
    sample_rate: f64,
    config: LimiterConfig,
    ceiling_linear: f32,
    lookahead_samples: usize,
    attack_coeff: f32,
    release_coeff: f32,
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    delay_peak: Vec<f32>,
    write_pos: usize,
    // Monotonic decreasing deque of (sample_index, peak_value) in fixed-capacity ring buffer
    deque_idx: Vec<u64>,
    deque_val: Vec<f32>,
    deque_head: usize,
    deque_tail: usize,
    deque_len: usize,
    sample_counter: u64,
    /// Band-limited 4x interpolator (the BS.1770 true-peak filter `LufsMeter` uses).
    true_peak: TruePeakDetector4x,
    gain: f32,
    peak_gr_db: f32,
}

impl LookaheadLimiter {
    /// Create a new [`LookaheadLimiter`] pre-allocating its lookahead buffers once.
    pub fn new(sample_rate: f32, config: LimiterConfig) -> Self {
        let sr = (sample_rate as f64).max(8_000.0);
        let cap = MAX_LOOKAHEAD_SAMPLES + 1;
        let mut limiter = Self {
            sample_rate: sr,
            config,
            ceiling_linear: db_to_linear(CEILING_STREAMING_DBTP),
            lookahead_samples: 1,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            delay_l: vec![0.0; cap],
            delay_r: vec![0.0; cap],
            delay_peak: vec![0.0; cap],
            write_pos: 0,
            deque_idx: vec![0; cap],
            deque_val: vec![0.0; cap],
            deque_head: 0,
            deque_tail: 0,
            deque_len: 0,
            sample_counter: 0,
            true_peak: TruePeakDetector4x::new(),
            gain: 1.0,
            peak_gr_db: 0.0,
        };
        limiter.set_config(config);
        limiter
    }

    /// Update limiter parameters without allocating.
    pub fn set_config(&mut self, mut config: LimiterConfig) {
        config.ceiling_dbtp = if config.ceiling_dbtp.is_finite() {
            config.ceiling_dbtp.clamp(-24.0, 0.0)
        } else {
            CEILING_STREAMING_DBTP
        };
        config.lookahead_ms = if config.lookahead_ms.is_finite() {
            config.lookahead_ms.clamp(0.5, 20.0)
        } else {
            DEFAULT_LOOKAHEAD_MS
        };
        config.release_ms = if config.release_ms.is_finite() {
            config.release_ms.clamp(10.0, 1000.0)
        } else {
            80.0
        };
        self.config = config;
        self.ceiling_linear = db_to_linear(config.ceiling_dbtp);
        let la = (((config.lookahead_ms as f64) * 0.001 * self.sample_rate) + 0.5) as usize;
        // The true-peak filter reports on points DELAY_SAMPLES behind its input, so the
        // lookahead must reach past them for the gain to be ready in time.
        self.lookahead_samples = la.clamp(TruePeakDetector4x::DELAY_SAMPLES + 2, MAX_LOOKAHEAD_SAMPLES);
        // Smooth attack time constant ~ lookahead / 3 so gain settles cleanly before peak arrives
        let attack_samples = ((self.lookahead_samples as f64) / 3.0).max(1.0);
        self.attack_coeff = exp_f64(-1.0 / attack_samples) as f32;
        self.release_coeff =
            exp_f64(-1.0 / ((config.release_ms as f64) * 0.001 * self.sample_rate)) as f32;
    }

    /// Current limiter configuration.
    #[inline]
    pub fn config(&self) -> LimiterConfig {
        self.config
    }

    /// Brickwall ceiling in linear amplitude (`10^(ceiling_dbtp / 20)`).
    #[inline]
    pub fn ceiling_linear(&self) -> f32 {
        self.ceiling_linear
    }

    /// Processing latency introduced by the lookahead buffer, in samples.
    #[inline]
    pub fn latency_samples(&self) -> usize {
        if self.config.enabled {
            self.lookahead_samples
        } else {
            0
        }
    }

    /// Instantaneous limiter gain reduction in positive dB (`0.0` = unity).
    #[inline]
    pub fn current_gr_db(&self) -> f32 {
        (-linear_to_db(self.gain)).max(0.0)
    }

    /// Peak limiter gain reduction in positive dB since last reset.
    #[inline]
    pub fn peak_gr_db(&self) -> f32 {
        self.peak_gr_db
    }

    /// Reset delay lines, peak deque, and envelope state without allocating.
    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.delay_peak.fill(0.0);
        self.write_pos = 0;
        self.deque_head = 0;
        self.deque_tail = 0;
        self.deque_len = 0;
        self.sample_counter = 0;
        self.true_peak.reset();
        self.gain = 1.0;
        self.peak_gr_db = 0.0;
    }

    #[inline]
    fn deque_push_and_max(&mut self, idx: u64, val: f32) -> f32 {
        let cap = self.deque_idx.len();
        let window = self.lookahead_samples as u64 + 1;

        // Pop expired entries from front
        while self.deque_len > 0 {
            let front_idx = self.deque_idx[self.deque_head];
            if idx.saturating_sub(front_idx) >= window {
                self.deque_head = (self.deque_head + 1) % cap;
                self.deque_len -= 1;
            } else {
                break;
            }
        }

        // Pop smaller entries from back to keep deque monotonically decreasing
        while self.deque_len > 0 {
            let back_pos = if self.deque_tail == 0 {
                cap - 1
            } else {
                self.deque_tail - 1
            };
            if self.deque_val[back_pos] <= val {
                self.deque_tail = back_pos;
                self.deque_len -= 1;
            } else {
                break;
            }
        }

        // Push current entry to back
        self.deque_idx[self.deque_tail] = idx;
        self.deque_val[self.deque_tail] = val;
        self.deque_tail = (self.deque_tail + 1) % cap;
        self.deque_len += 1;

        self.deque_val[self.deque_head]
    }

    /// Process one stereo sample pair through the lookahead brickwall limiter (zero-alloc).
    #[inline]
    pub fn process_sample(&mut self, left: f32, right: f32) -> (f32, f32) {
        if !self.config.enabled {
            self.gain = 1.0;
            return (left, right);
        }

        let buf_len = self.delay_l.len();
        let inter = self.true_peak.push_stereo_sample(left, right);
        let direct = left.abs().max(right.abs());
        let peak_in = inter.max(direct);

        // Store the incoming sample; its peak starts as its own magnitude.
        self.delay_l[self.write_pos] = left;
        self.delay_r[self.write_pos] = right;
        self.delay_peak[self.write_pos] = direct;
        // The interpolated points lie between samples n-6 and n-5: charge both, so the
        // per-sample safety floor below sees intersample peaks next to each sample.
        let d = TruePeakDetector4x::DELAY_SAMPLES;
        for back in [d, d - 1] {
            let pos = (self.write_pos + buf_len - back) % buf_len;
            if inter > self.delay_peak[pos] {
                self.delay_peak[pos] = inter;
            }
        }

        let read_pos = (self.write_pos + buf_len - self.lookahead_samples) % buf_len;
        let delayed_l = self.delay_l[read_pos];
        let delayed_r = self.delay_r[read_pos];
        let delayed_peak = self.delay_peak[read_pos].max(delayed_l.abs().max(delayed_r.abs()));

        self.write_pos = (self.write_pos + 1) % buf_len;

        let idx = self.sample_counter;
        self.sample_counter = self.sample_counter.wrapping_add(1);
        let window_peak = self.deque_push_and_max(idx, peak_in);

        let ceiling = self.ceiling_linear;
        let target_gain = if window_peak > ceiling {
            ceiling / window_peak
        } else {
            1.0
        };

        // Smooth attack / release gain tracking
        let coeff = if target_gain < self.gain {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.gain = coeff * self.gain + (1.0 - coeff) * target_gain;

        // Hard brickwall safety floor so delayed sample + 4x true-peak NEVER exceed ceiling
        if delayed_peak > ceiling {
            let required_now = ceiling / delayed_peak;
            if self.gain > required_now {
                self.gain = required_now;
            }
        }

        let gr_db = self.current_gr_db();
        if gr_db > self.peak_gr_db {
            self.peak_gr_db = gr_db;
        }

        // Final clamp guards against 1-ULP IEEE-754 rounding overshoot
        let out_l = (delayed_l * self.gain).clamp(-ceiling, ceiling);
        let out_r = (delayed_r * self.gain).clamp(-ceiling, ceiling);
        (out_l, out_r)
    }
}

// ---------------------------------------------------------------------------
// Complete 4-Stage Mastering Strip
// ---------------------------------------------------------------------------

/// Named mastering presets for instant studio configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MasteringPreset {
    /// Neutral, transparent streaming master (`-1.0 dBTP`, gentle glue).
    Transparent,
    /// Punchy, loud club / electronic master (`-0.3 dBTP`, tight mono bass, wider highs).
    ClubLoud,
    /// Warm, glued rock/band bus master (`-1.0 dBTP`, assertive glue compression).
    RockGlue,
    /// Voice-focused broadcast / podcast master (`-1.0 dBTP`, mono-compatible, presence lift).
    BroadcastVoice,
    /// Wide dynamic range film score master (`-1.0 dBTP`, minimal compression, wide stage).
    FilmDynamic,
}

impl MasteringPreset {
    /// Return calibrated [`MasteringConfig`] parameters for this preset.
    pub fn config(self) -> MasteringConfig {
        match self {
            MasteringPreset::Transparent => MasteringConfig {
                tilt_eq: TiltEqConfig {
                    enabled: true,
                    tilt_db: 0.0,
                    pivot_hz: DEFAULT_TILT_PIVOT_HZ,
                },
                compressor: GlueCompressorConfig {
                    enabled: true,
                    threshold_db: -14.0,
                    ratio: 2.0,
                    knee_db: 6.0,
                    attack_ms: 15.0,
                    release_ms: 120.0,
                    makeup_db: 0.5,
                },
                imager: MidSideImagerConfig {
                    enabled: true,
                    width: 1.0,
                    mono_bass_hz: DEFAULT_MONO_BASS_HZ,
                },
                limiter: LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_STREAMING_DBTP,
                    lookahead_ms: DEFAULT_LOOKAHEAD_MS,
                    release_ms: 80.0,
                },
                dither: DitherBitDepth::Bit24,
            },
            MasteringPreset::ClubLoud => MasteringConfig {
                tilt_eq: TiltEqConfig {
                    enabled: true,
                    tilt_db: 0.8,
                    pivot_hz: DEFAULT_TILT_PIVOT_HZ,
                },
                compressor: GlueCompressorConfig {
                    enabled: true,
                    threshold_db: -12.0,
                    ratio: 3.0,
                    knee_db: 4.0,
                    attack_ms: 10.0,
                    release_ms: 80.0,
                    makeup_db: 2.0,
                },
                imager: MidSideImagerConfig {
                    enabled: true,
                    width: 1.2,
                    mono_bass_hz: 130.0,
                },
                limiter: LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_LOUD_DBTP,
                    lookahead_ms: 4.0,
                    release_ms: 60.0,
                },
                dither: DitherBitDepth::Bit16,
            },
            MasteringPreset::RockGlue => MasteringConfig {
                tilt_eq: TiltEqConfig {
                    enabled: true,
                    tilt_db: 0.5,
                    pivot_hz: 900.0,
                },
                compressor: GlueCompressorConfig {
                    enabled: true,
                    threshold_db: -16.0,
                    ratio: 3.5,
                    knee_db: 6.0,
                    attack_ms: 12.0,
                    release_ms: 100.0,
                    makeup_db: 1.5,
                },
                imager: MidSideImagerConfig {
                    enabled: true,
                    width: 1.1,
                    mono_bass_hz: DEFAULT_MONO_BASS_HZ,
                },
                limiter: LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_STREAMING_DBTP,
                    lookahead_ms: DEFAULT_LOOKAHEAD_MS,
                    release_ms: 90.0,
                },
                dither: DitherBitDepth::Bit24,
            },
            MasteringPreset::BroadcastVoice => MasteringConfig {
                tilt_eq: TiltEqConfig {
                    enabled: true,
                    tilt_db: 1.0,
                    pivot_hz: 1_200.0,
                },
                compressor: GlueCompressorConfig {
                    enabled: true,
                    threshold_db: -18.0,
                    ratio: 3.0,
                    knee_db: 8.0,
                    attack_ms: 5.0,
                    release_ms: 120.0,
                    makeup_db: 2.5,
                },
                imager: MidSideImagerConfig {
                    enabled: true,
                    width: 0.7,
                    mono_bass_hz: 150.0,
                },
                limiter: LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_STREAMING_DBTP,
                    lookahead_ms: DEFAULT_LOOKAHEAD_MS,
                    release_ms: 100.0,
                },
                dither: DitherBitDepth::Bit16,
            },
            MasteringPreset::FilmDynamic => MasteringConfig {
                tilt_eq: TiltEqConfig {
                    enabled: true,
                    tilt_db: -0.3,
                    pivot_hz: DEFAULT_TILT_PIVOT_HZ,
                },
                compressor: GlueCompressorConfig {
                    enabled: true,
                    threshold_db: -20.0,
                    ratio: 1.6,
                    knee_db: 10.0,
                    attack_ms: 25.0,
                    release_ms: 250.0,
                    makeup_db: 0.0,
                },
                imager: MidSideImagerConfig {
                    enabled: true,
                    width: 1.15,
                    mono_bass_hz: 100.0,
                },
                limiter: LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_STREAMING_DBTP,
                    lookahead_ms: 6.0,
                    release_ms: 150.0,
                },
                dither: DitherBitDepth::Bit24,
            },
        }
    }
}

/// Complete configuration for [`MasteringChain`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasteringConfig {
    pub tilt_eq: TiltEqConfig,
    pub compressor: GlueCompressorConfig,
    pub imager: MidSideImagerConfig,
    pub limiter: LimiterConfig,
    pub dither: DitherBitDepth,
}

impl Default for MasteringConfig {
    fn default() -> Self {
        MasteringPreset::Transparent.config()
    }
}

/// Snapshot of real-time mastering strip meters.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasteringMeters {
    /// Current glue compressor gain reduction in positive dB.
    pub compressor_gr_db: f32,
    /// Peak glue compressor gain reduction in positive dB.
    pub compressor_peak_gr_db: f32,
    /// Current brickwall limiter gain reduction in positive dB.
    pub limiter_gr_db: f32,
    /// Peak brickwall limiter gain reduction in positive dB.
    pub limiter_peak_gr_db: f32,
    /// Peak output sample level in dBFS since last reset.
    pub output_peak_dbfs: f32,
}

/// Zero-alloc real-time 4-stage stereo mastering strip.
///
/// Signal path: `TiltEq` -> `GlueCompressor` -> `MidSideImager` -> `LookaheadLimiter` -> `TpdfDither`.
#[derive(Clone, Debug)]
pub struct MasteringChain {
    sample_rate: f32,
    pub tilt_eq: TiltEq,
    pub compressor: GlueCompressor,
    pub imager: MidSideImager,
    pub limiter: LookaheadLimiter,
    pub dither: TpdfDither,
    output_peak_lin: f32,
}

impl MasteringChain {
    /// Create a new [`MasteringChain`] at `sample_rate` Hz using `config`.
    /// All delay lines are pre-allocated here; audio processing is strictly zero-alloc.
    pub fn new(sample_rate: f32, config: MasteringConfig) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            sample_rate: sr,
            tilt_eq: TiltEq::new(sr, config.tilt_eq),
            compressor: GlueCompressor::new(sr, config.compressor),
            imager: MidSideImager::new(sr, config.imager),
            limiter: LookaheadLimiter::new(sr, config.limiter),
            dither: TpdfDither::new(config.dither, TpdfDither::DEFAULT_SEED),
            output_peak_lin: 0.0,
        }
    }

    /// Create a new [`MasteringChain`] from a named [`MasteringPreset`].
    pub fn from_preset(sample_rate: f32, preset: MasteringPreset) -> Self {
        Self::new(sample_rate, preset.config())
    }

    /// Sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Update all four stages + dither configuration without allocating.
    pub fn set_config(&mut self, config: MasteringConfig) {
        self.tilt_eq.set_config(config.tilt_eq);
        self.compressor.set_config(config.compressor);
        self.imager.set_config(config.imager);
        self.limiter.set_config(config.limiter);
        self.dither.set_bit_depth(config.dither);
    }

    /// Read back the current full configuration.
    pub fn config(&self) -> MasteringConfig {
        MasteringConfig {
            tilt_eq: self.tilt_eq.config(),
            compressor: self.compressor.config(),
            imager: self.imager.config(),
            limiter: self.limiter.config(),
            dither: self.dither.bit_depth(),
        }
    }

    /// Total lookahead latency introduced by the strip, in samples.
    #[inline]
    pub fn latency_samples(&self) -> usize {
        self.limiter.latency_samples()
    }

    /// Current meter readings across compressor, limiter, and output peak.
    #[inline]
    pub fn meters(&self) -> MasteringMeters {
        MasteringMeters {
            compressor_gr_db: self.compressor.current_gr_db(),
            compressor_peak_gr_db: self.compressor.peak_gr_db(),
            limiter_gr_db: self.limiter.current_gr_db(),
            limiter_peak_gr_db: self.limiter.peak_gr_db(),
            output_peak_dbfs: linear_to_db(self.output_peak_lin),
        }
    }

    /// Reset all filter states, delay lines, PRNG, and peak meters without allocating.
    pub fn reset(&mut self) {
        self.tilt_eq.reset();
        self.compressor.reset();
        self.imager.reset();
        self.limiter.reset();
        self.dither.reset();
        self.output_peak_lin = 0.0;
    }

    /// Process one stereo sample pair through all 4 stages + optional TPDF dither (zero-alloc).
    #[inline]
    pub fn process_sample(&mut self, left: f32, right: f32) -> (f32, f32) {
        let l0 = sanitize_sample(left);
        let r0 = sanitize_sample(right);

        // Stage 1: Tilt EQ
        let (l1, r1) = self.tilt_eq.process_sample(l0, r0);
        // Stage 2: Stereo-Linked Glue Bus Compressor
        let (l2, r2) = self.compressor.process_sample(l1, r1);
        // Stage 3: Mid/Side Stereo Imager + Mono-Bass Crossover
        let (l3, r3) = self.imager.process_sample(l2, r2);
        // Stage 4: Lookahead True-Peak Brickwall Limiter
        let (mut l4, mut r4) = self.limiter.process_sample(l3, r3);

        // Optional TPDF export dither (respecting brickwall ceiling when limiter is active)
        if self.dither.bit_depth() != DitherBitDepth::Off {
            let (dl, dr) = self.dither.dither_stereo(l4, r4);
            if self.limiter.config().enabled {
                let c = self.limiter.ceiling_linear();
                l4 = dl.clamp(-c, c);
                r4 = dr.clamp(-c, c);
            } else {
                l4 = dl;
                r4 = dr;
            }
        }

        let pk = l4.abs().max(r4.abs());
        if pk > self.output_peak_lin {
            self.output_peak_lin = pk;
        }
        (l4, r4)
    }

    /// Process planar stereo buffers in place (zero-alloc).
    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len());
        for i in 0..n {
            let (ol, or) = self.process_sample(left[i], right[i]);
            left[i] = ol;
            right[i] = or;
        }
    }

    /// Process interleaved stereo `[L, R]` frames in place (zero-alloc).
    pub fn process_frames(&mut self, frames: &mut [[f32; 2]]) {
        for frame in frames.iter_mut() {
            let (ol, or) = self.process_sample(frame[0], frame[1]);
            frame[0] = ol;
            frame[1] = or;
        }
    }

    /// Process a stereo block and export TPDF-dithered 16-bit PCM frames into `out`.
    pub fn process_to_i16(&mut self, left: &[f32], right: &[f32], out: &mut [[i16; 2]]) {
        let n = left.len().min(right.len()).min(out.len());
        let saved_dither = self.dither.bit_depth();
        self.dither.set_bit_depth(DitherBitDepth::Off);
        for i in 0..n {
            let (ol, or) = self.process_sample(left[i], right[i]);
            out[i] = self.dither.quantize_stereo_i16(ol, or);
        }
        self.dither.set_bit_depth(saved_dither);
    }

    /// Process a stereo block and export TPDF-dithered 24-bit PCM frames (`i32`) into `out`.
    pub fn process_to_i24(&mut self, left: &[f32], right: &[f32], out: &mut [[i32; 2]]) {
        let n = left.len().min(right.len()).min(out.len());
        let saved_dither = self.dither.bit_depth();
        self.dither.set_bit_depth(DitherBitDepth::Off);
        for i in 0..n {
            let (ol, or) = self.process_sample(left[i], right[i]);
            out[i] = self.dither.quantize_stereo_i24(ol, or);
        }
        self.dither.set_bit_depth(saved_dither);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectral_fft::sin_f64;

    const SR: f32 = 48_000.0;

    fn sine_sample(freq_hz: f64, idx: usize, sr: f64) -> f32 {
        sin_f64(core::f64::consts::TAU * freq_hz * (idx as f64) / sr) as f32
    }

    #[test]
    fn limiter_holds_intersample_true_peak_under_the_ceiling() {
        // Sines near fs/4 at 1.2 have intersample peaks well above their samples (a 12 kHz
        // sine at a 45 degree phase never samples above 0.85); the limiter must see them.
        for &(freq, phase) in &[(10_000.0f64, 0.0f64), (12_000.0, core::f64::consts::FRAC_PI_4), (11_000.0, 0.3)] {
            let mut lim = LookaheadLimiter::new(
                SR,
                LimiterConfig {
                    enabled: true,
                    ceiling_dbtp: CEILING_STREAMING_DBTP,
                    lookahead_ms: DEFAULT_LOOKAHEAD_MS,
                    release_ms: 80.0,
                },
            );
            // The meter sees the whole output, lookahead silence included, so it doesn't
            // start mid-waveform (a cut-in step makes the interpolator ring).
            let mut meter = crate::spectral_fft::LufsMeter::new(SR);
            for i in 0..(SR as usize) {
                let arg = core::f64::consts::TAU * freq * (i as f64) / (SR as f64) + phase;
                let x = 1.2 * sin_f64(arg) as f32;
                let (l, r) = lim.process_sample(x, x);
                meter.process_sample(l, r);
            }
            let tp = meter.true_peak_dbtp();
            assert!(
                tp <= CEILING_STREAMING_DBTP + 0.1,
                "{freq} Hz: output true peak {tp} dBTP over the {CEILING_STREAMING_DBTP} dBTP ceiling"
            );
            assert!(tp > CEILING_STREAMING_DBTP - 1.5, "{freq} Hz: over-attenuated to {tp} dBTP");
        }
    }

    #[test]
    fn brickwall_limiter_enforces_ceiling_zero_overshoots_at_neg1_and_neg03_dbtp() {
        for &ceiling_dbtp in &[CEILING_STREAMING_DBTP, CEILING_LOUD_DBTP] {
            let mut cfg = MasteringConfig::default();
            cfg.tilt_eq.enabled = false;
            cfg.compressor.enabled = false;
            cfg.imager.enabled = false;
            cfg.limiter.enabled = true;
            cfg.limiter.ceiling_dbtp = ceiling_dbtp;
            cfg.limiter.lookahead_ms = 5.0;
            cfg.dither = DitherBitDepth::Bit24;

            let mut chain = MasteringChain::new(SR, cfg);
            let ceiling_lin = chain.limiter.ceiling_linear();

            let mut max_abs = 0.0f32;
            let mut overshoots = 0usize;

            // Feed hot +12 dBFS transients, impulses, and multi-tone bursts
            for i in 0..9_600 {
                let burst = if (i % 800) < 20 { 4.0 } else { 1.8 };
                let l = burst * sine_sample(440.0, i, SR as f64);
                let r = burst * sine_sample(1_130.0, i, SR as f64);
                let (ol, or) = chain.process_sample(l, r);
                let pk = ol.abs().max(or.abs());
                if pk > max_abs {
                    max_abs = pk;
                }
                if pk > ceiling_lin {
                    overshoots += 1;
                }
            }

            assert_eq!(
                overshoots, 0,
                "zero samples may exceed ceiling {ceiling_dbtp} dBTP ({ceiling_lin})"
            );
            assert!(
                max_abs > ceiling_lin * 0.85,
                "limiter should actually drive near ceiling, got {max_abs} vs {ceiling_lin}"
            );
            assert!(
                chain.meters().limiter_peak_gr_db > 6.0,
                "expected significant limiter GR on +12 dBFS signal"
            );
        }
    }

    #[test]
    fn mono_bass_crossover_keeps_sub_bass_phase_coherent() {
        let mut imager = MidSideImager::new(
            SR,
            MidSideImagerConfig {
                enabled: true,
                width: 1.8,
                mono_bass_hz: DEFAULT_MONO_BASS_HZ,
            },
        );

        // Feed a 50 Hz sub-bass hard-panned left (pure L, zero R) and measure steady-state
        // L/R correlation after filter settling.
        let mut sum_lr = 0.0f64;
        let mut sum_ll = 0.0f64;
        let mut sum_rr = 0.0f64;
        let settle = 4_800;
        let total = 14_400;

        for i in 0..total {
            let sub = sine_sample(50.0, i, SR as f64);
            let (ol, or) = imager.process_sample(sub, 0.0);
            if i >= settle {
                let l = ol as f64;
                let r = or as f64;
                sum_lr += l * r;
                sum_ll += l * l;
                sum_rr += r * r;
            }
        }

        let corr = sum_lr / sqrt_f64(sum_ll * sum_rr);
        assert!(
            corr > 0.97,
            "50 Hz sub-bass below 120 Hz crossover must be highly phase-coherent (mono), got r={corr}"
        );

        // Meanwhile, a 2 kHz hard-panned signal with width=1.8 should retain strong stereo separation
        imager.reset();
        let mut hi_side_energy = 0.0f64;
        let mut hi_mid_energy = 0.0f64;
        for i in 0..4_800 {
            let hi = sine_sample(2_000.0, i, SR as f64);
            let (ol, or) = imager.process_sample(hi, 0.0);
            if i >= 1_200 {
                let m = 0.5 * (ol as f64 + or as f64);
                let s = 0.5 * (ol as f64 - or as f64);
                hi_mid_energy += m * m;
                hi_side_energy += s * s;
            }
        }
        assert!(
            hi_side_energy > hi_mid_energy * 2.5,
            "2 kHz signal at width=1.8 should be widened, mid={hi_mid_energy}, side={hi_side_energy}"
        );
    }

    #[test]
    fn mid_side_width_zero_folds_down_to_exact_mono() {
        let mut imager = MidSideImager::new(
            SR,
            MidSideImagerConfig {
                enabled: true,
                width: 0.0,
                mono_bass_hz: DEFAULT_MONO_BASS_HZ,
            },
        );

        for i in 0..4_096 {
            let l = sine_sample(310.0, i, SR as f64) * 0.7;
            let r = sine_sample(1_450.0, i, SR as f64) * -0.5;
            let (ol, or) = imager.process_sample(l, r);
            assert!(
                (ol - or).abs() <= 1e-6,
                "width=0.0 must fold stereo to exact mono at sample {i}: L={ol}, R={or}"
            );
        }
    }

    #[test]
    fn tpdf_dither_bounds_and_quantization_accuracy() {
        for &depth in &[DitherBitDepth::Bit16, DitherBitDepth::Bit24] {
            let lsb = depth.lsb_amplitude();
            let mut dither = TpdfDither::new(depth, TpdfDither::DEFAULT_SEED);
            let n = 20_000usize;
            let mut sum_l = 0.0f64;
            let mut sum_r = 0.0f64;
            let mut sum_sq_l = 0.0f64;
            let mut max_abs = 0.0f32;

            for _ in 0..n {
                let (nl, nr) = dither.next_noise_pair();
                assert!(
                    nl.abs() <= lsb + 1e-12 && nr.abs() <= lsb + 1e-12,
                    "TPDF noise must stay within +/- 1 LSB ({lsb}), got ({nl}, {nr})"
                );
                max_abs = max_abs.max(nl.abs()).max(nr.abs());
                sum_l += nl as f64;
                sum_r += nr as f64;
                sum_sq_l += (nl as f64) * (nl as f64);
            }

            let mean_l = (sum_l / n as f64).abs();
            let mean_r = (sum_r / n as f64).abs();
            // Expected TPDF variance is (1/6) * LSB^2
            let expected_var = (lsb as f64) * (lsb as f64) / 6.0;
            let measured_var = sum_sq_l / n as f64;

            assert!(
                mean_l < (lsb as f64) * 0.05 && mean_r < (lsb as f64) * 0.05,
                "TPDF dither must be zero-mean, got ({mean_l}, {mean_r})"
            );
            assert!(
                (measured_var - expected_var).abs() < expected_var * 0.12,
                "TPDF variance should match LSB^2/6: measured={measured_var}, expected={expected_var}"
            );
            assert!(max_abs > lsb * 0.9, "TPDF should span near full +/- 1 LSB range");
        }

        // Verify 16-bit and 24-bit quantized exports stay strictly in signed range
        let mut chain = MasteringChain::from_preset(SR, MasteringPreset::Transparent);
        let left = vec![0.5f32; 256];
        let right = vec![-0.5f32; 256];
        let mut out16 = vec![[0i16; 2]; 256];
        let mut out24 = vec![[0i32; 2]; 256];
        chain.process_to_i16(&left, &right, &mut out16);
        chain.reset();
        chain.process_to_i24(&left, &right, &mut out24);

        for &[l, r] in &out24 {
            assert!((-8_388_608..=8_388_607).contains(&l));
            assert!((-8_388_608..=8_388_607).contains(&r));
        }
        // After lookahead settles, output should be non-zero
        assert!(out16[255][0] != 0 || out16[255][1] != 0);
    }

    #[test]
    fn tilt_eq_and_glue_compressor_shape_spectrum_and_dynamics() {
        // Tilt EQ: +4 dB tilt should boost 6 kHz relative to 120 Hz while staying near 0 dB at 1 kHz
        let mut eq = TiltEq::new(
            SR,
            TiltEqConfig {
                enabled: true,
                tilt_db: 4.0,
                pivot_hz: DEFAULT_TILT_PIVOT_HZ,
            },
        );
        let measure_rms = |eq: &mut TiltEq, freq_hz: f64| -> f64 {
            eq.reset();
            let mut sum = 0.0f64;
            for i in 0..4_800 {
                let s = sine_sample(freq_hz, i, SR as f64);
                let (ol, _) = eq.process_sample(s, s);
                if i >= 1_200 {
                    sum += (ol as f64) * (ol as f64);
                }
            }
            sqrt_f64(sum / 3_600.0)
        };
        let rms_low = measure_rms(&mut eq, 120.0);
        let rms_pivot = measure_rms(&mut eq, 1_000.0);
        let rms_high = measure_rms(&mut eq, 6_000.0);
        let unity_rms = core::f64::consts::FRAC_1_SQRT_2;

        assert!(rms_high > rms_pivot * 1.25, "high band should be boosted");
        assert!(rms_low < rms_pivot * 0.80, "low band should be attenuated");
        assert!(
            (rms_pivot - unity_rms).abs() < 0.05,
            "1 kHz pivot should remain near 0 dB unity: got {rms_pivot} vs {unity_rms}"
        );

        // Glue Compressor: loud signal above threshold engages GR meter and applies stereo-linked gain
        let mut comp = GlueCompressor::new(
            SR,
            GlueCompressorConfig {
                enabled: true,
                threshold_db: -18.0,
                ratio: 4.0,
                knee_db: 6.0,
                attack_ms: 5.0,
                release_ms: 80.0,
                makeup_db: 0.0,
            },
        );
        for i in 0..4_800 {
            let l = 0.8 * sine_sample(440.0, i, SR as f64);
            let r = 0.2 * sine_sample(440.0, i, SR as f64);
            let (ol, or) = comp.process_sample(l, r);
            // Stereo-linked gain must preserve exact L/R amplitude ratio
            if l.abs() > 1e-4 {
                assert!(
                    ((ol / l) - (or / r)).abs() < 1e-5,
                    "stereo-linked compressor must apply identical gain to L and R"
                );
            }
        }
        assert!(
            comp.current_gr_db() > 5.0 && comp.peak_gr_db() >= comp.current_gr_db(),
            "expected > 5 dB GR on -2 dBFS signal at -18 dBFS threshold, got {}",
            comp.current_gr_db()
        );
    }
}
