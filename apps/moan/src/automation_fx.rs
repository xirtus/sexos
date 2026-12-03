// SPDX-License-Identifier: GPL-3.0-only
//! Automation Lanes & Pro FX Rack (`#![no_std]` + `alloc`, zero-alloc on audio process).
//!
//! Features:
//! - [`AutomationLane`]: sorted `(tick, value, CurveKind::{Step, Linear, EaseInOut})`
//!   breakpoints with O(log N), zero-alloc [`AutomationLane::eval_at`].
//! - [`StereoBusCompressor`]: stereo-linked RMS/Peak bus compressor with threshold,
//!   ratio, soft knee, attack/release ballistics, makeup gain, and parallel mix.
//! - [`PingPongDelay`]: tempo-synced ping-pong stereo delay (`Quarter`, `Eighth`,
//!   `DottedEighth`, `Sixteenth`, `TripletEighth`, `Half`) with feedback and
//!   one-pole lowpass damping in each feedback path.
//! - [`FreeverbStereo`]: Freeverb-style algorithmic stereo reverb with 4 damped comb
//!   filters + 2 Schroeder allpass filters per channel, room size, damping, and wet/dry mix.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::TAU;

use crate::synth_engine::{exp2_f32, exp_f32};

// ---------------------------------------------------------------------------
// Pure `core` (`no_std`) math helpers for dB / RMS
// ---------------------------------------------------------------------------

const LOG2_10: f32 = 3.321_928_094_887_362;
const LOG10_2: f32 = 0.301_029_995_663_981_2;
const LOG2_E: f32 = 1.442_695_040_888_963_4;

/// Pure `no_std` base-2 logarithm for positive `x`.
#[inline]
fn log2_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return -126.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    // Normalize mantissa into [1.0, 2.0)
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f80_0000);
    // ln(m) = 2 * (u + u^3/3 + u^5/5 + u^7/7) where u = (m - 1) / (m + 1)
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let ln_m = 2.0 * u * (1.0 + u2 * (1.0 / 3.0 + u2 * (1.0 / 5.0 + u2 * (1.0 / 7.0))));
    (exp as f32) + ln_m * LOG2_E
}

/// Pure `no_std` square root via IEEE-754 initial estimate + Newton-Raphson.
#[inline]
fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fc0_0000);
    for _ in 0..4 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Convert linear amplitude to decibels (`1e-6` floor -> `-120 dB`).
#[inline]
pub fn linear_to_db(lin: f32) -> f32 {
    20.0 * log2_f32(lin.max(1e-6)) * LOG10_2
}

/// Convert decibels to linear amplitude (`0 dB -> 1.0`).
#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    exp2_f32(db * (LOG2_10 / 20.0))
}

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1e-20 {
        0.0
    } else {
        x
    }
}

// ---------------------------------------------------------------------------
// Automation Lanes
// ---------------------------------------------------------------------------

/// Interpolation curve applied from a breakpoint to the next breakpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveKind {
    /// Hold previous value until the next breakpoint tick.
    Step,
    /// Linearly interpolate between adjacent breakpoints.
    Linear,
    /// Smooth cubic Hermite ease-in/ease-out (`3t^2 - 2t^3`).
    EaseInOut,
}

/// A single automation breakpoint at `tick`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationPoint {
    pub tick: u64,
    pub value: f32,
    pub curve: CurveKind,
}

/// Sorted parameter automation lane with zero-alloc O(log N) evaluation.
#[derive(Clone, Debug)]
pub struct AutomationLane {
    points: Vec<AutomationPoint>,
    default_value: f32,
}

impl Default for AutomationLane {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl AutomationLane {
    pub fn new(default_value: f32) -> Self {
        Self {
            points: Vec::new(),
            default_value,
        }
    }

    pub fn default_value(&self) -> f32 {
        self.default_value
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    pub fn points(&self) -> &[AutomationPoint] {
        &self.points
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    /// Insert or replace an automation point, keeping the lane strictly sorted by `tick`.
    pub fn add_point(&mut self, tick: u64, value: f32, curve: CurveKind) {
        let pt = AutomationPoint { tick, value, curve };
        match self.points.binary_search_by_key(&tick, |p| p.tick) {
            Ok(idx) => self.points[idx] = pt,
            Err(idx) => self.points.insert(idx, pt),
        }
    }

    /// Remove the point at `tick`, returning `true` if one existed.
    pub fn remove_point(&mut self, tick: u64) -> bool {
        match self.points.binary_search_by_key(&tick, |p| p.tick) {
            Ok(idx) => {
                self.points.remove(idx);
                true
            }
            Err(_) => false,
        }
    }

    /// Evaluate the automation curve at `tick`. Strictly zero-allocation.
    pub fn eval_at(&self, tick: u64) -> f32 {
        if self.points.is_empty() {
            return self.default_value;
        }
        let first = self.points[0];
        if tick <= first.tick {
            return first.value;
        }
        let last = self.points[self.points.len() - 1];
        if tick >= last.tick {
            return last.value;
        }

        match self.points.binary_search_by_key(&tick, |p| p.tick) {
            Ok(idx) => self.points[idx].value,
            Err(next_idx) => {
                let p0 = self.points[next_idx - 1];
                let p1 = self.points[next_idx];
                let span = (p1.tick - p0.tick) as f32;
                let t = ((tick - p0.tick) as f32 / span).clamp(0.0, 1.0);
                match p0.curve {
                    CurveKind::Step => p0.value,
                    CurveKind::Linear => p0.value + (p1.value - p0.value) * t,
                    CurveKind::EaseInOut => {
                        let s = t * t * (3.0 - 2.0 * t);
                        p0.value + (p1.value - p0.value) * s
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Stereo Bus Compressor
// ---------------------------------------------------------------------------

/// Sidechain level detection mode for [`StereoBusCompressor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectorMode {
    Peak,
    Rms,
}

/// Parameters for [`StereoBusCompressor`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompressorParams {
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_gain_db: f32,
    pub detector: DetectorMode,
    /// Wet/dry blend (`1.0` = 100% compressed, `0.0` = bypass/dry).
    pub mix: f32,
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self {
            threshold_db: -12.0,
            ratio: 4.0,
            knee_db: 6.0,
            attack_ms: 10.0,
            release_ms: 100.0,
            makeup_gain_db: 0.0,
            detector: DetectorMode::Rms,
            mix: 1.0,
        }
    }
}

/// Zero-alloc stereo-linked bus compressor with RMS/Peak detector and soft knee.
#[derive(Clone, Copy, Debug)]
pub struct StereoBusCompressor {
    sample_rate: f32,
    pub params: CompressorParams,
    rms_sq: f32,
    smoothed_gr_db: f32,
}

impl StereoBusCompressor {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(1.0),
            params: CompressorParams::default(),
            rms_sq: 0.0,
            smoothed_gr_db: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.rms_sq = 0.0;
        self.smoothed_gr_db = 0.0;
    }

    /// Most recent gain reduction in dB (`>= 0.0`, where `6.0` means 6 dB of attenuation).
    #[inline]
    pub fn gain_reduction_db(&self) -> f32 {
        self.smoothed_gr_db
    }

    /// Compute static gain reduction in dB (`>= 0.0`) for a given input level in dB.
    #[inline]
    pub fn compute_gain_reduction_db(&self, input_db: f32) -> f32 {
        let thresh = self.params.threshold_db;
        let ratio = self.params.ratio.max(1.0);
        let knee = self.params.knee_db.max(0.0);
        let slope = 1.0 - (1.0 / ratio);

        let diff = input_db - thresh;
        if knee <= 0.001 {
            if diff > 0.0 {
                slope * diff
            } else {
                0.0
            }
        } else if 2.0 * diff < -knee {
            0.0
        } else if 2.0 * diff.abs() <= knee {
            let delta = diff + 0.5 * knee;
            slope * (delta * delta) / (2.0 * knee)
        } else {
            slope * diff
        }
    }

    /// Process one stereo frame. Strictly zero-allocation.
    #[inline]
    pub fn process_sample(&mut self, input: [f32; 2]) -> [f32; 2] {
        let sr = self.sample_rate;
        let level_lin = match self.params.detector {
            DetectorMode::Peak => input[0].abs().max(input[1].abs()),
            DetectorMode::Rms => {
                // 10 ms RMS integration window
                let rms_coeff = exp_f32(-1.0 / (0.010 * sr));
                let energy = 0.5 * (input[0] * input[0] + input[1] * input[1]);
                self.rms_sq = flush_denormal(rms_coeff * self.rms_sq + (1.0 - rms_coeff) * energy);
                sqrt_f32(self.rms_sq)
            }
        };

        let level_db = linear_to_db(level_lin);
        let target_gr = self.compute_gain_reduction_db(level_db);

        let atk_s = (self.params.attack_ms.max(0.1)) * 0.001;
        let rel_s = (self.params.release_ms.max(1.0)) * 0.001;
        let coeff = if target_gr > self.smoothed_gr_db {
            exp_f32(-1.0 / (atk_s * sr))
        } else {
            exp_f32(-1.0 / (rel_s * sr))
        };
        self.smoothed_gr_db =
            flush_denormal(coeff * self.smoothed_gr_db + (1.0 - coeff) * target_gr);

        let gain = db_to_linear(-self.smoothed_gr_db + self.params.makeup_gain_db);
        let mix = self.params.mix.clamp(0.0, 1.0);
        let dry = 1.0 - mix;

        [
            input[0] * dry + input[0] * gain * mix,
            input[1] * dry + input[1] * gain * mix,
        ]
    }

    /// Process a stereo buffer in place. Strictly zero-allocation.
    pub fn process_block(&mut self, buf: &mut [[f32; 2]]) {
        for frame in buf.iter_mut() {
            *frame = self.process_sample(*frame);
        }
    }
}

// ---------------------------------------------------------------------------
// Tempo-Synced Ping-Pong Stereo Delay
// ---------------------------------------------------------------------------

/// Musical note division for tempo-synced delay time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteDivision {
    Half,
    Quarter,
    DottedEighth,
    Eighth,
    TripletEighth,
    Sixteenth,
}

impl NoteDivision {
    /// Length of this division in quarter-note beats.
    #[inline]
    pub const fn beats(self) -> f32 {
        match self {
            NoteDivision::Half => 2.0,
            NoteDivision::Quarter => 1.0,
            NoteDivision::DottedEighth => 0.75,
            NoteDivision::Eighth => 0.5,
            NoteDivision::TripletEighth => 1.0 / 3.0,
            NoteDivision::Sixteenth => 0.25,
        }
    }

    /// Compute delay length in samples for `bpm` and `sample_rate`.
    #[inline]
    pub fn delay_samples(self, bpm: f32, sample_rate: f32) -> usize {
        let clamped_bpm = bpm.clamp(20.0, 300.0);
        let secs = (60.0 / clamped_bpm) * self.beats();
        let samples = (secs * sample_rate.max(1.0) + 0.5) as usize;
        samples.max(1)
    }
}

/// Tempo-synced ping-pong stereo delay with feedback and one-pole lowpass damping.
///
/// Delay ring buffers are pre-allocated in [`PingPongDelay::new`]; audio processing
/// performs zero heap allocations.
#[derive(Clone, Debug)]
pub struct PingPongDelay {
    sample_rate: f32,
    buf_l: Vec<f32>,
    buf_r: Vec<f32>,
    write_pos: usize,
    lp_l: f32,
    lp_r: f32,
    pub bpm: f32,
    pub division: NoteDivision,
    pub feedback: f32,
    pub damping_hz: f32,
    pub wet: f32,
}

impl PingPongDelay {
    /// Allocate a ping-pong delay supporting up to `max_delay_secs` seconds per channel.
    pub fn new(sample_rate: f32, max_delay_secs: f32) -> Self {
        let sr = sample_rate.max(1.0);
        let max_samples = ((sr * max_delay_secs.max(0.05)) as usize).max(64);
        Self {
            sample_rate: sr,
            buf_l: vec![0.0; max_samples],
            buf_r: vec![0.0; max_samples],
            write_pos: 0,
            lp_l: 0.0,
            lp_r: 0.0,
            bpm: 120.0,
            division: NoteDivision::Eighth,
            feedback: 0.45,
            damping_hz: 6_000.0,
            wet: 0.35,
        }
    }

    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.write_pos = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    /// Active tempo-synced delay length in samples (clamped to buffer capacity).
    #[inline]
    pub fn current_delay_samples(&self) -> usize {
        let cap = self.buf_l.len().saturating_sub(1).max(1);
        self.division
            .delay_samples(self.bpm, self.sample_rate)
            .min(cap)
    }

    /// Process one stereo frame. Strictly zero-allocation.
    #[inline]
    pub fn process_sample(&mut self, input: [f32; 2]) -> [f32; 2] {
        let len = self.buf_l.len();
        let delay = self.current_delay_samples();
        let read_pos = (self.write_pos + len - delay) % len;

        let delayed_l = self.buf_l[read_pos];
        let delayed_r = self.buf_r[read_pos];

        // One-pole lowpass damping in each feedback path
        let fc = self.damping_hz.clamp(200.0, self.sample_rate * 0.45);
        let alpha = (1.0 - exp_f32(-TAU * fc / self.sample_rate)).clamp(0.001, 1.0);
        self.lp_l = flush_denormal(self.lp_l + alpha * (delayed_l - self.lp_l));
        self.lp_r = flush_denormal(self.lp_r + alpha * (delayed_r - self.lp_r));

        let fb = self.feedback.clamp(0.0, 0.95);
        let mono_in = 0.5 * (input[0] + input[1]);

        // True ping-pong cross-feedback: input -> Left -> Right -> Left ...
        self.buf_l[self.write_pos] = flush_denormal(mono_in + self.lp_r * fb);
        self.buf_r[self.write_pos] = flush_denormal(self.lp_l * fb);

        self.write_pos = (self.write_pos + 1) % len;

        let wet = self.wet.clamp(0.0, 1.0);
        let dry = 1.0 - wet;
        [
            input[0] * dry + delayed_l * wet,
            input[1] * dry + delayed_r * wet,
        ]
    }

    /// Process a stereo buffer in place. Strictly zero-allocation.
    pub fn process_block(&mut self, buf: &mut [[f32; 2]]) {
        for frame in buf.iter_mut() {
            *frame = self.process_sample(*frame);
        }
    }
}

// ---------------------------------------------------------------------------
// Freeverb-Style Algorithmic Stereo Reverb (4 Comb + 2 Allpass per Channel)
// ---------------------------------------------------------------------------

const COMB_TUNINGS_44K: [usize; 4] = [1116, 1188, 1277, 1356];
const ALLPASS_TUNINGS_44K: [usize; 2] = [556, 441];
const STEREO_SPREAD_44K: usize = 23;

#[derive(Clone, Debug)]
struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(1)],
            idx: 0,
            filter_store: 0.0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
        self.filter_store = 0.0;
    }

    #[inline]
    fn process(&mut self, input: f32, feedback: f32, damp1: f32, damp2: f32) -> f32 {
        let output = self.buf[self.idx];
        self.filter_store = flush_denormal(output * damp2 + self.filter_store * damp1);
        self.buf[self.idx] = flush_denormal(input + self.filter_store * feedback);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

#[derive(Clone, Debug)]
struct AllpassFilter {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassFilter {
    fn new(size: usize) -> Self {
        Self {
            buf: vec![0.0; size.max(1)],
            idx: 0,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let output = -input + buf_out;
        self.buf[self.idx] = flush_denormal(input + buf_out * 0.5);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        output
    }
}

/// Freeverb-style algorithmic stereo reverb with 4 parallel damped comb filters
/// and 2 series Schroeder allpass filters per channel.
///
/// All filter delay lines are pre-allocated in [`FreeverbStereo::new`]; audio
/// processing performs zero heap allocations.
#[derive(Clone, Debug)]
pub struct FreeverbStereo {
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    allpasses_l: [AllpassFilter; 2],
    allpasses_r: [AllpassFilter; 2],
    /// Room size in `[0.0, 1.0]` (controls comb decay feedback).
    pub room_size: f32,
    /// High-frequency damping in `[0.0, 1.0]`.
    pub damping: f32,
    /// Wet reverb level in `[0.0, 1.0]`.
    pub wet: f32,
    /// Dry pass-through level in `[0.0, 1.0]`.
    pub dry: f32,
}

impl FreeverbStereo {
    pub fn new(sample_rate: f32) -> Self {
        let scale = sample_rate.max(1.0) / 44_100.0;
        let scaled = |base: usize| -> usize { ((base as f32) * scale + 0.5).max(1.0) as usize };
        let spread = scaled(STEREO_SPREAD_44K);

        let combs_l = [
            CombFilter::new(scaled(COMB_TUNINGS_44K[0])),
            CombFilter::new(scaled(COMB_TUNINGS_44K[1])),
            CombFilter::new(scaled(COMB_TUNINGS_44K[2])),
            CombFilter::new(scaled(COMB_TUNINGS_44K[3])),
        ];
        let combs_r = [
            CombFilter::new(scaled(COMB_TUNINGS_44K[0]) + spread),
            CombFilter::new(scaled(COMB_TUNINGS_44K[1]) + spread),
            CombFilter::new(scaled(COMB_TUNINGS_44K[2]) + spread),
            CombFilter::new(scaled(COMB_TUNINGS_44K[3]) + spread),
        ];
        let allpasses_l = [
            AllpassFilter::new(scaled(ALLPASS_TUNINGS_44K[0])),
            AllpassFilter::new(scaled(ALLPASS_TUNINGS_44K[1])),
        ];
        let allpasses_r = [
            AllpassFilter::new(scaled(ALLPASS_TUNINGS_44K[0]) + spread),
            AllpassFilter::new(scaled(ALLPASS_TUNINGS_44K[1]) + spread),
        ];

        Self {
            combs_l,
            combs_r,
            allpasses_l,
            allpasses_r,
            room_size: 0.6,
            damping: 0.4,
            wet: 0.3,
            dry: 0.7,
        }
    }

    pub fn reset(&mut self) {
        for c in &mut self.combs_l {
            c.reset();
        }
        for c in &mut self.combs_r {
            c.reset();
        }
        for a in &mut self.allpasses_l {
            a.reset();
        }
        for a in &mut self.allpasses_r {
            a.reset();
        }
    }

    /// Convenience setter for complementary wet/dry mix (`0.0` = dry, `1.0` = wet).
    pub fn set_mix(&mut self, mix: f32) {
        let m = mix.clamp(0.0, 1.0);
        self.wet = m;
        self.dry = 1.0 - m;
    }

    /// Process one stereo frame. Strictly zero-allocation.
    #[inline]
    pub fn process_sample(&mut self, input: [f32; 2]) -> [f32; 2] {
        // Classic Freeverb scaling: mono-summed input scaled by 0.015 * 4 = 0.06
        // (scaled slightly higher for 4 combs vs 8 combs so wet loudness matches dry).
        let mono_in = (input[0] + input[1]) * 0.125;
        let feedback = 0.70 + self.room_size.clamp(0.0, 1.0) * 0.28;
        let damp1 = self.damping.clamp(0.0, 1.0) * 0.6;
        let damp2 = 1.0 - damp1;

        let mut out_l = 0.0f32;
        let mut out_r = 0.0f32;
        for i in 0..4 {
            out_l += self.combs_l[i].process(mono_in, feedback, damp1, damp2);
            out_r += self.combs_r[i].process(mono_in, feedback, damp1, damp2);
        }

        for i in 0..2 {
            out_l = self.allpasses_l[i].process(out_l);
            out_r = self.allpasses_r[i].process(out_r);
        }

        let wet = self.wet.clamp(0.0, 1.0);
        let dry = self.dry.clamp(0.0, 1.0);
        [input[0] * dry + out_l * wet, input[1] * dry + out_r * wet]
    }

    /// Process a stereo buffer in place. Strictly zero-allocation.
    pub fn process_block(&mut self, buf: &mut [[f32; 2]]) {
        for frame in buf.iter_mut() {
            *frame = self.process_sample(*frame);
        }
    }
}

// ---------------------------------------------------------------------------
// Host Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn automation_lane_step_linear_and_ease_in_out() {
        let mut lane = AutomationLane::new(0.25);
        assert!((lane.eval_at(100) - 0.25).abs() < 1e-6);

        // Insert out of order to verify sorted storage
        lane.add_point(200, 1.0, CurveKind::EaseInOut);
        lane.add_point(0, 0.0, CurveKind::Step);
        lane.add_point(100, 0.0, CurveKind::Linear);
        lane.add_point(300, 0.0, CurveKind::Linear);

        // Step segment [0..100): stays 0.0 until tick 100
        assert!((lane.eval_at(0) - 0.0).abs() < 1e-6);
        assert!((lane.eval_at(99) - 0.0).abs() < 1e-6);

        // Linear segment [100..200]: 0.0 -> 1.0
        assert!((lane.eval_at(125) - 0.25).abs() < 1e-5);
        assert!((lane.eval_at(150) - 0.50).abs() < 1e-5);
        assert!((lane.eval_at(175) - 0.75).abs() < 1e-5);
        assert!((lane.eval_at(200) - 1.00).abs() < 1e-5);

        // EaseInOut segment [200..300]: 1.0 -> 0.0
        // Smoothstep at t=0.25 is 0.15625 -> value = 1.0 - 0.15625 = 0.84375
        // Smoothstep at t=0.50 is 0.5 -> value = 0.5
        // Smoothstep at t=0.75 is 0.84375 -> value = 0.15625
        assert!((lane.eval_at(225) - 0.84375).abs() < 1e-4);
        assert!((lane.eval_at(250) - 0.5).abs() < 1e-4);
        assert!((lane.eval_at(275) - 0.15625).abs() < 1e-4);
        assert!((lane.eval_at(300) - 0.0).abs() < 1e-5);
        // Clamping beyond end
        assert!((lane.eval_at(999) - 0.0).abs() < 1e-5);

        // Replace existing point and remove
        lane.add_point(100, 0.4, CurveKind::Linear);
        assert!((lane.eval_at(100) - 0.4).abs() < 1e-5);
        assert!(lane.remove_point(100));
        assert!(!lane.remove_point(100));
    }

    #[test]
    fn stereo_bus_compressor_reduces_gain_above_threshold_with_soft_knee() {
        let sr = 44_100.0;
        let mut comp = StereoBusCompressor::new(sr);
        comp.params = CompressorParams {
            threshold_db: -18.0,
            ratio: 4.0,
            knee_db: 6.0,
            attack_ms: 2.0,
            release_ms: 50.0,
            makeup_gain_db: 0.0,
            detector: DetectorMode::Peak,
            mix: 1.0,
        };

        // Below knee (-30 dB): zero gain reduction
        assert_eq!(comp.compute_gain_reduction_db(-30.0), 0.0);
        // Inside soft knee (-18 dB = threshold): small smooth reduction > 0
        let at_thresh = comp.compute_gain_reduction_db(-18.0);
        assert!(at_thresh > 0.5 && at_thresh < 2.0, "soft knee at thresh={}", at_thresh);
        // Well above knee (-6 dB = 12 dB over threshold at 4:1 -> 9 dB reduction)
        let above = comp.compute_gain_reduction_db(-6.0);
        assert!((above - 9.0).abs() < 0.05, "expected ~9 dB GR, got {}", above);

        // Process a loud constant stereo signal (-6 dBFS ≈ 0.5)
        let mut buf = vec![[0.5f32, 0.5f32]; 4096];
        comp.process_block(&mut buf);
        let steady = buf[4095][0];
        assert!(
            steady < 0.25 && steady > 0.10,
            "compressed steady amplitude should be reduced (~0.177), got {}",
            steady
        );
        assert!(
            comp.gain_reduction_db() > 8.0,
            "meter should report > 8 dB GR, got {}",
            comp.gain_reduction_db()
        );

        // RMS detector also reduces loud signal smoothly
        let mut comp_rms = StereoBusCompressor::new(sr);
        comp_rms.params.threshold_db = -18.0;
        comp_rms.params.ratio = 4.0;
        comp_rms.params.detector = DetectorMode::Rms;
        comp_rms.params.attack_ms = 2.0;
        let mut rms_buf = vec![[0.5f32, 0.5f32]; 4096];
        comp_rms.process_block(&mut rms_buf);
        assert!(comp_rms.gain_reduction_db() > 7.5);
    }

    #[test]
    fn ping_pong_delay_alternates_left_and_right_at_tempo_grid() {
        let sr = 4_000.0;
        let mut delay = PingPongDelay::new(sr, 2.0);
        delay.bpm = 120.0; // 0.5 s per quarter note
        delay.division = NoteDivision::Sixteenth; // 0.125 s -> 500 samples at 4 kHz
        delay.feedback = 0.6;
        delay.damping_hz = 1_800.0;
        delay.wet = 1.0;

        let d = delay.current_delay_samples();
        assert_eq!(d, 500);

        let mut buf = vec![[0.0f32; 2]; d * 4 + 16];
        buf[0] = [1.0, 1.0]; // Unit stereo impulse at t = 0
        delay.process_block(&mut buf);

        // First echo at t = d should appear in LEFT channel, Right stays silent
        assert!(
            buf[d][0].abs() > 0.8 && buf[d][1].abs() < 1e-5,
            "t=d echo should be Left-only: {:?}",
            buf[d]
        );
        // Second echo at t = 2*d should bounce to RIGHT channel, Left stays near zero
        assert!(
            buf[2 * d][1].abs() > 0.3 && buf[2 * d][0].abs() < 1e-4,
            "t=2d echo should bounce to Right: {:?}",
            buf[2 * d]
        );
        // Third echo at t = 3*d should bounce back to LEFT channel, attenuated by feedback
        assert!(
            buf[3 * d][0].abs() > 0.1 && buf[3 * d][0].abs() < buf[d][0].abs(),
            "t=3d echo should bounce back to Left and decay: {:?}",
            buf[3 * d]
        );
    }

    #[test]
    fn freeverb_stereo_produces_decorrelated_decaying_reverb_tail() {
        let sr = 44_100.0;
        let mut rev = FreeverbStereo::new(sr);
        rev.room_size = 0.75;
        rev.damping = 0.35;
        rev.set_mix(1.0); // 100% wet

        let mut buf = vec![[0.0f32; 2]; 12_000];
        // Feed a short impulse burst
        for frame in buf.iter_mut().take(32) {
            *frame = [0.8, 0.8];
        }
        rev.process_block(&mut buf);

        // Check tail energy in early tail (2000..5000) vs late tail (8000..11000)
        let energy = |slice: &[[f32; 2]]| -> f32 {
            slice.iter().map(|&[l, r]| l * l + r * r).sum::<f32>() / (slice.len() as f32)
        };
        let early = energy(&buf[2_000..5_000]);
        let late = energy(&buf[8_000..11_000]);
        assert!(
            early > 1e-4,
            "reverb should produce audible tail energy (early={})",
            early
        );
        assert!(
            late < early,
            "reverb tail should decay over time (early={}, late={})",
            early,
            late
        );

        // Stereo decorrelation: L and R tails should differ due to +23 sample spread
        let lr_diff: f32 = buf[2_000..6_000]
            .iter()
            .map(|&[l, r]| (l - r).abs())
            .sum();
        assert!(
            lr_diff > 1.0,
            "stereo reverb channels should be decorrelated (lr_diff={})",
            lr_diff
        );
    }
}
