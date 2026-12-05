// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` zero-allocation-on-render 128-sample WebAudio DSP graph.
//!
//! All audio processing operates strictly in-place on fixed-size 128-frame
//! [`RenderQuantum`] buffers with inline filter/compressor state and zero heap
//! allocations during [`DspChain::process`] or any node's `process` call:
//!
//! - [`GainNode`]: zipper-free per-sample linear parameter ramping.
//! - [`StereoPannerNode`]: equal-power stereo and mono panning (`cos`/`sin` law).
//! - [`BiquadNode`]: Transposed Direct Form II RBJ biquad (`Lowpass`, `Highpass`,
//!   `Bandpass`).
//! - [`DynamicsCompressorNode`]: feed-forward soft-knee dynamics compressor with
//!   attack/release envelope follower.
//! - [`DspChain`]: fixed-capacity inline DSP node chain suitable for hard-real-time
//!   audio callbacks with zero allocations.

use core::f32::consts::{FRAC_PI_2, PI};

/// Standard Web Audio render quantum size (128 sample frames).
pub const RENDER_QUANTUM_FRAMES: usize = crate::QUANTUM;

/// Fixed-size 128-frame stereo render quantum (`f32` samples, nominal `[-1.0, 1.0]`).
///
/// Lives entirely on the stack or in pre-allocated static buffers — never allocates
/// on the heap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderQuantum {
    pub left: [f32; RENDER_QUANTUM_FRAMES],
    pub right: [f32; RENDER_QUANTUM_FRAMES],
    pub silent: bool,
}

impl Default for RenderQuantum {
    fn default() -> Self {
        Self::silence()
    }
}

impl RenderQuantum {
    /// Creates a silent (all-zero) 128-frame stereo quantum.
    #[inline]
    pub const fn silence() -> Self {
        Self {
            left: [0.0; RENDER_QUANTUM_FRAMES],
            right: [0.0; RENDER_QUANTUM_FRAMES],
            silent: true,
        }
    }

    /// Creates a stereo quantum by duplicating a 128-frame mono buffer to L and R.
    #[inline]
    pub const fn from_mono(samples: [f32; RENDER_QUANTUM_FRAMES]) -> Self {
        Self {
            left: samples,
            right: samples,
            silent: false,
        }
    }

    /// Creates a stereo quantum from explicit left and right 128-frame buffers.
    #[inline]
    pub const fn from_stereo(
        left: [f32; RENDER_QUANTUM_FRAMES],
        right: [f32; RENDER_QUANTUM_FRAMES],
    ) -> Self {
        Self {
            left,
            right,
            silent: false,
        }
    }

    /// Zeroes both channels and marks the quantum silent.
    #[inline]
    pub fn clear(&mut self) {
        self.left = [0.0; RENDER_QUANTUM_FRAMES];
        self.right = [0.0; RENDER_QUANTUM_FRAMES];
        self.silent = true;
    }

    /// Mixes (adds) `other` into `self` in-place.
    #[inline]
    pub fn mix_from(&mut self, other: &RenderQuantum) {
        if other.silent {
            return;
        }
        self.silent = false;
        for i in 0..RENDER_QUANTUM_FRAMES {
            self.left[i] += other.left[i];
            self.right[i] += other.right[i];
        }
    }

    /// Peak absolute amplitude across both channels.
    pub fn peak_abs(&self) -> f32 {
        if self.silent {
            return 0.0;
        }
        let mut peak = 0.0f32;
        for i in 0..RENDER_QUANTUM_FRAMES {
            let l = libm::fabsf(self.left[i]);
            let r = libm::fabsf(self.right[i]);
            if l > peak {
                peak = l;
            }
            if r > peak {
                peak = r;
            }
        }
        peak
    }

    /// Root-mean-square `(rms_left, rms_right)` across the 128 frames.
    pub fn rms(&self) -> (f32, f32) {
        if self.silent {
            return (0.0, 0.0);
        }
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;
        for i in 0..RENDER_QUANTUM_FRAMES {
            sum_l += self.left[i] * self.left[i];
            sum_r += self.right[i] * self.right[i];
        }
        let inv = 1.0 / (RENDER_QUANTUM_FRAMES as f32);
        (libm::sqrtf(sum_l * inv), libm::sqrtf(sum_r * inv))
    }

    /// Converts Q15 integer stereo blocks (as used by `sex-webaudio::Bus`) into a
    /// `RenderQuantum` with zero allocation.
    pub fn from_q15_stereo(left: &crate::Block, right: &crate::Block) -> Self {
        let mut q = Self::silence();
        let mut any_nonzero = false;
        const INV_Q15: f32 = 1.0 / 32768.0;
        for i in 0..RENDER_QUANTUM_FRAMES {
            if left[i] != 0 || right[i] != 0 {
                any_nonzero = true;
            }
            q.left[i] = left[i] as f32 * INV_Q15;
            q.right[i] = right[i] as f32 * INV_Q15;
        }
        q.silent = !any_nonzero;
        q
    }

    /// Writes this `RenderQuantum` back into Q15 integer stereo blocks with zero allocation.
    pub fn to_q15_stereo(&self, left: &mut crate::Block, right: &mut crate::Block) {
        if self.silent {
            *left = [0; RENDER_QUANTUM_FRAMES];
            *right = [0; RENDER_QUANTUM_FRAMES];
            return;
        }
        for i in 0..RENDER_QUANTUM_FRAMES {
            left[i] = libm::roundf(self.left[i] * 32768.0) as i32;
            right[i] = libm::roundf(self.right[i] * 32768.0) as i32;
        }
    }
}

/// Zipper-free gain node with per-sample linear parameter ramping.
#[derive(Clone, Copy, Debug)]
pub struct GainNode {
    current_gain: f32,
    target_gain: f32,
    ramp_samples_remaining: u32,
    ramp_step: f32,
}

impl Default for GainNode {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl GainNode {
    /// Creates a new `GainNode` initialized at `initial_gain` (unity = `1.0`).
    #[inline]
    pub const fn new(initial_gain: f32) -> Self {
        Self {
            current_gain: initial_gain,
            target_gain: initial_gain,
            ramp_samples_remaining: 0,
            ramp_step: 0.0,
        }
    }

    /// Current instantaneous gain value.
    #[inline]
    pub const fn current_gain(&self) -> f32 {
        self.current_gain
    }

    /// Target gain value.
    #[inline]
    pub const fn target_gain(&self) -> f32 {
        self.target_gain
    }

    /// Whether a parameter ramp is currently in progress.
    #[inline]
    pub const fn is_ramping(&self) -> bool {
        self.ramp_samples_remaining > 0
    }

    /// Sets gain immediately with no ramp.
    #[inline]
    pub fn set_gain_immediate(&mut self, gain: f32) {
        let g = if gain.is_finite() { gain } else { 0.0 };
        self.current_gain = g;
        self.target_gain = g;
        self.ramp_samples_remaining = 0;
        self.ramp_step = 0.0;
    }

    /// Schedules a zipper-free linear gain ramp to `target_gain` over `duration_samples`.
    ///
    /// If `duration_samples == 0`, jumps immediately to `target_gain`.
    #[inline]
    pub fn ramp_to(&mut self, target_gain: f32, duration_samples: u32) {
        let target = if target_gain.is_finite() {
            target_gain
        } else {
            0.0
        };
        if duration_samples == 0 {
            self.set_gain_immediate(target);
            return;
        }
        self.target_gain = target;
        self.ramp_samples_remaining = duration_samples;
        self.ramp_step = (target - self.current_gain) / (duration_samples as f32);
    }

    /// Schedules a zipper-free linear gain ramp over `duration_ms` at `sample_rate` Hz.
    #[inline]
    pub fn ramp_to_ms(&mut self, target_gain: f32, duration_ms: f32, sample_rate: f32) {
        let samples = if duration_ms <= 0.0 || sample_rate <= 0.0 {
            0
        } else {
            libm::roundf(duration_ms * 0.001 * sample_rate) as u32
        };
        self.ramp_to(target_gain, samples);
    }

    /// Processes one 128-frame quantum in-place with zero allocations.
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        if self.ramp_samples_remaining == 0 {
            if quantum.silent {
                return;
            }
            if self.current_gain == 1.0 {
                return;
            }
            if self.current_gain == 0.0 {
                quantum.clear();
                return;
            }
            let g = self.current_gain;
            for i in 0..RENDER_QUANTUM_FRAMES {
                quantum.left[i] *= g;
                quantum.right[i] *= g;
            }
            return;
        }

        // Advance ramp even on silent input so automation stays sample-accurate.
        if quantum.silent {
            let advance = self.ramp_samples_remaining.min(RENDER_QUANTUM_FRAMES as u32);
            self.ramp_samples_remaining -= advance;
            if self.ramp_samples_remaining == 0 {
                self.current_gain = self.target_gain;
                self.ramp_step = 0.0;
            } else {
                self.current_gain += self.ramp_step * (advance as f32);
            }
            return;
        }

        for i in 0..RENDER_QUANTUM_FRAMES {
            if self.ramp_samples_remaining > 0 {
                self.current_gain += self.ramp_step;
                self.ramp_samples_remaining -= 1;
                if self.ramp_samples_remaining == 0 {
                    self.current_gain = self.target_gain;
                    self.ramp_step = 0.0;
                }
            }
            let g = self.current_gain;
            quantum.left[i] *= g;
            quantum.right[i] *= g;
        }
    }
}

/// Panning input topology for [`StereoPannerNode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanInputMode {
    /// Treats input as mono (`left` channel) and distributes equal power across L/R:
    /// `out_l = in * cos(x * pi/2)`, `out_r = in * sin(x * pi/2)` where `x = (pan + 1) / 2`.
    Mono,
    /// Web Audio API stereo equal-power panner rule:
    /// center (`pan = 0`) passes stereo through at unity, negative pan folds right into left,
    /// positive pan folds left into right.
    Stereo,
}

/// Equal-power stereo panner node (`pan` in `[-1.0, 1.0]`).
#[derive(Clone, Copy, Debug)]
pub struct StereoPannerNode {
    pan: f32,
    mode: PanInputMode,
    gain_l: f32,
    gain_r: f32,
}

impl Default for StereoPannerNode {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl StereoPannerNode {
    /// Creates a stereo-mode equal-power panner at `pan` (`-1.0` = hard left, `0.0` = center, `+1.0` = hard right).
    pub fn new(pan: f32) -> Self {
        Self::with_mode(pan, PanInputMode::Stereo)
    }

    /// Creates an equal-power panner with explicit [`PanInputMode`].
    pub fn with_mode(pan: f32, mode: PanInputMode) -> Self {
        let mut node = Self {
            pan: 0.0,
            mode,
            gain_l: 1.0,
            gain_r: 1.0,
        };
        node.set_pan(pan);
        node
    }

    /// Current pan position in `[-1.0, 1.0]`.
    #[inline]
    pub const fn pan(&self) -> f32 {
        self.pan
    }

    /// Current `(gain_left, gain_right)` equal-power coefficients.
    #[inline]
    pub const fn gains(&self) -> (f32, f32) {
        (self.gain_l, self.gain_r)
    }

    /// Sets the pan position in `[-1.0, 1.0]` and recomputes equal-power gains.
    pub fn set_pan(&mut self, pan: f32) {
        let p = if pan.is_finite() {
            pan.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        self.pan = p;
        let x = match self.mode {
            PanInputMode::Mono => (p + 1.0) * 0.5,
            PanInputMode::Stereo => {
                if p <= 0.0 {
                    p + 1.0
                } else {
                    p
                }
            }
        };
        let angle = x * FRAC_PI_2;
        self.gain_l = libm::cosf(angle);
        self.gain_r = libm::sinf(angle);
    }

    /// Processes one 128-frame quantum in-place with zero allocations.
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        if quantum.silent {
            return;
        }
        let gl = self.gain_l;
        let gr = self.gain_r;
        match self.mode {
            PanInputMode::Mono => {
                for i in 0..RENDER_QUANTUM_FRAMES {
                    let s = quantum.left[i];
                    quantum.left[i] = s * gl;
                    quantum.right[i] = s * gr;
                }
            }
            PanInputMode::Stereo => {
                if self.pan <= 0.0 {
                    for i in 0..RENDER_QUANTUM_FRAMES {
                        let l = quantum.left[i];
                        let r = quantum.right[i];
                        quantum.left[i] = l + r * gl;
                        quantum.right[i] = r * gr;
                    }
                } else {
                    for i in 0..RENDER_QUANTUM_FRAMES {
                        let l = quantum.left[i];
                        let r = quantum.right[i];
                        quantum.left[i] = l * gl;
                        quantum.right[i] = r + l * gr;
                    }
                }
            }
        }
    }
}

/// Filter response mode for [`BiquadNode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BiquadMode {
    Lowpass,
    Highpass,
    Bandpass,
}

/// Second-order IIR biquad filter (`Lowpass`, `Highpass`, `Bandpass`) implemented in
/// Transposed Direct Form II with inline stereo state (zero allocations).
#[derive(Clone, Copy, Debug)]
pub struct BiquadNode {
    mode: BiquadMode,
    cutoff_hz: f32,
    q: f32,
    sample_rate: f32,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    /// Transposed Direct Form II state: `[z1, z2]` per channel (`[left, right]`).
    state_l: [f32; 2],
    state_r: [f32; 2],
}

impl BiquadNode {
    /// Creates a new `BiquadNode` with the given mode, cutoff frequency (Hz), quality factor `q`,
    /// and `sample_rate` (Hz).
    pub fn new(mode: BiquadMode, cutoff_hz: f32, q: f32, sample_rate: f32) -> Self {
        let mut node = Self {
            mode,
            cutoff_hz: 1000.0,
            q: 0.707_106_77,
            sample_rate: 48_000.0,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            state_l: [0.0; 2],
            state_r: [0.0; 2],
        };
        node.set_params(mode, cutoff_hz, q, sample_rate);
        node
    }

    /// Updates filter parameters and recomputes normalized RBJ coefficients.
    pub fn set_params(&mut self, mode: BiquadMode, cutoff_hz: f32, q: f32, sample_rate: f32) {
        let fs = if sample_rate.is_finite() && sample_rate > 100.0 {
            sample_rate
        } else {
            48_000.0
        };
        let nyq = fs * 0.5;
        let f0 = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(1.0, nyq - 1.0)
        } else {
            1000.0
        };
        let q_val = if q.is_finite() {
            q.clamp(0.05, 100.0)
        } else {
            0.707_106_77
        };

        self.mode = mode;
        self.cutoff_hz = f0;
        self.q = q_val;
        self.sample_rate = fs;

        let w0 = 2.0 * PI * f0 / fs;
        let cw = libm::cosf(w0);
        let sw = libm::sinf(w0);
        let alpha = sw / (2.0 * q_val);

        let (b0, b1, b2, a0, a1, a2) = match mode {
            BiquadMode::Lowpass => (
                (1.0 - cw) * 0.5,
                1.0 - cw,
                (1.0 - cw) * 0.5,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            BiquadMode::Highpass => (
                (1.0 + cw) * 0.5,
                -(1.0 + cw),
                (1.0 + cw) * 0.5,
                1.0 + alpha,
                -2.0 * cw,
                1.0 - alpha,
            ),
            BiquadMode::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha),
        };

        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }

    /// Resets the internal delay state to zero.
    #[inline]
    pub fn reset_state(&mut self) {
        self.state_l = [0.0; 2];
        self.state_r = [0.0; 2];
    }

    /// Current filter mode.
    #[inline]
    pub const fn mode(&self) -> BiquadMode {
        self.mode
    }

    /// Normalized filter coefficients `[b0, b1, b2, a1, a2]`.
    #[inline]
    pub const fn coefficients(&self) -> [f32; 5] {
        [self.b0, self.b1, self.b2, self.a1, self.a2]
    }

    /// Processes one 128-frame quantum in-place with zero allocations.
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        let state_quiet = libm::fabsf(self.state_l[0]) < 1e-12
            && libm::fabsf(self.state_l[1]) < 1e-12
            && libm::fabsf(self.state_r[0]) < 1e-12
            && libm::fabsf(self.state_r[1]) < 1e-12;
        if quantum.silent && state_quiet {
            self.reset_state();
            return;
        }
        quantum.silent = false;

        let (b0, b1, b2, a1, a2) = (self.b0, self.b1, self.b2, self.a1, self.a2);
        let [mut z1_l, mut z2_l] = self.state_l;
        let [mut z1_r, mut z2_r] = self.state_r;

        for i in 0..RENDER_QUANTUM_FRAMES {
            let xl = quantum.left[i];
            let yl = b0 * xl + z1_l;
            z1_l = b1 * xl - a1 * yl + z2_l;
            z2_l = b2 * xl - a2 * yl;
            quantum.left[i] = yl;

            let xr = quantum.right[i];
            let yr = b0 * xr + z1_r;
            z1_r = b1 * xr - a1 * yr + z2_r;
            z2_r = b2 * xr - a2 * yr;
            quantum.right[i] = yr;
        }

        // Flush subnormals to zero to avoid soft-float denormal slowdowns.
        self.state_l = [flush_denormal(z1_l), flush_denormal(z2_l)];
        self.state_r = [flush_denormal(z1_r), flush_denormal(z2_r)];
    }
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if libm::fabsf(x) < 1e-20 {
        0.0
    } else {
        x
    }
}

/// Feed-forward soft-knee dynamics compressor with attack/release envelope follower.
#[derive(Clone, Copy, Debug)]
pub struct DynamicsCompressorNode {
    pub threshold_db: f32,
    pub knee_db: f32,
    pub ratio: f32,
    pub attack_sec: f32,
    pub release_sec: f32,
    sample_rate: f32,
    attack_coeff: f32,
    release_coeff: f32,
    /// Smoothed gain reduction in dB (`<= 0.0`).
    env_gain_db: f32,
}

impl Default for DynamicsCompressorNode {
    fn default() -> Self {
        Self::new(-24.0, 30.0, 12.0, 0.003, 0.250, 48_000.0)
    }
}

impl DynamicsCompressorNode {
    /// Creates a new `DynamicsCompressorNode` with WebAudio-compatible parameters.
    pub fn new(
        threshold_db: f32,
        knee_db: f32,
        ratio: f32,
        attack_sec: f32,
        release_sec: f32,
        sample_rate: f32,
    ) -> Self {
        let mut node = Self {
            threshold_db: -24.0,
            knee_db: 30.0,
            ratio: 12.0,
            attack_sec: 0.003,
            release_sec: 0.250,
            sample_rate: 48_000.0,
            attack_coeff: 0.0,
            release_coeff: 0.0,
            env_gain_db: 0.0,
        };
        node.set_params(
            threshold_db,
            knee_db,
            ratio,
            attack_sec,
            release_sec,
            sample_rate,
        );
        node
    }

    /// Updates compressor parameters and recomputes attack/release smoothing coefficients.
    pub fn set_params(
        &mut self,
        threshold_db: f32,
        knee_db: f32,
        ratio: f32,
        attack_sec: f32,
        release_sec: f32,
        sample_rate: f32,
    ) {
        self.threshold_db = threshold_db.clamp(-100.0, 0.0);
        self.knee_db = knee_db.clamp(0.0, 40.0);
        self.ratio = ratio.clamp(1.0, 20.0);
        self.attack_sec = attack_sec.clamp(0.0001, 1.0);
        self.release_sec = release_sec.clamp(0.0001, 1.0);
        self.sample_rate = if sample_rate.is_finite() && sample_rate > 100.0 {
            sample_rate
        } else {
            48_000.0
        };
        self.attack_coeff = libm::expf(-1.0 / (self.attack_sec * self.sample_rate));
        self.release_coeff = libm::expf(-1.0 / (self.release_sec * self.sample_rate));
    }

    /// Current instantaneous gain reduction in dB (`<= 0.0`).
    #[inline]
    pub const fn reduction_db(&self) -> f32 {
        self.env_gain_db
    }

    /// Resets envelope state back to 0 dB reduction.
    #[inline]
    pub fn reset(&mut self) {
        self.env_gain_db = 0.0;
    }

    #[inline]
    fn compute_gain_reduction_db(&self, input_db: f32) -> f32 {
        let half_knee = self.knee_db * 0.5;
        let th = self.threshold_db;
        let inv_ratio = 1.0 / self.ratio;
        let out_db = if input_db <= th - half_knee {
            input_db
        } else if self.knee_db > 0.0 && input_db < th + half_knee {
            let d = input_db - th + half_knee;
            input_db + (inv_ratio - 1.0) * d * d / (2.0 * self.knee_db)
        } else {
            th + (input_db - th) * inv_ratio
        };
        (out_db - input_db).min(0.0)
    }

    /// Processes one 128-frame quantum in-place with zero allocations.
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        if quantum.silent {
            // Release envelope smoothly toward 0 dB while silent.
            if self.env_gain_db < -1e-4 {
                let decay = libm::powf(self.release_coeff, RENDER_QUANTUM_FRAMES as f32);
                self.env_gain_db *= decay;
                if self.env_gain_db > -1e-4 {
                    self.env_gain_db = 0.0;
                }
            } else {
                self.env_gain_db = 0.0;
            }
            return;
        }

        let ca = self.attack_coeff;
        let cr = self.release_coeff;
        let mut env = self.env_gain_db;

        for i in 0..RENDER_QUANTUM_FRAMES {
            let l = quantum.left[i];
            let r = quantum.right[i];
            let peak = libm::fabsf(l).max(libm::fabsf(r));
            let input_db = if peak <= 1e-10 {
                -200.0
            } else {
                20.0 * libm::log10f(peak)
            };
            let target_gr = self.compute_gain_reduction_db(input_db);
            // More negative target => attacking; less negative => releasing.
            let coeff = if target_gr < env { ca } else { cr };
            env = target_gr + (env - target_gr) * coeff;
            let lin_gain = if env >= -1e-5 {
                1.0
            } else {
                libm::powf(10.0, env * 0.05)
            };
            quantum.left[i] = l * lin_gain;
            quantum.right[i] = r * lin_gain;
        }

        self.env_gain_db = env.min(0.0);
    }
}

/// Polymorphic inline DSP node for [`DspChain`] (no heap boxing or trait objects).
#[derive(Clone, Copy, Debug)]
pub enum DspNode {
    Gain(GainNode),
    StereoPanner(StereoPannerNode),
    Biquad(BiquadNode),
    DynamicsCompressor(DynamicsCompressorNode),
}

impl DspNode {
    /// Processes `quantum` in-place with zero heap allocations.
    #[inline]
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        match self {
            DspNode::Gain(n) => n.process(quantum),
            DspNode::StereoPanner(n) => n.process(quantum),
            DspNode::Biquad(n) => n.process(quantum),
            DspNode::DynamicsCompressor(n) => n.process(quantum),
        }
    }
}

/// Fixed-capacity, zero-allocation-on-render DSP node chain.
#[derive(Clone, Debug)]
pub struct DspChain<const MAX_NODES: usize = 16> {
    nodes: [Option<DspNode>; MAX_NODES],
    len: usize,
    quanta_rendered: u64,
}

impl<const MAX_NODES: usize> Default for DspChain<MAX_NODES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const MAX_NODES: usize> DspChain<MAX_NODES> {
    /// Creates an empty inline DSP node chain.
    pub const fn new() -> Self {
        Self {
            nodes: [None; MAX_NODES],
            len: 0,
            quanta_rendered: 0,
        }
    }

    /// Appends a node to the chain, returning its index or `None` if at capacity.
    pub fn push(&mut self, node: DspNode) -> Option<usize> {
        if self.len >= MAX_NODES {
            return None;
        }
        let idx = self.len;
        self.nodes[idx] = Some(node);
        self.len += 1;
        Some(idx)
    }

    /// Number of active nodes in the chain.
    #[inline]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no nodes are in the chain.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Total number of 128-frame quanta processed by this chain.
    #[inline]
    pub const fn quanta_rendered(&self) -> u64 {
        self.quanta_rendered
    }

    /// Borrows node at `index`.
    #[inline]
    pub fn node(&self, index: usize) -> Option<&DspNode> {
        if index < self.len {
            self.nodes[index].as_ref()
        } else {
            None
        }
    }

    /// Mutably borrows node at `index` (e.g. to schedule a parameter ramp).
    #[inline]
    pub fn node_mut(&mut self, index: usize) -> Option<&mut DspNode> {
        if index < self.len {
            self.nodes[index].as_mut()
        } else {
            None
        }
    }

    /// Renders one 128-frame quantum through all nodes in order, strictly in-place
    /// with zero heap allocations.
    #[inline]
    pub fn process(&mut self, quantum: &mut RenderQuantum) {
        for i in 0..self.len {
            if let Some(node) = &mut self.nodes[i] {
                node.process(quantum);
            }
        }
        self.quanta_rendered += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generate_sine_quantum(freq_hz: f32, sample_rate: f32, start_frame: usize, amp: f32) -> RenderQuantum {
        let mut samples = [0.0f32; RENDER_QUANTUM_FRAMES];
        for (i, s) in samples.iter_mut().enumerate() {
            let phase = 2.0 * PI * freq_hz * ((start_frame + i) as f32) / sample_rate;
            *s = libm::sinf(phase) * amp;
        }
        RenderQuantum::from_mono(samples)
    }

    #[test]
    fn gain_node_zipper_free_ramp_is_smooth_and_exact() {
        let mut gain = GainNode::new(0.0);
        gain.ramp_to(1.0, RENDER_QUANTUM_FRAMES as u32);
        assert!(gain.is_ramping());

        let mut q = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
        gain.process(&mut q);

        assert!(!gain.is_ramping());
        assert!((gain.current_gain() - 1.0).abs() < 1e-6);

        // Verify monotonicity and bounded sample-to-sample step (no zipper jump).
        let expected_step = 1.0 / (RENDER_QUANTUM_FRAMES as f32);
        let mut prev = 0.0f32;
        for &s in &q.left {
            let delta = s - prev;
            assert!(
                (delta - expected_step).abs() < 1e-5,
                "zipper discontinuity detected: delta={delta}, expected={expected_step}"
            );
            prev = s;
        }
        assert!((q.left[RENDER_QUANTUM_FRAMES - 1] - 1.0).abs() < 1e-6);
        assert_eq!(q.left, q.right);

        // Multi-quantum ramp spanning 256 samples (2 quanta) down to 0.25.
        gain.ramp_to(0.25, 256);
        let mut q1 = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
        let mut q2 = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
        gain.process(&mut q1);
        assert!(gain.is_ramping());
        assert!((gain.current_gain() - 0.625).abs() < 1e-4);
        gain.process(&mut q2);
        assert!(!gain.is_ramping());
        assert!((gain.current_gain() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn stereo_panner_preserves_equal_power_across_pan_range() {
        // Mono mode: L^2 + R^2 == 1.0 for every pan position in [-1.0, 1.0].
        for step in -10..=10 {
            let pan = step as f32 * 0.1;
            let mut panner = StereoPannerNode::with_mode(pan, PanInputMode::Mono);
            let mut q = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
            panner.process(&mut q);

            let l = q.left[0];
            let r = q.right[0];
            let power = l * l + r * r;
            assert!(
                (power - 1.0).abs() < 1e-5,
                "equal-power violated at pan={pan}: l={l}, r={r}, power={power}"
            );
        }

        // Center mono pan gives equal L and R at ~0.7071 (-3 dB).
        let mut center = StereoPannerNode::with_mode(0.0, PanInputMode::Mono);
        let mut q_center = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
        center.process(&mut q_center);
        assert!((q_center.left[0] - 0.707_106_77).abs() < 1e-5);
        assert!((q_center.right[0] - 0.707_106_77).abs() < 1e-5);

        // Stereo mode: center pan is unity pass-through; hard-left folds R into L and zeroes R.
        let mut stereo_center = StereoPannerNode::new(0.0);
        let mut qs = RenderQuantum::from_stereo(
            [0.4; RENDER_QUANTUM_FRAMES],
            [0.6; RENDER_QUANTUM_FRAMES],
        );
        stereo_center.process(&mut qs);
        assert!((qs.left[0] - 0.4).abs() < 1e-5);
        assert!((qs.right[0] - 0.6).abs() < 1e-5);

        let mut hard_left = StereoPannerNode::new(-1.0);
        let mut ql = RenderQuantum::from_stereo(
            [0.4; RENDER_QUANTUM_FRAMES],
            [0.6; RENDER_QUANTUM_FRAMES],
        );
        hard_left.process(&mut ql);
        assert!((ql.left[0] - 1.0).abs() < 1e-5);
        assert!(ql.right[0].abs() < 1e-5);
    }

    #[test]
    fn biquad_lowpass_highpass_and_bandpass_frequency_selectivity() {
        const FS: f32 = 48_000.0;

        let measure_rms = |mode: BiquadMode, cutoff: f32, q_val: f32, test_freq: f32| -> f32 {
            let mut bq = BiquadNode::new(mode, cutoff, q_val, FS);
            let mut last_rms = 0.0;
            // Render 16 quanta (~42 ms) so filter settles into steady state.
            for block in 0..16 {
                let mut q = generate_sine_quantum(test_freq, FS, block * RENDER_QUANTUM_FRAMES, 1.0);
                bq.process(&mut q);
                last_rms = q.rms().0;
            }
            last_rms
        };

        // Lowpass at 1 kHz: passes 200 Hz, strongly attenuates 10 kHz.
        let lp_low = measure_rms(BiquadMode::Lowpass, 1000.0, 0.707, 200.0);
        let lp_high = measure_rms(BiquadMode::Lowpass, 1000.0, 0.707, 10_000.0);
        assert!(lp_low > 0.65, "lowpass should pass 200 Hz, got rms={lp_low}");
        assert!(lp_high < 0.02, "lowpass should attenuate 10 kHz, got rms={lp_high}");

        // Highpass at 2 kHz: attenuates 200 Hz, passes 10 kHz.
        let hp_low = measure_rms(BiquadMode::Highpass, 2000.0, 0.707, 200.0);
        let hp_high = measure_rms(BiquadMode::Highpass, 2000.0, 0.707, 10_000.0);
        assert!(hp_low < 0.02, "highpass should attenuate 200 Hz, got rms={hp_low}");
        assert!(hp_high > 0.65, "highpass should pass 10 kHz, got rms={hp_high}");

        // Bandpass centered at 2 kHz (Q = 2.0): passes 2 kHz, attenuates 200 Hz and 12 kHz.
        let bp_low = measure_rms(BiquadMode::Bandpass, 2000.0, 2.0, 200.0);
        let bp_mid = measure_rms(BiquadMode::Bandpass, 2000.0, 2.0, 2000.0);
        let bp_high = measure_rms(BiquadMode::Bandpass, 2000.0, 2.0, 12_000.0);
        assert!(bp_mid > 0.60, "bandpass should pass center 2 kHz, got rms={bp_mid}");
        assert!(bp_low < 0.10, "bandpass should attenuate 200 Hz, got rms={bp_low}");
        assert!(bp_high < 0.10, "bandpass should attenuate 12 kHz, got rms={bp_high}");
    }

    #[test]
    fn dynamics_compressor_passes_quiet_signals_and_attenuates_loud_signals() {
        const FS: f32 = 48_000.0;
        let mut comp = DynamicsCompressorNode::new(-20.0, 0.0, 10.0, 0.001, 0.050, FS);

        // Quiet signal at -40 dB (amp = 0.01) is well below -20 dB threshold: zero reduction.
        let mut quiet = RenderQuantum::from_mono([0.01; RENDER_QUANTUM_FRAMES]);
        comp.process(&mut quiet);
        assert!(
            comp.reduction_db().abs() < 1e-4,
            "quiet signal should not trigger compression, got {} dB",
            comp.reduction_db()
        );
        assert!((quiet.left[RENDER_QUANTUM_FRAMES - 1] - 0.01).abs() < 1e-5);

        // Loud signal at 0 dBFS (amp = 1.0): 20 dB above threshold with 10:1 ratio
        // -> expected steady-state reduction approaches -18 dB (~0.126 linear).
        let mut peak_after = 1.0;
        for _ in 0..8 {
            let mut loud = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
            comp.process(&mut loud);
            peak_after = loud.left[RENDER_QUANTUM_FRAMES - 1];
        }
        assert!(
            comp.reduction_db() < -15.0,
            "expected strong gain reduction on 0 dBFS signal, got {} dB",
            comp.reduction_db()
        );
        assert!(
            peak_after < 0.20,
            "compressed output should be attenuated well below 1.0, got {peak_after}"
        );
    }

    #[test]
    fn full_zero_alloc_dsp_chain_and_q15_roundtrip() {
        const FS: f32 = 48_000.0;
        let mut chain: DspChain<8> = DspChain::new();

        let mut gain = GainNode::new(0.2);
        gain.ramp_to(0.8, 128);
        assert_eq!(chain.push(DspNode::Gain(gain)), Some(0));
        assert_eq!(
            chain.push(DspNode::Biquad(BiquadNode::new(
                BiquadMode::Lowpass,
                4000.0,
                0.707,
                FS,
            ))),
            Some(1)
        );
        assert_eq!(
            chain.push(DspNode::StereoPanner(StereoPannerNode::with_mode(
                0.5,
                PanInputMode::Mono,
            ))),
            Some(2)
        );
        assert_eq!(
            chain.push(DspNode::DynamicsCompressor(DynamicsCompressorNode::new(
                -12.0, 6.0, 4.0, 0.002, 0.1, FS,
            ))),
            Some(3)
        );
        assert_eq!(chain.len(), 4);

        let mut last = RenderQuantum::silence();
        for block in 0..4 {
            let mut q = generate_sine_quantum(440.0, FS, block * RENDER_QUANTUM_FRAMES, 0.9);
            chain.process(&mut q);
            last = q;
        }
        assert_eq!(chain.quanta_rendered(), 4);
        assert!(!last.silent);

        // Right pan (+0.5) => right channel RMS strictly louder than left channel RMS.
        let (rms_l, rms_r) = last.rms();
        assert!(
            rms_r > rms_l * 1.5,
            "expected right-panned energy > left: rms_l={rms_l}, rms_r={rms_r}"
        );

        // Verify zero-alloc Q15 bridge roundtrip.
        let mut q15_l = [0i32; RENDER_QUANTUM_FRAMES];
        let mut q15_r = [0i32; RENDER_QUANTUM_FRAMES];
        last.to_q15_stereo(&mut q15_l, &mut q15_r);
        let roundtrip = RenderQuantum::from_q15_stereo(&q15_l, &q15_r);
        for i in 0..RENDER_QUANTUM_FRAMES {
            assert!((roundtrip.left[i] - last.left[i]).abs() < 1e-4);
            assert!((roundtrip.right[i] - last.right[i]).abs() < 1e-4);
        }
    }

    #[test]
    fn silent_quanta_fast_path_and_compressor_release_recovery() {
        const FS: f32 = 48_000.0;
        let mut chain: DspChain<4> = DspChain::new();
        chain.push(DspNode::Gain(GainNode::new(0.5)));
        chain.push(DspNode::StereoPanner(StereoPannerNode::new(0.25)));
        chain.push(DspNode::Biquad(BiquadNode::new(BiquadMode::Lowpass, 1500.0, 0.707, FS)));
        chain.push(DspNode::DynamicsCompressor(DynamicsCompressorNode::new(
            -20.0, 0.0, 10.0, 0.001, 0.010, FS,
        )));

        // Silent quantum stays silent through the entire chain.
        let mut silence = RenderQuantum::silence();
        chain.process(&mut silence);
        assert!(silence.silent);
        assert_eq!(silence.peak_abs(), 0.0);

        // Drive compressor with loud burst, then verify release recovers toward 0 dB on silence.
        for _ in 0..6 {
            let mut loud = RenderQuantum::from_mono([1.0; RENDER_QUANTUM_FRAMES]);
            chain.process(&mut loud);
        }
        let engaged_gr = match chain.node(3) {
            Some(DspNode::DynamicsCompressor(c)) => c.reduction_db(),
            _ => unreachable!(),
        };
        assert!(engaged_gr < -5.0, "compressor should engage, got {engaged_gr}");

        for _ in 0..40 {
            let mut s = RenderQuantum::silence();
            chain.process(&mut s);
        }
        let released_gr = match chain.node(3) {
            Some(DspNode::DynamicsCompressor(c)) => c.reduction_db(),
            _ => unreachable!(),
        };
        assert!(
            released_gr > engaged_gr && released_gr.abs() < 0.2,
            "compressor should release toward 0 dB during silence, got {released_gr}"
        );
    }
}
