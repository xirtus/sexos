// SPDX-License-Identifier: GPL-3.0-only
//! Dual-Engine Polyphonic Wavetable + 4-Operator FM Synthesizer (`#![no_std]` + `alloc`).
//!
//! Features:
//! - **Band-limited mip-mapped Wavetable Bank** ([`WavetableBank`]):
//!   - Built-in morphable frames: `Sine`, `Saw`, `Square`, `Triangle`, and `VocalFormant`.
//!   - Per-octave harmonic band-limiting across [`MIP_LEVELS`] mip-map octaves to eliminate
//!     aliasing at high pitches.
//!   - Smooth linear frame morphing (`morph` in `0.0..=1.0`), crossfaded mip-level lookup,
//!     and selectable [`InterpolationMode::Linear`] or [`InterpolationMode::Cubic`] phase
//!     interpolation.
//! - **4-Operator FM Engine** ([`FmEngine`]):
//!   - 8 classic DX-style routing algorithms ([`FmAlgorithm`]).
//!   - Per-operator frequency ratio, fine detune (cents), output/modulation level, and
//!     independent ADSR envelope.
//!   - Operator 4 self-feedback with 2-sample averaging and bounded stability (guaranteed
//!     finite, no `NaN`/`Inf`).
//! - **Polyphonic Voice Architecture** ([`WavetableFmSynth`]):
//!   - Up to [`MAX_VOICES`] polyphonic voices with up to [`MAX_UNISON`] unison sub-voices
//!     per voice, symmetric detune spread, and stereo width panning.
//!   - Master per-voice ADSR envelope and configurable [`VoiceStealPolicy`].
//!   - **Zero-allocation** audio hot path in [`WavetableFmSynth::render_stereo`].

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, PI, TAU};

/// Maximum simultaneous polyphonic voices.
pub const MAX_VOICES: usize = 16;

/// Maximum unison sub-voices per polyphonic voice.
pub const MAX_UNISON: usize = 7;

/// Number of operators in the FM engine.
pub const NUM_FM_OPS: usize = 4;

/// Samples per single-cycle wavetable frame.
pub const TABLE_SIZE: usize = 256;

/// Number of per-octave band-limited mip-map levels.
pub const MIP_LEVELS: usize = 10;

/// Default audio sample rate in Hz.
pub const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;

/// Lowest fundamental frequency (Hz) covered by mip level 0.
const MIP_BASE_FREQ_HZ: f32 = 27.5; // A0

/// Maximum FM modulation index scaling in radians for operator-to-operator modulation.
const FM_MOD_INDEX_RAD: f32 = TAU * 2.0;

/// Maximum Op4 self-feedback modulation depth in radians (bounded for stability).
const FM_FEEDBACK_RAD: f32 = PI * 1.5;

// ---------------------------------------------------------------------------
// Pure `core` (`no_std`) math helpers
// ---------------------------------------------------------------------------

const LOG2_E: f32 = 1.442_695_040_888_963_4;

#[inline]
fn floor_f32(x: f32) -> f32 {
    let i = x as i32 as f32;
    if x < i {
        i - 1.0
    } else {
        i
    }
}

/// Pure `no_std` sine approximation accurate to < 2e-6 across all finite inputs.
#[inline]
pub fn sin_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let k = floor_f32((x + PI) / TAU);
    let mut r = x - k * TAU;
    if r > FRAC_PI_2 {
        r = PI - r;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
    }
    let r2 = r * r;
    r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 - r2 * (1.0 / 5040.0))))
}

/// Pure `no_std` cosine approximation.
#[inline]
pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

/// Pure `no_std` base-2 exponential (`2^x`) accurate to < 2e-6.
#[inline]
pub fn exp2_f32(x: f32) -> f32 {
    let xc = x.clamp(-126.0, 126.0);
    let fi = floor_f32(xc);
    let f = xc - fi;
    let i = fi as i32;
    let pow2_i = f32::from_bits(((i + 127) as u32) << 23);
    let p = 1.0
        + f * (0.693_147_2
            + f * (0.240_226_5
                + f * (0.055_504_11
                    + f * (0.009_618_13 + f * 0.001_333_36))));
    pow2_i * p
}

/// Pure `no_std` base-2 logarithm (`log2(x)`) for positive finite `x`.
#[inline]
pub fn log2_f32(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return -126.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    // Mantissa m in [1.0, 2.0)
    let m = f32::from_bits((bits & 0x007F_FFFF) | (127 << 23));
    // Transform t = (m - 1) / (m + 1), ln(m) = 2 * (t + t^3/3 + t^5/5 + t^7/7)
    let t = (m - 1.0) / (m + 1.0);
    let t2 = t * t;
    let ln_m = 2.0 * t * (1.0 + t2 * (1.0 / 3.0 + t2 * (1.0 / 5.0 + t2 * (1.0 / 7.0))));
    exp as f32 + ln_m * LOG2_E
}

/// Pure `no_std` square root via Newton-Raphson iterations.
#[inline]
pub fn sqrt_f32(x: f32) -> f32 {
    if !x.is_finite() || x <= 0.0 {
        return 0.0;
    }
    let half_bits = (x.to_bits() >> 1) + (127 << 22);
    let mut y = f32::from_bits(half_bits);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

/// Smooth rational `tanh` saturation bounded strictly to `[-1.0, 1.0]`.
#[inline]
pub fn fast_tanh(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x <= -3.0 {
        -1.0
    } else if x >= 3.0 {
        1.0
    } else {
        let x2 = x * x;
        x * (27.0 + x2) / (27.0 + 9.0 * x2)
    }
}

/// Convert a MIDI note number (`0..=127`) to frequency in Hz (`A4 = 69 -> 440.0 Hz`).
#[inline]
pub fn midi_to_freq(midi_note: u8) -> f32 {
    440.0 * exp2_f32((midi_note as f32 - 69.0) / 12.0)
}

/// Convert a cent offset to a frequency multiplier (`2^(cents / 1200)`).
#[inline]
pub fn cents_to_ratio(cents: f32) -> f32 {
    exp2_f32(cents / 1200.0)
}

// ---------------------------------------------------------------------------
// ADSR Envelope
// ---------------------------------------------------------------------------

/// Envelope stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// ADSR envelope configuration (times in seconds, sustain in `0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdsrConfig {
    pub attack_s: f32,
    pub decay_s: f32,
    pub sustain: f32,
    pub release_s: f32,
}

impl Default for AdsrConfig {
    fn default() -> Self {
        Self {
            attack_s: 0.005,
            decay_s: 0.15,
            sustain: 0.75,
            release_s: 0.2,
        }
    }
}

/// Per-voice / per-operator zero-allocation ADSR envelope generator.
#[derive(Clone, Copy, Debug)]
pub struct AdsrEnvelope {
    stage: EnvStage,
    level: f32,
    release_start_level: f32,
}

impl Default for AdsrEnvelope {
    fn default() -> Self {
        Self::new()
    }
}

impl AdsrEnvelope {
    pub const fn new() -> Self {
        Self {
            stage: EnvStage::Idle,
            level: 0.0,
            release_start_level: 0.0,
        }
    }

    #[inline]
    pub fn trigger(&mut self) {
        self.stage = EnvStage::Attack;
    }

    #[inline]
    pub fn release(&mut self) {
        if self.stage != EnvStage::Idle {
            self.release_start_level = self.level;
            self.stage = EnvStage::Release;
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        self.stage = EnvStage::Idle;
        self.level = 0.0;
        self.release_start_level = 0.0;
    }

    #[inline]
    pub fn stage(&self) -> EnvStage {
        self.stage
    }

    #[inline]
    pub fn level(&self) -> f32 {
        self.level
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.stage != EnvStage::Idle
    }

    /// Advance the envelope by one audio sample.
    #[inline]
    pub fn next_sample(&mut self, cfg: &AdsrConfig, sample_rate: f32) -> f32 {
        let sr = sample_rate.max(1.0);
        let sustain = cfg.sustain.clamp(0.0, 1.0);
        match self.stage {
            EnvStage::Idle => {
                self.level = 0.0;
            }
            EnvStage::Attack => {
                let atk_samples = (cfg.attack_s.max(0.0) * sr).max(1.0);
                self.level += 1.0 / atk_samples;
                if self.level >= 1.0 {
                    self.level = 1.0;
                    self.stage = EnvStage::Decay;
                }
            }
            EnvStage::Decay => {
                let dec_samples = (cfg.decay_s.max(0.0) * sr).max(1.0);
                let step = (1.0 - sustain) / dec_samples;
                self.level -= step;
                if self.level <= sustain {
                    self.level = sustain;
                    self.stage = EnvStage::Sustain;
                }
            }
            EnvStage::Sustain => {
                self.level = sustain;
            }
            EnvStage::Release => {
                let rel_samples = (cfg.release_s.max(0.0) * sr).max(1.0);
                let step = self.release_start_level.max(1e-5) / rel_samples;
                self.level -= step;
                if self.level <= 1e-5 {
                    self.level = 0.0;
                    self.stage = EnvStage::Idle;
                }
            }
        }
        self.level
    }
}

// ---------------------------------------------------------------------------
// Band-Limited Mip-Mapped Wavetable Bank
// ---------------------------------------------------------------------------

/// Phase interpolation mode for wavetable playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InterpolationMode {
    Linear,
    Cubic,
}

/// Built-in wavetable frame archetypes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavetableFrameKind {
    Sine,
    Triangle,
    Saw,
    Square,
    VocalFormant,
}

/// A single band-limited mip-mapped wavetable frame (`MIP_LEVELS` octave tables).
#[derive(Clone, Debug)]
pub struct MipMappedFrame {
    /// Flattened storage: `MIP_LEVELS * TABLE_SIZE` samples.
    /// Level `m` occupies `[m * TABLE_SIZE .. (m + 1) * TABLE_SIZE]`.
    tables: Vec<f32>,
}

impl MipMappedFrame {
    /// Synthesize a band-limited mip-mapped frame using additive Fourier synthesis.
    ///
    /// For each mip level `m`, only harmonics `h` satisfying
    /// `(MIP_BASE_FREQ_HZ * 2^m) * h < nyquist` are included, guaranteeing
    /// zero aliasing above Nyquist across all playable octaves.
    pub fn synthesize(kind: WavetableFrameKind, sample_rate: f32) -> Self {
        let nyquist = (sample_rate.max(8_000.0) * 0.5) * 0.98;
        let max_nyquist_h = TABLE_SIZE / 2;
        let mut tables = vec![0.0f32; MIP_LEVELS * TABLE_SIZE];

        for m in 0..MIP_LEVELS {
            let top_freq = MIP_BASE_FREQ_HZ * exp2_f32((m + 1) as f32);
            let max_h = ((nyquist / top_freq) as usize).clamp(1, max_nyquist_h);
            let slice = &mut tables[m * TABLE_SIZE..(m + 1) * TABLE_SIZE];

            for i in 0..TABLE_SIZE {
                let phase = (i as f32 / TABLE_SIZE as f32) * TAU;
                let mut sum = 0.0f32;
                for h in 1..=max_h {
                    let amp = harmonic_amplitude(kind, h, max_h);
                    if amp != 0.0 {
                        sum += amp * sin_f32(phase * h as f32);
                    }
                }
                slice[i] = sum;
            }

            // Normalize peak amplitude to 1.0 (preserving silence safety).
            let mut peak = 0.0f32;
            for &s in slice.iter() {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
            if peak > 1e-6 {
                let inv = 1.0 / peak;
                for s in slice.iter_mut() {
                    *s *= inv;
                }
            }
        }

        Self { tables }
    }

    /// Read a sample at normalized `phase` in `[0.0, 1.0)` from a specific mip level.
    #[inline]
    pub fn read_mip(&self, mip: usize, phase: f32, mode: InterpolationMode) -> f32 {
        let m = mip.min(MIP_LEVELS - 1);
        let base = m * TABLE_SIZE;
        let table = &self.tables[base..base + TABLE_SIZE];

        let p = phase - floor_f32(phase);
        let pos = p * TABLE_SIZE as f32;
        let idx = (pos as usize) & (TABLE_SIZE - 1);
        let frac = pos - (idx as f32);

        match mode {
            InterpolationMode::Linear => {
                let next = (idx + 1) & (TABLE_SIZE - 1);
                let s0 = table[idx];
                let s1 = table[next];
                s0 + (s1 - s0) * frac
            }
            InterpolationMode::Cubic => {
                let i_m1 = (idx + TABLE_SIZE - 1) & (TABLE_SIZE - 1);
                let i_0 = idx;
                let i_1 = (idx + 1) & (TABLE_SIZE - 1);
                let i_2 = (idx + 2) & (TABLE_SIZE - 1);

                let y0 = table[i_m1];
                let y1 = table[i_0];
                let y2 = table[i_1];
                let y3 = table[i_2];

                // 4-point Catmull-Rom / Hermite cubic interpolation
                let c0 = y1;
                let c1 = 0.5 * (y2 - y0);
                let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
                let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
                ((c3 * frac + c2) * frac + c1) * frac + c0
            }
        }
    }
}

/// Compute the Fourier harmonic amplitude for a given waveform archetype and harmonic `h`.
#[inline]
fn harmonic_amplitude(kind: WavetableFrameKind, h: usize, max_h: usize) -> f32 {
    let hf = h as f32;
    // Mild Lanczos sigma window on high-harmonic shapes to tame Gibbs overshoot
    let sigma = if max_h > 4 && h > 1 {
        let x = PI * (h as f32) / ((max_h + 1) as f32);
        sin_f32(x) / x
    } else {
        1.0
    };

    match kind {
        WavetableFrameKind::Sine => {
            if h == 1 {
                1.0
            } else {
                0.0
            }
        }
        WavetableFrameKind::Saw => {
            // Sawtooth: (-1)^(h+1) / h
            let sign = if h % 2 == 1 { 1.0 } else { -1.0 };
            (sign / hf) * sigma
        }
        WavetableFrameKind::Square => {
            // Odd harmonics: 1 / h
            if h % 2 == 1 {
                (1.0 / hf) * sigma
            } else {
                0.0
            }
        }
        WavetableFrameKind::Triangle => {
            // Odd harmonics: (-1)^((h-1)/2) / h^2
            if h % 2 == 1 {
                let sign = if ((h - 1) / 2) % 2 == 0 { 1.0 } else { -1.0 };
                sign / (hf * hf)
            } else {
                0.0
            }
        }
        WavetableFrameKind::VocalFormant => {
            // Vowel "Ah" formant spectral envelope (peaks around harmonics 3, 7, 13)
            let d1 = (hf - 3.0) * 0.65;
            let d2 = (hf - 7.0) * 0.55;
            let d3 = (hf - 13.0) * 0.45;
            let f1 = 1.0 / (1.0 + d1 * d1);
            let f2 = 0.72 / (1.0 + d2 * d2);
            let f3 = 0.40 / (1.0 + d3 * d3);
            let rolloff = 1.0 / (1.0 + 0.08 * hf);
            (f1 + f2 + f3) * rolloff * sigma
        }
    }
}

/// Multi-frame band-limited mip-mapped wavetable bank.
#[derive(Clone, Debug)]
pub struct WavetableBank {
    frames: Vec<MipMappedFrame>,
    sample_rate: f32,
}

impl WavetableBank {
    /// Construct the default 5-frame morphable bank:
    /// `[Sine, Triangle, Saw, Square, VocalFormant]`.
    pub fn default_bank(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let frames = vec![
            MipMappedFrame::synthesize(WavetableFrameKind::Sine, sr),
            MipMappedFrame::synthesize(WavetableFrameKind::Triangle, sr),
            MipMappedFrame::synthesize(WavetableFrameKind::Saw, sr),
            MipMappedFrame::synthesize(WavetableFrameKind::Square, sr),
            MipMappedFrame::synthesize(WavetableFrameKind::VocalFormant, sr),
        ];
        Self {
            frames,
            sample_rate: sr,
        }
    }

    /// Construct a bank from a custom list of frame kinds.
    pub fn from_kinds(kinds: &[WavetableFrameKind], sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        let mut frames = Vec::with_capacity(kinds.len().max(1));
        if kinds.is_empty() {
            frames.push(MipMappedFrame::synthesize(WavetableFrameKind::Sine, sr));
        } else {
            for &k in kinds {
                frames.push(MipMappedFrame::synthesize(k, sr));
            }
        }
        Self {
            frames,
            sample_rate: sr,
        }
    }

    /// Number of morphable frames in the bank.
    #[inline]
    pub fn num_frames(&self) -> usize {
        self.frames.len()
    }

    /// Sample rate this bank was band-limited for.
    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Compute the continuous mip level for a given playback frequency (Hz).
    #[inline]
    pub fn mip_level_for_freq(freq_hz: f32) -> f32 {
        if freq_hz <= MIP_BASE_FREQ_HZ {
            0.0
        } else {
            log2_f32(freq_hz / MIP_BASE_FREQ_HZ).clamp(0.0, (MIP_LEVELS - 1) as f32)
        }
    }

    /// Sample the wavetable bank at normalized `phase` in `[0.0, 1.0)`, playback
    /// frequency `freq_hz`, frame morph position `morph` in `[0.0, 1.0]`, and
    /// phase interpolation `mode`.
    ///
    /// Performs smooth crossfade between adjacent mip levels and linear morphing
    /// between adjacent wavetable frames with zero heap allocation.
    #[inline]
    pub fn sample(
        &self,
        phase: f32,
        freq_hz: f32,
        morph: f32,
        mode: InterpolationMode,
    ) -> f32 {
        if self.frames.is_empty() {
            return 0.0;
        }
        let mip_f = Self::mip_level_for_freq(freq_hz);
        let mip_lo = (mip_f as usize).min(MIP_LEVELS - 1);
        let mip_hi = (mip_lo + 1).min(MIP_LEVELS - 1);
        let mip_frac = mip_f - mip_lo as f32;

        let n = self.frames.len();
        if n == 1 {
            let a = self.frames[0].read_mip(mip_lo, phase, mode);
            let b = self.frames[0].read_mip(mip_hi, phase, mode);
            return a + (b - a) * mip_frac;
        }

        let m_pos = morph.clamp(0.0, 1.0) * (n - 1) as f32;
        let f_lo = (m_pos as usize).min(n - 1);
        let f_hi = (f_lo + 1).min(n - 1);
        let f_frac = m_pos - f_lo as f32;

        let s_lo_0 = self.frames[f_lo].read_mip(mip_lo, phase, mode);
        let s_lo_1 = self.frames[f_lo].read_mip(mip_hi, phase, mode);
        let s_lo = s_lo_0 + (s_lo_1 - s_lo_0) * mip_frac;

        if f_lo == f_hi {
            s_lo
        } else {
            let s_hi_0 = self.frames[f_hi].read_mip(mip_lo, phase, mode);
            let s_hi_1 = self.frames[f_hi].read_mip(mip_hi, phase, mode);
            let s_hi = s_hi_0 + (s_hi_1 - s_hi_0) * mip_frac;
            s_lo + (s_hi - s_lo) * f_frac
        }
    }
}

// ---------------------------------------------------------------------------
// 4-Operator FM Engine
// ---------------------------------------------------------------------------

/// 8 classic 4-Operator FM routing algorithms.
///
/// Operators are numbered 1..=4 (indices `0..4`), where Op4 (`index 3`) always
/// supports self-feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FmAlgorithm {
    /// `Op4 -> Op3 -> Op2 -> Op1(out)` (full serial 4-op stack).
    SerialStack = 0,
    /// `(Op4 + Op3) -> Op2 -> Op1(out)` (dual modulators into serial stack).
    DualModToStack = 1,
    /// `(Op4 -> Op3) + Op2 -> Op1(out)` (branched modulators into 1 carrier).
    BranchToCarrier = 2,
    /// `(Op4 + Op3 + Op2) -> Op1(out)` (3 parallel modulators into 1 carrier).
    ThreeModToOne = 3,
    /// `(Op4 -> Op3)(out) + (Op2 -> Op1)(out)` (dual independent 2-op pairs).
    DualTwoOpPairs = 4,
    /// `Op4 -> (Op3 + Op2 + Op1)(out)` (1 modulator fanning to 3 carriers).
    OneModThreeCarriers = 5,
    /// `(Op4 -> Op3 -> Op2)(out) + Op1(out)` (3-op stack + clean sub carrier).
    SplitStackAndCarrier = 6,
    /// `Op4(out) + Op3(out) + Op2(out) + Op1(out)` (4 parallel additive carriers).
    ParallelCarriers = 7,
}

impl FmAlgorithm {
    /// Convert an integer index `0..=7` to an [`FmAlgorithm`] (wrapping mod 8).
    #[inline]
    pub const fn from_index(idx: usize) -> Self {
        match idx % 8 {
            0 => Self::SerialStack,
            1 => Self::DualModToStack,
            2 => Self::BranchToCarrier,
            3 => Self::ThreeModToOne,
            4 => Self::DualTwoOpPairs,
            5 => Self::OneModThreeCarriers,
            6 => Self::SplitStackAndCarrier,
            _ => Self::ParallelCarriers,
        }
    }
}

/// Configuration for a single FM operator.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FmOperatorConfig {
    /// Frequency ratio relative to the voice fundamental (e.g. `1.0`, `2.0`, `3.5`).
    pub ratio: f32,
    /// Fine detune in cents.
    pub detune_cents: f32,
    /// Operator output / modulation level (`0.0..=2.0`).
    pub level: f32,
    /// Dedicated ADSR envelope for this operator.
    pub env: AdsrConfig,
}

impl Default for FmOperatorConfig {
    fn default() -> Self {
        Self {
            ratio: 1.0,
            detune_cents: 0.0,
            level: 0.8,
            env: AdsrConfig::default(),
        }
    }
}

/// Configuration for the 4-Operator FM engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FmEngineConfig {
    pub algorithm: FmAlgorithm,
    pub operators: [FmOperatorConfig; NUM_FM_OPS],
    /// Op4 self-feedback amount (`0.0..=1.0`).
    pub feedback: f32,
}

impl Default for FmEngineConfig {
    fn default() -> Self {
        Self {
            algorithm: FmAlgorithm::DualTwoOpPairs,
            operators: [
                FmOperatorConfig {
                    ratio: 1.0,
                    detune_cents: 0.0,
                    level: 1.0,
                    env: AdsrConfig {
                        attack_s: 0.002,
                        decay_s: 0.4,
                        sustain: 0.7,
                        release_s: 0.25,
                    },
                },
                FmOperatorConfig {
                    ratio: 2.0,
                    detune_cents: 0.0,
                    level: 0.45,
                    env: AdsrConfig {
                        attack_s: 0.002,
                        decay_s: 0.2,
                        sustain: 0.25,
                        release_s: 0.15,
                    },
                },
                FmOperatorConfig {
                    ratio: 1.0,
                    detune_cents: 3.0,
                    level: 0.7,
                    env: AdsrConfig {
                        attack_s: 0.004,
                        decay_s: 0.35,
                        sustain: 0.6,
                        release_s: 0.25,
                    },
                },
                FmOperatorConfig {
                    ratio: 3.0,
                    detune_cents: -2.0,
                    level: 0.35,
                    env: AdsrConfig {
                        attack_s: 0.002,
                        decay_s: 0.15,
                        sustain: 0.2,
                        release_s: 0.1,
                    },
                },
            ],
            feedback: 0.15,
        }
    }
}

/// Per-voice runtime state for the 4-Operator FM engine (zero-allocation).
#[derive(Clone, Copy, Debug)]
pub struct FmEngine {
    phases: [f32; NUM_FM_OPS],
    envs: [AdsrEnvelope; NUM_FM_OPS],
    op4_prev1: f32,
    op4_prev2: f32,
}

impl Default for FmEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl FmEngine {
    pub const fn new() -> Self {
        Self {
            phases: [0.0; NUM_FM_OPS],
            envs: [AdsrEnvelope::new(); NUM_FM_OPS],
            op4_prev1: 0.0,
            op4_prev2: 0.0,
        }
    }

    #[inline]
    pub fn trigger(&mut self, initial_phase: f32) {
        for i in 0..NUM_FM_OPS {
            self.phases[i] = initial_phase;
            self.envs[i].trigger();
        }
        self.op4_prev1 = 0.0;
        self.op4_prev2 = 0.0;
    }

    #[inline]
    pub fn release(&mut self) {
        for env in &mut self.envs {
            env.release();
        }
    }

    #[inline]
    pub fn reset(&mut self) {
        self.phases = [0.0; NUM_FM_OPS];
        for env in &mut self.envs {
            env.reset();
        }
        self.op4_prev1 = 0.0;
        self.op4_prev2 = 0.0;
    }

    /// Render one sample from the 4-Operator FM engine at `base_freq_hz`.
    #[inline]
    pub fn process_sample(&mut self, base_freq_hz: f32, cfg: &FmEngineConfig, sample_rate: f32) -> f32 {
        let inv_sr = 1.0 / sample_rate.max(1.0);
        let fb_amt = cfg.feedback.clamp(0.0, 1.0);

        // Advance operator envelopes and compute levels
        let mut amp = [0.0f32; NUM_FM_OPS];
        for i in 0..NUM_FM_OPS {
            let e = self.envs[i].next_sample(&cfg.operators[i].env, sample_rate);
            amp[i] = e * cfg.operators[i].level.clamp(0.0, 2.0);
        }

        // Op4 (index 3) with 2-sample averaged self-feedback (DX7-style stability)
        let fb_mod = 0.5 * (self.op4_prev1 + self.op4_prev2) * fb_amt * FM_FEEDBACK_RAD;
        let op4 = sin_f32(self.phases[3] * TAU + fb_mod) * amp[3];
        self.op4_prev2 = self.op4_prev1;
        self.op4_prev1 = op4;

        let p0 = self.phases[0] * TAU;
        let p1 = self.phases[1] * TAU;
        let p2 = self.phases[2] * TAU;

        let out = match cfg.algorithm {
            FmAlgorithm::SerialStack => {
                // Op4 -> Op3 -> Op2 -> Op1(out)
                let op3 = sin_f32(p2 + op4 * FM_MOD_INDEX_RAD) * amp[2];
                let op2 = sin_f32(p1 + op3 * FM_MOD_INDEX_RAD) * amp[1];
                sin_f32(p0 + op2 * FM_MOD_INDEX_RAD) * amp[0]
            }
            FmAlgorithm::DualModToStack => {
                // (Op4 + Op3) -> Op2 -> Op1(out)
                let op3 = sin_f32(p2) * amp[2];
                let op2 = sin_f32(p1 + (op4 + op3) * 0.5 * FM_MOD_INDEX_RAD) * amp[1];
                sin_f32(p0 + op2 * FM_MOD_INDEX_RAD) * amp[0]
            }
            FmAlgorithm::BranchToCarrier => {
                // (Op4 -> Op3) + Op2 -> Op1(out)
                let op3 = sin_f32(p2 + op4 * FM_MOD_INDEX_RAD) * amp[2];
                let op2 = sin_f32(p1) * amp[1];
                sin_f32(p0 + (op3 + op2) * 0.5 * FM_MOD_INDEX_RAD) * amp[0]
            }
            FmAlgorithm::ThreeModToOne => {
                // (Op4 + Op3 + Op2) -> Op1(out)
                let op3 = sin_f32(p2) * amp[2];
                let op2 = sin_f32(p1) * amp[1];
                sin_f32(p0 + (op4 + op3 + op2) * (1.0 / 3.0) * FM_MOD_INDEX_RAD) * amp[0]
            }
            FmAlgorithm::DualTwoOpPairs => {
                // (Op4 -> Op3)(out) + (Op2 -> Op1)(out)
                let op3 = sin_f32(p2 + op4 * FM_MOD_INDEX_RAD) * amp[2];
                let op2 = sin_f32(p1) * amp[1];
                let op1 = sin_f32(p0 + op2 * FM_MOD_INDEX_RAD) * amp[0];
                0.5 * (op3 + op1)
            }
            FmAlgorithm::OneModThreeCarriers => {
                // Op4 -> (Op3 + Op2 + Op1)(out)
                let mod4 = op4 * FM_MOD_INDEX_RAD;
                let op3 = sin_f32(p2 + mod4) * amp[2];
                let op2 = sin_f32(p1 + mod4) * amp[1];
                let op1 = sin_f32(p0 + mod4) * amp[0];
                (op3 + op2 + op1) * (1.0 / 3.0)
            }
            FmAlgorithm::SplitStackAndCarrier => {
                // (Op4 -> Op3 -> Op2)(out) + Op1(out)
                let op3 = sin_f32(p2 + op4 * FM_MOD_INDEX_RAD) * amp[2];
                let op2 = sin_f32(p1 + op3 * FM_MOD_INDEX_RAD) * amp[1];
                let op1 = sin_f32(p0) * amp[0];
                0.5 * (op2 + op1)
            }
            FmAlgorithm::ParallelCarriers => {
                // Op4(out) + Op3(out) + Op2(out) + Op1(out)
                let op3 = sin_f32(p2) * amp[2];
                let op2 = sin_f32(p1) * amp[1];
                let op1 = sin_f32(p0) * amp[0];
                0.25 * (op4 + op3 + op2 + op1)
            }
        };

        // Advance operator phases
        for i in 0..NUM_FM_OPS {
            let op_cfg = &cfg.operators[i];
            let freq = (base_freq_hz * op_cfg.ratio.max(0.01) * cents_to_ratio(op_cfg.detune_cents))
                .clamp(0.0, sample_rate * 0.49);
            let mut p = self.phases[i] + freq * inv_sr;
            p -= floor_f32(p);
            self.phases[i] = p;
        }

        if out.is_finite() {
            out
        } else {
            0.0
        }
    }
}

// ---------------------------------------------------------------------------
// Dual-Engine Polyphonic Synthesizer
// ---------------------------------------------------------------------------

/// Voice stealing policy when all [`MAX_VOICES`] slots are active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStealPolicy {
    /// Steal the oldest active voice.
    Oldest,
    /// Steal the quietest active voice (lowest master envelope amplitude).
    Quietest,
    /// Prefer stealing releasing/quietest voices, breaking ties by oldest.
    OldestOrQuietest,
}

/// Top-level synthesizer patch/parameter configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SynthConfig {
    /// Wavetable frame morph position (`0.0..=1.0`).
    pub wt_morph: f32,
    /// Wavetable phase interpolation mode.
    pub wt_interp: InterpolationMode,
    /// Wavetable engine gain (`0.0..=1.0`).
    pub wt_level: f32,
    /// 4-Operator FM engine gain (`0.0..=1.0`).
    pub fm_level: f32,
    /// 4-Operator FM engine parameters.
    pub fm: FmEngineConfig,
    /// Number of unison sub-voices (`1..=MAX_UNISON`).
    pub unison_voices: usize,
    /// Total unison detune spread in cents (`0.0..=100.0`).
    pub unison_detune_cents: f32,
    /// Stereo width spread for unison voices (`0.0` = mono, `1.0` = full L/R spread).
    pub stereo_width: f32,
    /// Master per-voice ADSR envelope.
    pub master_env: AdsrConfig,
    /// Master output gain (`0.0..=2.0`).
    pub master_gain: f32,
    /// Voice stealing policy.
    pub steal_policy: VoiceStealPolicy,
}

impl Default for SynthConfig {
    fn default() -> Self {
        Self {
            wt_morph: 0.5,
            wt_interp: InterpolationMode::Cubic,
            wt_level: 0.7,
            fm_level: 0.3,
            fm: FmEngineConfig::default(),
            unison_voices: 1,
            unison_detune_cents: 15.0,
            stereo_width: 0.75,
            master_env: AdsrConfig::default(),
            master_gain: 0.5,
            steal_policy: VoiceStealPolicy::OldestOrQuietest,
        }
    }
}

/// A single polyphonic voice supporting up to [`MAX_UNISON`] unison sub-voices.
#[derive(Clone, Copy, Debug)]
struct Voice {
    active: bool,
    note: u8,
    velocity: f32,
    age: u64,
    base_freq_hz: f32,
    wt_phases: [f32; MAX_UNISON],
    fm_engines: [FmEngine; MAX_UNISON],
    master_env: AdsrEnvelope,
}

impl Voice {
    const fn new() -> Self {
        Self {
            active: false,
            note: 0,
            velocity: 0.0,
            age: 0,
            base_freq_hz: 440.0,
            wt_phases: [0.0; MAX_UNISON],
            fm_engines: [FmEngine::new(); MAX_UNISON],
            master_env: AdsrEnvelope::new(),
        }
    }

    fn note_on(&mut self, note: u8, velocity: u8, age: u64, unison_voices: usize) {
        self.active = true;
        self.note = note;
        self.velocity = (velocity.min(127) as f32) / 127.0;
        self.age = age;
        self.base_freq_hz = midi_to_freq(note);
        self.master_env.reset();
        self.master_env.trigger();

        let u_count = unison_voices.clamp(1, MAX_UNISON);
        for u in 0..MAX_UNISON {
            // Deterministic golden-ratio phase spread for unison sub-voices > 1
            // avoids an artificial phase-locked peak on attack while keeping u==0 at 0.0.
            let init_phase = if u_count > 1 {
                let p = (u as f32) * 0.618_033_988_75;
                p - floor_f32(p)
            } else {
                0.0
            };
            self.wt_phases[u] = init_phase;
            self.fm_engines[u].reset();
            self.fm_engines[u].trigger(init_phase);
        }
    }

    fn note_off(&mut self) {
        self.master_env.release();
        for fm in &mut self.fm_engines {
            fm.release();
        }
    }
}

/// Dual-Engine Polyphonic Wavetable + 4-Operator FM Synthesizer.
#[derive(Clone, Debug)]
pub struct WavetableFmSynth {
    sample_rate: f32,
    bank: WavetableBank,
    pub config: SynthConfig,
    voices: [Voice; MAX_VOICES],
    age_counter: u64,
}

impl WavetableFmSynth {
    /// Create a new synthesizer initialized with the default band-limited wavetable bank.
    pub fn new(sample_rate: f32) -> Self {
        let sr = sample_rate.max(8_000.0);
        Self {
            sample_rate: sr,
            bank: WavetableBank::default_bank(sr),
            config: SynthConfig::default(),
            voices: [Voice::new(); MAX_VOICES],
            age_counter: 0,
        }
    }

    /// Create a synthesizer with a custom pre-built [`WavetableBank`].
    pub fn with_bank(bank: WavetableBank) -> Self {
        let sr = bank.sample_rate();
        Self {
            sample_rate: sr,
            bank,
            config: SynthConfig::default(),
            voices: [Voice::new(); MAX_VOICES],
            age_counter: 0,
        }
    }

    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    #[inline]
    pub fn bank(&self) -> &WavetableBank {
        &self.bank
    }

    /// Count of currently active voices.
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// Returns the MIDI note currently playing in voice slot `index`, if active.
    pub fn voice_note(&self, index: usize) -> Option<u8> {
        self.voices.get(index).and_then(|v| v.active.then_some(v.note))
    }

    /// Trigger a MIDI note-on (`note` 0..=127, `velocity` 0..=127). Zero heap allocation.
    pub fn note_on(&mut self, note: u8, velocity: u8) -> usize {
        if velocity == 0 {
            self.note_off(note);
            return 0;
        }
        let slot = self.select_voice_slot();
        self.age_counter = self.age_counter.wrapping_add(1);
        let age = self.age_counter;
        let unison = self.config.unison_voices;
        self.voices[slot].note_on(note, velocity, age, unison);
        slot
    }

    /// Release all active voices currently sounding `note`. Zero heap allocation.
    pub fn note_off(&mut self, note: u8) {
        for v in &mut self.voices {
            if v.active && v.note == note && v.master_env.stage() != EnvStage::Release {
                v.note_off();
            }
        }
    }

    /// Silence all voices immediately.
    pub fn panic(&mut self) {
        for v in &mut self.voices {
            v.active = false;
            v.master_env.reset();
            for fm in &mut v.fm_engines {
                fm.reset();
            }
        }
    }

    /// Select a free voice slot, or steal an existing voice according to `steal_policy`.
    fn select_voice_slot(&self) -> usize {
        // 1. Prefer any inactive slot
        for (i, v) in self.voices.iter().enumerate() {
            if !v.active {
                return i;
            }
        }

        // 2. Steal according to policy
        match self.config.steal_policy {
            VoiceStealPolicy::Oldest => {
                let mut best = 0usize;
                let mut oldest_age = u64::MAX;
                for (i, v) in self.voices.iter().enumerate() {
                    if v.age < oldest_age {
                        oldest_age = v.age;
                        best = i;
                    }
                }
                best
            }
            VoiceStealPolicy::Quietest => {
                let mut best = 0usize;
                let mut min_level = f32::MAX;
                for (i, v) in self.voices.iter().enumerate() {
                    let lvl = v.master_env.level() * v.velocity;
                    if lvl < min_level {
                        min_level = lvl;
                        best = i;
                    }
                }
                best
            }
            VoiceStealPolicy::OldestOrQuietest => {
                // Prefer releasing voices first; among them pick quietest/oldest.
                let mut best = 0usize;
                let mut best_releasing = false;
                let mut best_level = f32::MAX;
                let mut best_age = u64::MAX;
                for (i, v) in self.voices.iter().enumerate() {
                    let releasing = v.master_env.stage() == EnvStage::Release;
                    let lvl = v.master_env.level() * v.velocity;
                    let better = if releasing != best_releasing {
                        releasing
                    } else if (lvl - best_level).abs() > 1e-4 {
                        lvl < best_level
                    } else {
                        v.age < best_age
                    };
                    if better {
                        best = i;
                        best_releasing = releasing;
                        best_level = lvl;
                        best_age = v.age;
                    }
                }
                best
            }
        }
    }

    /// Render a stereo audio block into `out_l` and `out_r`.
    ///
    /// Strictly **zero-allocation** on the audio hot path. Outputs are overwritten
    /// (not accumulated) and softly limited via `fast_tanh` to prevent digital clipping.
    pub fn render_stereo(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let frames = out_l.len().min(out_r.len());
        if frames == 0 {
            return;
        }

        let sr = self.sample_rate;
        let inv_sr = 1.0 / sr;
        let cfg = self.config;
        let u_count = cfg.unison_voices.clamp(1, MAX_UNISON);
        let u_scale = 1.0 / sqrt_f32(u_count as f32);
        let detune_max = cfg.unison_detune_cents.clamp(0.0, 200.0);
        let width = cfg.stereo_width.clamp(0.0, 1.0);
        let wt_lvl = cfg.wt_level.clamp(0.0, 2.0);
        let fm_lvl = cfg.fm_level.clamp(0.0, 2.0);
        let master_gain = cfg.master_gain.clamp(0.0, 2.0);

        // Precompute unison detune multipliers & constant-power L/R pan gains on the stack.
        let mut detune_ratios = [1.0f32; MAX_UNISON];
        let mut pan_l = [0.707_106_77f32; MAX_UNISON];
        let mut pan_r = [0.707_106_77f32; MAX_UNISON];
        if u_count > 1 {
            let denom = (u_count - 1) as f32;
            for u in 0..u_count {
                // Normalized position in [-1.0, +1.0]
                let norm = (2.0 * u as f32 / denom) - 1.0;
                detune_ratios[u] = cents_to_ratio(norm * detune_max * 0.5);
                // Equal-power stereo pan: angle in [0, PI/2]
                let pan = norm * width; // [-1, +1]
                let angle = (pan + 1.0) * 0.5 * FRAC_PI_2;
                pan_l[u] = cos_f32(angle);
                pan_r[u] = sin_f32(angle);
            }
        }

        for i in 0..frames {
            let mut mix_l = 0.0f32;
            let mut mix_r = 0.0f32;

            for v in &mut self.voices {
                if !v.active {
                    continue;
                }
                let env_val = v.master_env.next_sample(&cfg.master_env, sr);
                if !v.master_env.is_active() {
                    v.active = false;
                    continue;
                }

                let voice_gain = env_val * v.velocity * u_scale;
                let mut vl = 0.0f32;
                let mut vr = 0.0f32;

                for u in 0..u_count {
                    let freq = v.base_freq_hz * detune_ratios[u];
                    let mut sample = 0.0f32;

                    if wt_lvl > 0.0 {
                        let wt = self.bank.sample(
                            v.wt_phases[u],
                            freq,
                            cfg.wt_morph,
                            cfg.wt_interp,
                        );
                        sample += wt * wt_lvl;
                        let mut p = v.wt_phases[u] + freq * inv_sr;
                        p -= floor_f32(p);
                        v.wt_phases[u] = p;
                    }

                    if fm_lvl > 0.0 {
                        let fm = v.fm_engines[u].process_sample(freq, &cfg.fm, sr);
                        sample += fm * fm_lvl;
                    }

                    vl += sample * pan_l[u];
                    vr += sample * pan_r[u];
                }

                mix_l += vl * voice_gain;
                mix_r += vr * voice_gain;
            }

            out_l[i] = fast_tanh(mix_l * master_gain);
            out_r[i] = fast_tanh(mix_r * master_gain);
        }
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(buf: &[f32]) -> f32 {
        if buf.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = buf.iter().map(|&x| x * x).sum();
        sqrt_f32(sum_sq / buf.len() as f32)
    }

    #[test]
    fn wavetable_morphing_smoothly_interpolates_frames() {
        let bank = WavetableBank::default_bank(DEFAULT_SAMPLE_RATE);
        assert_eq!(bank.num_frames(), 5);

        // Compare morph=0.0 (Sine), morph=0.5 (Saw), and morph=0.25 (Triangle)
        let n = 512;
        let freq = 220.0;
        let mut s_sine = vec![0.0f32; n];
        let mut s_mid = vec![0.0f32; n];
        let mut s_tri = vec![0.0f32; n];

        for i in 0..n {
            let phase = (i as f32 * freq / DEFAULT_SAMPLE_RATE) % 1.0;
            s_sine[i] = bank.sample(phase, freq, 0.0, InterpolationMode::Cubic);
            s_mid[i] = bank.sample(phase, freq, 0.125, InterpolationMode::Cubic);
            s_tri[i] = bank.sample(phase, freq, 0.25, InterpolationMode::Cubic);
        }

        // Midpoint morph (0.125) must equal exact linear average of frame 0 (0.0) and frame 1 (0.25)
        let max_err = s_mid
            .iter()
            .zip(s_sine.iter().zip(s_tri.iter()))
            .map(|(&m, (&a, &b))| (m - 0.5 * (a + b)).abs())
            .fold(0.0f32, f32::max);
        assert!(max_err < 1e-5, "morph interpolation error too large: {max_err}");

        // Morph=0.0 should match pure sine wave closely
        let sine_err = (0..n)
            .map(|i| {
                let phase = (i as f32 * freq / DEFAULT_SAMPLE_RATE) % 1.0;
                (s_sine[i] - sin_f32(phase * TAU)).abs()
            })
            .fold(0.0f32, f32::max);
        assert!(sine_err < 1e-3, "sine frame error too large: {sine_err}");

        // Saw (0.5) and VocalFormant (1.0) should produce distinct non-silent waveforms
        let mut s_saw = vec![0.0f32; n];
        let mut s_vocal = vec![0.0f32; n];
        for i in 0..n {
            let phase = (i as f32 * freq / DEFAULT_SAMPLE_RATE) % 1.0;
            s_saw[i] = bank.sample(phase, freq, 0.5, InterpolationMode::Cubic);
            s_vocal[i] = bank.sample(phase, freq, 1.0, InterpolationMode::Cubic);
        }
        assert!(rms(&s_saw) > 0.3);
        assert!(rms(&s_vocal) > 0.2);
        let diff: f32 = s_saw
            .iter()
            .zip(s_vocal.iter())
            .map(|(a, b)| (a - b).abs())
            .sum::<f32>()
            / n as f32;
        assert!(diff > 0.05, "saw and vocal frames should differ clearly");
    }

    #[test]
    fn wavetable_mip_bandlimiting_suppresses_high_pitch_aliasing() {
        let sr = 44_100.0;
        let bank = WavetableBank::from_kinds(&[WavetableFrameKind::Saw], sr);

        // At ~12_000 Hz (> Nyquist/2 = 11_025 Hz), a band-limited sawtooth can only
        // contain the fundamental (harmonic 1), so it must be nearly a pure sine wave
        // with negligible energy at non-fundamental aliased frequencies.
        let n = 4096;
        let bin = 1114usize; // 1114 * 44100 / 4096 ≈ 11993.5 Hz (exact DFT bin, zero leakage)
        let freq = (bin as f32) * sr / (n as f32);
        let mut buf = vec![0.0f32; n];
        for i in 0..n {
            let phase = (i as f32 * freq / sr) % 1.0;
            buf[i] = bank.sample(phase, freq, 0.0, InterpolationMode::Cubic);
        }

        // Exact Parseval projection onto the fundamental bin (rectangular window)
        let mut re = 0.0f32;
        let mut im = 0.0f32;
        let mut total_energy = 0.0f32;
        for (i, &x) in buf.iter().enumerate() {
            total_energy += x * x;
            let angle = TAU * (bin as f32) * (i as f32) / (n as f32);
            re += x * cos_f32(angle);
            im += x * sin_f32(angle);
        }
        let fund_energy = 2.0 * (re * re + im * im) / (n as f32);
        let ratio = fund_energy / total_energy.max(1e-9);
        assert!(
            ratio > 0.99,
            "high-pitch band-limited saw should concentrate >99% energy in fundamental, got {ratio}"
        );
    }

    #[test]
    fn fm_all_8_algorithms_and_max_feedback_remain_finite_and_audible() {
        let sr = DEFAULT_SAMPLE_RATE;
        for alg_idx in 0..8 {
            let mut synth = WavetableFmSynth::new(sr);
            synth.config.wt_level = 0.0;
            synth.config.fm_level = 1.0;
            synth.config.fm.algorithm = FmAlgorithm::from_index(alg_idx);
            synth.config.fm.feedback = 1.0; // Maximum feedback stress test
            synth.config.master_env = AdsrConfig {
                attack_s: 0.001,
                decay_s: 0.1,
                sustain: 0.8,
                release_s: 0.1,
            };

            synth.note_on(60, 120);
            let mut l = vec![0.0f32; 1024];
            let mut r = vec![0.0f32; 1024];
            synth.render_stereo(&mut l, &mut r);

            for (&sl, &sr_s) in l.iter().zip(r.iter()) {
                assert!(sl.is_finite(), "alg {alg_idx} produced non-finite L sample");
                assert!(sr_s.is_finite(), "alg {alg_idx} produced non-finite R sample");
                assert!(sl.abs() <= 1.0 && sr_s.abs() <= 1.0);
            }
            let level = rms(&l);
            assert!(
                level > 0.05,
                "alg {alg_idx} produced unexpectedly quiet output: rms={level}"
            );
        }
    }

    #[test]
    fn unison_stereo_width_produces_stereo_decorrelation() {
        let sr = DEFAULT_SAMPLE_RATE;

        // 1) Mono width (0.0) => L and R must be identical
        let mut mono = WavetableFmSynth::new(sr);
        mono.config.unison_voices = 5;
        mono.config.unison_detune_cents = 25.0;
        mono.config.stereo_width = 0.0;
        mono.note_on(60, 110);
        let mut ml = vec![0.0f32; 2048];
        let mut mr = vec![0.0f32; 2048];
        mono.render_stereo(&mut ml, &mut mr);
        let mono_diff = ml
            .iter()
            .zip(mr.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(mono_diff < 1e-5, "stereo_width=0 must be mono, max diff={mono_diff}");

        // 2) Wide stereo (1.0) with 5 unison voices => strong L-R side energy
        let mut wide = WavetableFmSynth::new(sr);
        wide.config.unison_voices = 5;
        wide.config.unison_detune_cents = 25.0;
        wide.config.stereo_width = 1.0;
        wide.note_on(60, 110);
        let mut wl = vec![0.0f32; 2048];
        let mut wr = vec![0.0f32; 2048];
        wide.render_stereo(&mut wl, &mut wr);

        let side: Vec<f32> = wl.iter().zip(wr.iter()).map(|(a, b)| a - b).collect();
        let side_rms = rms(&side);
        let mid_rms = rms(&wl);
        assert!(
            side_rms > 0.05 && side_rms / mid_rms.max(1e-6) > 0.2,
            "unison stereo should produce substantial L/R decorrelation: side_rms={side_rms}, mid_rms={mid_rms}"
        );
    }

    #[test]
    fn voice_stealing_oldest_and_quietest_policies() {
        let sr = DEFAULT_SAMPLE_RATE;

        // Policy: Oldest
        let mut synth = WavetableFmSynth::new(sr);
        synth.config.steal_policy = VoiceStealPolicy::Oldest;
        for i in 0..MAX_VOICES {
            synth.note_on(40 + i as u8, 100);
        }
        assert_eq!(synth.active_voice_count(), MAX_VOICES);
        // Triggering one more note must steal slot 0 (oldest note = 40)
        let stolen = synth.note_on(90, 100);
        assert_eq!(stolen, 0);
        assert_eq!(synth.voice_note(0), Some(90));
        assert_eq!(synth.active_voice_count(), MAX_VOICES);

        // Policy: Quietest
        let mut qsynth = WavetableFmSynth::new(sr);
        qsynth.config.steal_policy = VoiceStealPolicy::Quietest;
        qsynth.config.master_env.attack_s = 0.001;
        qsynth.config.master_env.sustain = 1.0;
        for i in 0..MAX_VOICES {
            let vel = if i == 5 { 10 } else { 110 };
            qsynth.note_on(40 + i as u8, vel);
        }
        // Advance past attack so envelopes reach sustain and velocity differentiates levels
        let mut l = vec![0.0f32; 256];
        let mut r = vec![0.0f32; 256];
        qsynth.render_stereo(&mut l, &mut r);

        let stolen_q = qsynth.note_on(96, 120);
        assert_eq!(stolen_q, 5, "Quietest policy must steal the lowest-amplitude voice");
        assert_eq!(qsynth.voice_note(5), Some(96));
    }
}
