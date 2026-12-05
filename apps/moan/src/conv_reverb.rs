// SPDX-License-Identifier: GPL-3.0-only
//! Stereo Partitioned Convolution Reverb (`#![no_std]` + `alloc`, zero-alloc on audio process).
//!
//! Features:
//! - Synthetic algorithmic stereo impulse response generator
//!   ([`IrPreset::{ConcertHall, StudioPlate, SmallRoom, Cathedral}`]) with
//!   configurable RT60 decay, pre-delay (ms), high-frequency damping, and stereo width.
//! - Zero-latency hybrid partitioned convolution ([`ConvReverb`]): direct time-domain
//!   FIR for partition 0 (`256` samples) + uniform overlap-add Frequency-Domain Delay
//!   Line (FDL) using `512`-point Radix-2 FFT ([`crate::spectral_fft`]) for all
//!   remaining partitions.
//! - Zero-alloc [`ConvReverb::process_block`] supporting arbitrary block sizes and
//!   smooth linear wet/dry mixing.

use alloc::vec;
use alloc::vec::Vec;

use crate::spectral_fft::{exp_f64, fft_radix2, ifft_radix2, sqrt_f64, Complex};

/// Partition block length in samples (time-domain partition 0 & FFT hop size).
pub const PARTITION_SIZE: usize = 256;

/// FFT length for uniform partitioned overlap-add convolution (`2 * PARTITION_SIZE`).
pub const CONV_FFT_SIZE: usize = PARTITION_SIZE * 2;

/// Maximum generated impulse response duration in seconds (bounds memory on extreme RT60).
pub const MAX_IR_SECS: f32 = 6.0;

/// Minimum supported RT60 decay time in seconds.
pub const MIN_RT60_SECS: f32 = 0.1;

/// Maximum supported RT60 decay time in seconds.
pub const MAX_RT60_SECS: f32 = 10.0;

/// Maximum supported pre-delay in milliseconds.
pub const MAX_PRE_DELAY_MS: f32 = 250.0;

/// Acoustic space preset for synthetic impulse response generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrPreset {
    /// Lush orchestral hall with moderate pre-delay and balanced early reflections.
    ConcertHall,
    /// Bright, dense vintage EMT-style studio plate reverb.
    StudioPlate,
    /// Tight, intimate tracking room with short RT60 and close early reflections.
    SmallRoom,
    /// Vast stone cathedral with long RT60, deep pre-delay, and warm HF rolloff.
    Cathedral,
}

impl IrPreset {
    /// Return calibrated default [`IrConfig`] parameters for this preset at `sample_rate` Hz.
    pub fn default_config(self, sample_rate: f32) -> IrConfig {
        let sr = sample_rate.max(8_000.0);
        match self {
            IrPreset::SmallRoom => IrConfig {
                preset: self,
                sample_rate: sr,
                rt60_secs: 0.45,
                pre_delay_ms: 6.0,
                hf_damping: 0.55,
                stereo_width: 0.75,
            },
            IrPreset::StudioPlate => IrConfig {
                preset: self,
                sample_rate: sr,
                rt60_secs: 1.4,
                pre_delay_ms: 12.0,
                hf_damping: 0.35,
                stereo_width: 0.90,
            },
            IrPreset::ConcertHall => IrConfig {
                preset: self,
                sample_rate: sr,
                rt60_secs: 2.1,
                pre_delay_ms: 24.0,
                hf_damping: 0.45,
                stereo_width: 1.0,
            },
            IrPreset::Cathedral => IrConfig {
                preset: self,
                sample_rate: sr,
                rt60_secs: 4.2,
                pre_delay_ms: 40.0,
                hf_damping: 0.65,
                stereo_width: 1.0,
            },
        }
    }

    fn early_reflections(self) -> &'static [(f32, f32, f32)] {
        // (delay_ms_after_predelay, left_gain, right_gain)
        match self {
            IrPreset::SmallRoom => &[
                (2.1, 0.75, 0.55),
                (4.7, 0.50, 0.72),
                (8.3, 0.58, 0.44),
                (12.6, 0.38, 0.52),
                (17.9, 0.32, 0.28),
                (23.4, 0.22, 0.26),
            ],
            IrPreset::StudioPlate => &[
                (1.5, 0.65, 0.62),
                (3.8, 0.58, 0.64),
                (7.1, 0.52, 0.49),
                (11.4, 0.44, 0.48),
                (16.8, 0.38, 0.35),
                (22.5, 0.30, 0.33),
            ],
            IrPreset::ConcertHall => &[
                (4.5, 0.70, 0.52),
                (11.2, 0.48, 0.68),
                (19.7, 0.56, 0.42),
                (28.4, 0.40, 0.54),
                (41.0, 0.34, 0.30),
                (56.3, 0.26, 0.29),
            ],
            IrPreset::Cathedral => &[
                (7.8, 0.68, 0.48),
                (18.5, 0.46, 0.66),
                (33.2, 0.52, 0.40),
                (51.7, 0.38, 0.49),
                (74.4, 0.30, 0.28),
                (98.6, 0.24, 0.26),
            ],
        }
    }

    fn prng_seeds(self) -> (u64, u64) {
        match self {
            IrPreset::SmallRoom => (0x9e37_79b9_7f4a_7c15, 0xbf58_476d_1ce4_e5b9),
            IrPreset::StudioPlate => (0x94d0_49bb_1331_11eb, 0xd6e8_feb8_6659_fd93),
            IrPreset::ConcertHall => (0x517c_c1b7_2722_0a95, 0x2545_f491_4f6c_dd1d),
            IrPreset::Cathedral => (0xa076_1d64_78bd_642f, 0xe703_7ed1_a0b4_28db),
        }
    }

    fn diffuse_onset_ms(self) -> f32 {
        match self {
            IrPreset::SmallRoom => 6.0,
            IrPreset::StudioPlate => 3.5,
            IrPreset::ConcertHall => 14.0,
            IrPreset::Cathedral => 24.0,
        }
    }
}

/// Configuration for synthetic stereo impulse response generation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IrConfig {
    pub preset: IrPreset,
    pub sample_rate: f32,
    pub rt60_secs: f32,
    pub pre_delay_ms: f32,
    /// High-frequency damping factor in `0.0..=1.0` (`0.0` = bright, `1.0` = dark).
    pub hf_damping: f32,
    /// Stereo width in `0.0..=2.0` (`0.0` = mono, `1.0` = natural stereo).
    pub stereo_width: f32,
}

impl IrConfig {
    /// Clamp all configuration parameters into safe DSP bounds.
    pub fn sanitized(self) -> Self {
        Self {
            preset: self.preset,
            sample_rate: self.sample_rate.clamp(8_000.0, 192_000.0),
            rt60_secs: self.rt60_secs.clamp(MIN_RT60_SECS, MAX_RT60_SECS),
            pre_delay_ms: self.pre_delay_ms.clamp(0.0, MAX_PRE_DELAY_MS),
            hf_damping: self.hf_damping.clamp(0.0, 1.0),
            stereo_width: self.stereo_width.clamp(0.0, 2.0),
        }
    }

    /// Pre-delay in samples for this configuration.
    pub fn pre_delay_samples(&self) -> usize {
        let cfg = self.sanitized();
        ((cfg.pre_delay_ms as f64) * 0.001 * (cfg.sample_rate as f64) + 0.5) as usize
    }
}

/// Deterministic xorshift64 PRNG returning uniform white noise in `[-1.0, 1.0]`.
#[inline]
fn next_noise(state: &mut u64) -> f64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    // Map upper 53 bits to [-1.0, 1.0]
    let u = ((x >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
    u * 2.0 - 1.0
}

/// Generate a normalized stereo synthetic impulse response `(ir_left, ir_right)`
/// according to `config`.
///
/// Samples `0..config.pre_delay_samples()` are guaranteed to be strictly `0.0`.
pub fn generate_synthetic_ir(config: IrConfig) -> (Vec<f32>, Vec<f32>) {
    let cfg = config.sanitized();
    let sr = cfg.sample_rate as f64;
    let pre_delay = cfg.pre_delay_samples();
    let max_tail = ((MAX_IR_SECS as f64) * sr) as usize;
    let tail_len = (((cfg.rt60_secs as f64) * 1.1 * sr) as usize).clamp(PARTITION_SIZE, max_tail);
    let total_len = pre_delay + tail_len;

    let mut ir_l = vec![0.0f32; total_len];
    let mut ir_r = vec![0.0f32; total_len];

    // 1. Late diffuse exponential decay tail (starts at `pre_delay`)
    // ln(1000) = 6.907755278982137 -> -60 dB at t = rt60_secs
    const LN_1000: f64 = 6.907_755_278_982_137;
    let rt60 = cfg.rt60_secs as f64;
    let decay_rate = LN_1000 / rt60;
    let onset_samples = ((cfg.preset.diffuse_onset_ms() as f64) * 0.001 * sr).max(1.0);
    let damp = cfg.hf_damping as f64;

    let (mut seed_l, mut seed_r) = cfg.preset.prng_seeds();
    let mut lp_l = 0.0f64;
    let mut lp_r = 0.0f64;

    for i in 0..tail_len {
        let t = (i as f64) / sr;
        let env = exp_f64(-decay_rate * t);
        let onset = if (i as f64) < onset_samples {
            (i as f64) / onset_samples
        } else {
            1.0
        };

        // Progressive one-pole lowpass damping (higher hf_damping -> darker tail)
        let progress = (t / rt60).min(1.0);
        let alpha = (damp * (0.76 + 0.18 * progress)).min(0.95);
        let one_minus_a = 1.0 - alpha;

        let nl = next_noise(&mut seed_l);
        let nr = next_noise(&mut seed_r);

        lp_l = one_minus_a * nl + alpha * lp_l;
        lp_r = one_minus_a * nr + alpha * lp_r;

        let idx = pre_delay + i;
        ir_l[idx] = (lp_l * env * onset) as f32;
        ir_r[idx] = (lp_r * env * onset) as f32;
    }

    // 2. Preset-specific early reflections (anchored at `pre_delay`)
    for &(delay_ms, gl, gr) in cfg.preset.early_reflections() {
        let tap_offset = ((delay_ms as f64) * 0.001 * sr + 0.5) as usize;
        let idx = pre_delay + tap_offset;
        if idx < total_len {
            // Early reflections slightly attenuated by HF damping
            let scale = (1.0 - 0.35 * damp) as f32;
            ir_l[idx] += gl * scale;
            ir_r[idx] += gr * scale;
        }
    }

    // 3. Mid/Side stereo width shaping
    let width = cfg.stereo_width;
    for i in pre_delay..total_len {
        let mid = 0.5 * (ir_l[i] + ir_r[i]);
        let side = 0.5 * (ir_l[i] - ir_r[i]);
        ir_l[i] = mid + width * side;
        ir_r[i] = mid - width * side;
    }

    // 4. L2 / RMS energy normalization so wet output maintains consistent headroom
    let mut energy = 0.0f64;
    for i in pre_delay..total_len {
        let l = ir_l[i] as f64;
        let r = ir_r[i] as f64;
        energy += 0.5 * (l * l + r * r);
    }
    let norm = sqrt_f64(energy);
    if norm > 1e-9 {
        let inv_norm = (1.0 / norm) as f32;
        for i in pre_delay..total_len {
            ir_l[i] *= inv_norm;
            ir_r[i] *= inv_norm;
        }
    }

    (ir_l, ir_r)
}

// ---------------------------------------------------------------------------
// Zero-Latency Hybrid Partitioned Mono Convolver
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ChannelConvolver {
    /// Partition 0 time-domain FIR coefficients (`ir[0..PARTITION_SIZE]`).
    direct_ir: [f32; PARTITION_SIZE],
    /// Optimization flag: skip direct FIR when `pre_delay >= PARTITION_SIZE`.
    direct_active: bool,
    /// Circular input history for partition 0 FIR.
    direct_history: [f32; PARTITION_SIZE],
    direct_pos: usize,

    /// Pre-transformed FFT spectra of IR partitions `1..=P` (each length `CONV_FFT_SIZE`).
    ir_partitions: Vec<Vec<Complex>>,
    /// Frequency-Domain Delay Line (FDL) ring buffer of recent input block FFTs.
    fdl: Vec<Vec<Complex>>,
    fdl_head: usize,

    /// Current input block accumulator (`0..PARTITION_SIZE`).
    input_block: [f32; PARTITION_SIZE],
    block_pos: usize,

    /// Precomputed output for the current block from partitions `1..=P`.
    fft_out_buf: [f32; PARTITION_SIZE],
    /// Overlap-add tail saved for the next block.
    overlap_tail: [f32; PARTITION_SIZE],

    /// Zero-alloc scratch buffers for FFT / FDL accumulation / IFFT.
    fft_scratch: Vec<Complex>,
    accum_scratch: Vec<Complex>,
}

impl ChannelConvolver {
    fn from_ir(ir: &[f32]) -> Self {
        let mut direct_ir = [0.0f32; PARTITION_SIZE];
        let direct_len = ir.len().min(PARTITION_SIZE);
        let mut direct_active = false;
        for i in 0..direct_len {
            let v = ir[i];
            direct_ir[i] = v;
            if v.abs() > 1e-12 {
                direct_active = true;
            }
        }

        let mut ir_partitions = Vec::new();
        if ir.len() > PARTITION_SIZE {
            let remaining = &ir[PARTITION_SIZE..];
            for chunk in remaining.chunks(PARTITION_SIZE) {
                let mut spec = vec![Complex::zero(); CONV_FFT_SIZE];
                for (i, &s) in chunk.iter().enumerate() {
                    spec[i] = Complex::new(s, 0.0);
                }
                let _ = fft_radix2(&mut spec);
                ir_partitions.push(spec);
            }
        }

        let num_parts = ir_partitions.len();
        let fdl = vec![vec![Complex::zero(); CONV_FFT_SIZE]; num_parts];

        Self {
            direct_ir,
            direct_active,
            direct_history: [0.0; PARTITION_SIZE],
            direct_pos: 0,
            ir_partitions,
            fdl,
            fdl_head: 0,
            input_block: [0.0; PARTITION_SIZE],
            block_pos: 0,
            fft_out_buf: [0.0; PARTITION_SIZE],
            overlap_tail: [0.0; PARTITION_SIZE],
            fft_scratch: vec![Complex::zero(); CONV_FFT_SIZE],
            accum_scratch: vec![Complex::zero(); CONV_FFT_SIZE],
        }
    }

    fn reset(&mut self) {
        self.direct_history = [0.0; PARTITION_SIZE];
        self.direct_pos = 0;
        for slot in &mut self.fdl {
            slot.fill(Complex::zero());
        }
        self.fdl_head = 0;
        self.input_block = [0.0; PARTITION_SIZE];
        self.block_pos = 0;
        self.fft_out_buf = [0.0; PARTITION_SIZE];
        self.overlap_tail = [0.0; PARTITION_SIZE];
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        // 1. Partition 0 direct time-domain FIR (zero latency)
        self.direct_history[self.direct_pos] = x;
        let y_direct = if self.direct_active {
            let mut acc = 0.0f32;
            let mut idx = self.direct_pos;
            for &h in &self.direct_ir {
                acc += h * self.direct_history[idx];
                idx = if idx == 0 {
                    PARTITION_SIZE - 1
                } else {
                    idx - 1
                };
            }
            acc
        } else {
            0.0
        };
        self.direct_pos = (self.direct_pos + 1) % PARTITION_SIZE;

        // 2. Read precomputed FFT partition output for this sample
        let y_fft = self.fft_out_buf[self.block_pos];
        self.input_block[self.block_pos] = x;
        self.block_pos += 1;

        // 3. When a full partition block is collected, advance FDL & overlap-add
        if self.block_pos == PARTITION_SIZE {
            self.block_pos = 0;
            if !self.ir_partitions.is_empty() {
                self.advance_fdl_block();
            }
        }

        y_direct + y_fft
    }

    fn advance_fdl_block(&mut self) {
        let num_parts = self.ir_partitions.len();

        // Zero-pad input block to CONV_FFT_SIZE and compute forward FFT
        for i in 0..PARTITION_SIZE {
            self.fft_scratch[i] = Complex::new(self.input_block[i], 0.0);
        }
        for slot in &mut self.fft_scratch[PARTITION_SIZE..CONV_FFT_SIZE] {
            *slot = Complex::zero();
        }
        let _ = fft_radix2(&mut self.fft_scratch);

        // Store latest input spectrum in FDL ring buffer
        self.fdl[self.fdl_head].copy_from_slice(&self.fft_scratch);

        // Frequency-domain multiply-accumulate across all partitions
        self.accum_scratch.fill(Complex::zero());
        for p in 0..num_parts {
            let fdl_idx = (self.fdl_head + num_parts - p) % num_parts;
            let x_spec = &self.fdl[fdl_idx];
            let h_spec = &self.ir_partitions[p];
            for k in 0..CONV_FFT_SIZE {
                let a = x_spec[k];
                let b = h_spec[k];
                self.accum_scratch[k].re += a.re * b.re - a.im * b.im;
                self.accum_scratch[k].im += a.re * b.im + a.im * b.re;
            }
        }

        let _ = ifft_radix2(&mut self.accum_scratch);

        // Overlap-add into next block's output buffer and save tail
        for i in 0..PARTITION_SIZE {
            self.fft_out_buf[i] = self.accum_scratch[i].re + self.overlap_tail[i];
            self.overlap_tail[i] = self.accum_scratch[PARTITION_SIZE + i].re;
        }

        self.fdl_head = (self.fdl_head + 1) % num_parts;
    }
}

// ---------------------------------------------------------------------------
// Stereo Partitioned Convolution Reverb
// ---------------------------------------------------------------------------

/// Stereo zero-latency partitioned convolution reverb (`#![no_std]`, zero-alloc on process).
#[derive(Clone, Debug)]
pub struct ConvReverb {
    config: IrConfig,
    wet_dry: f32,
    ir_len: usize,
    pre_delay_samples: usize,
    left: ChannelConvolver,
    right: ChannelConvolver,
}

impl ConvReverb {
    /// Construct a [`ConvReverb`] from an [`IrConfig`] and wet/dry mix (`0.0..=1.0`).
    pub fn new(config: IrConfig, wet_dry: f32) -> Self {
        let cfg = config.sanitized();
        let pre_delay_samples = cfg.pre_delay_samples();
        let (ir_l, ir_r) = generate_synthetic_ir(cfg);
        let ir_len = ir_l.len();
        Self {
            config: cfg,
            wet_dry: wet_dry.clamp(0.0, 1.0),
            ir_len,
            pre_delay_samples,
            left: ChannelConvolver::from_ir(&ir_l),
            right: ChannelConvolver::from_ir(&ir_r),
        }
    }

    /// Construct a [`ConvReverb`] using a preset's default parameters at `sample_rate` Hz.
    pub fn from_preset(preset: IrPreset, sample_rate: f32, wet_dry: f32) -> Self {
        Self::new(preset.default_config(sample_rate), wet_dry)
    }

    /// Construct a [`ConvReverb`] from custom stereo impulse response slices.
    pub fn from_custom_ir(ir_l: &[f32], ir_r: &[f32], sample_rate: f32, wet_dry: f32) -> Self {
        let ir_len = ir_l.len().max(ir_r.len());
        let mut config = IrPreset::SmallRoom.default_config(sample_rate);
        config.pre_delay_ms = 0.0;
        Self {
            config: config.sanitized(),
            wet_dry: wet_dry.clamp(0.0, 1.0),
            ir_len,
            pre_delay_samples: 0,
            left: ChannelConvolver::from_ir(ir_l),
            right: ChannelConvolver::from_ir(ir_r),
        }
    }

    /// Update wet/dry mix (`0.0` = 100% dry, `1.0` = 100% wet) without allocating.
    #[inline]
    pub fn set_wet_dry(&mut self, wet_dry: f32) {
        self.wet_dry = wet_dry.clamp(0.0, 1.0);
    }

    #[inline]
    pub fn wet_dry(&self) -> f32 {
        self.wet_dry
    }

    pub fn config(&self) -> IrConfig {
        self.config
    }

    pub fn ir_len(&self) -> usize {
        self.ir_len
    }

    pub fn pre_delay_samples(&self) -> usize {
        self.pre_delay_samples
    }

    /// Clear all internal delay lines and FDL history without reallocating.
    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    /// Process a stereo audio block in-place with zero heap allocations.
    pub fn process_block(&mut self, l: &mut [f32], r: &mut [f32]) {
        let len = l.len().min(r.len());
        let wet = self.wet_dry;
        let dry = 1.0 - wet;

        for i in 0..len {
            let dry_l = l[i];
            let dry_r = r[i];
            let wet_l = self.left.process_sample(dry_l);
            let wet_r = self.right.process_sample(dry_r);
            l[i] = dry * dry_l + wet * wet_l;
            r[i] = dry * dry_r + wet * wet_r;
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
    fn partitioned_convolution_matches_exact_time_domain_ir() {
        // Multi-partition custom IR spanning 3 partitions (700 samples)
        let ir_len = 700usize;
        let mut ir_l = vec![0.0f32; ir_len];
        let mut ir_r = vec![0.0f32; ir_len];
        ir_l[0] = 0.5;
        ir_l[100] = -0.25;
        ir_l[256] = 0.4;
        ir_l[511] = -0.3;
        ir_l[699] = 0.2;

        ir_r[12] = 0.6;
        ir_r[255] = 0.35;
        ir_r[300] = -0.45;
        ir_r[600] = 0.25;

        let mut reverb = ConvReverb::from_custom_ir(&ir_l, &ir_r, 48_000.0, 1.0);

        // Process in awkward non-power-of-2 chunks (73 samples) to verify block-size independence
        let total = 1024usize;
        let mut out_l = vec![0.0f32; total];
        let mut out_r = vec![0.0f32; total];
        out_l[0] = 1.0;
        out_r[0] = 1.0;

        let mut pos = 0usize;
        while pos < total {
            let end = (pos + 73).min(total);
            reverb.process_block(&mut out_l[pos..end], &mut out_r[pos..end]);
            pos = end;
        }

        let mut max_err = 0.0f32;
        for i in 0..total {
            let exp_l = if i < ir_len { ir_l[i] } else { 0.0 };
            let exp_r = if i < ir_len { ir_r[i] } else { 0.0 };
            max_err = max_err
                .max((out_l[i] - exp_l).abs())
                .max((out_r[i] - exp_r).abs());
        }
        assert!(
            max_err < 1e-5,
            "partitioned convolution deviated from exact IR by {max_err}"
        );
    }

    #[test]
    fn conv_reverb_impulse_decay_pre_delay_and_wet_dry_stability() {
        let sr = 48_000.0f32;
        let cfg = IrConfig {
            preset: IrPreset::ConcertHall,
            sample_rate: sr,
            rt60_secs: 0.6,
            pre_delay_ms: 20.0, // 960 samples at 48 kHz
            hf_damping: 0.5,
            stereo_width: 1.0,
        };
        let pre_delay = cfg.pre_delay_samples();
        assert_eq!(pre_delay, 960);

        // 1. 100% Wet impulse response check: exact pre-delay silence + decaying tail
        let mut reverb = ConvReverb::new(cfg, 1.0);
        let total = 32_768usize;
        let mut l = vec![0.0f32; total];
        let mut r = vec![0.0f32; total];
        l[0] = 1.0;
        r[0] = 1.0;

        for (cl, cr) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            reverb.process_block(cl, cr);
        }

        // Strict silence during pre-delay window
        let pre_peak = l[..pre_delay]
            .iter()
            .chain(r[..pre_delay].iter())
            .fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(
            pre_peak < 1e-6,
            "expected silence during pre-delay, got peak {pre_peak}"
        );

        // Finite & bounded across entire render
        assert!(l.iter().all(|x| x.is_finite() && x.abs() < 4.0));
        assert!(r.iter().all(|x| x.is_finite() && x.abs() < 4.0));

        // Early tail energy must be significantly higher than late tail energy (decay)
        let early_rms = {
            let s = &l[pre_delay..pre_delay + 4096];
            sqrt_f64(s.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / (s.len() as f64))
                as f32
        };
        let late_rms = {
            let s = &l[total - 4096..total];
            sqrt_f64(s.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / (s.len() as f64))
                as f32
        };
        assert!(
            early_rms > 1e-3 && late_rms < early_rms * 0.15,
            "reverb tail did not decay as expected: early_rms={early_rms}, late_rms={late_rms}"
        );

        // Stereo width = 1.0 should produce decorrelated L/R channels
        let diff_energy: f32 = l[pre_delay..pre_delay + 4096]
            .iter()
            .zip(r[pre_delay..pre_delay + 4096].iter())
            .map(|(a, b)| (a - b) * (a - b))
            .sum();
        assert!(diff_energy > 1e-4, "stereo reverb channels should be decorrelated");

        // 2. 0% Wet (100% Dry) must pass signal through bit-identically
        reverb.reset();
        reverb.set_wet_dry(0.0);
        let mut dry_l = vec![0.0f32; 512];
        let mut dry_r = vec![0.0f32; 512];
        dry_l[0] = 0.75;
        dry_r[0] = -0.5;
        reverb.process_block(&mut dry_l, &mut dry_r);
        assert_eq!(dry_l[0], 0.75);
        assert_eq!(dry_r[0], -0.5);
        assert!(dry_l[1..].iter().all(|&x| x == 0.0));
        assert!(dry_r[1..].iter().all(|&x| x == 0.0));
    }

    #[test]
    fn all_ir_presets_and_mono_stereo_width_work() {
        let sr = 44_100.0f32;
        for &preset in &[
            IrPreset::SmallRoom,
            IrPreset::StudioPlate,
            IrPreset::ConcertHall,
            IrPreset::Cathedral,
        ] {
            let mut rev = ConvReverb::from_preset(preset, sr, 0.5);
            assert!(rev.ir_len() >= PARTITION_SIZE);
            let mut l = vec![0.0f32; 512];
            let mut r = vec![0.0f32; 512];
            l[0] = 1.0;
            r[0] = 1.0;
            rev.process_block(&mut l, &mut r);
            assert!(l.iter().all(|x| x.is_finite()));
            assert!(r.iter().all(|x| x.is_finite()));
        }

        // stereo_width == 0.0 must yield identical L and R impulse responses
        let mut mono_cfg = IrPreset::SmallRoom.default_config(sr);
        mono_cfg.stereo_width = 0.0;
        let (ir_l, ir_r) = generate_synthetic_ir(mono_cfg);
        let max_diff = ir_l
            .iter()
            .zip(ir_r.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(max_diff < 1e-6, "mono width IRs differed by {max_diff}");
    }
}
