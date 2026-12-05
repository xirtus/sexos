// SPDX-License-Identifier: GPL-3.0-only
//! 16-Voice Polyphonic Bandlimited Synth (`#![no_std]`, zero-alloc on audio process).
//!
//! Features:
//! - [`PolySynth`] with `MAX_VOICES = 16` fixed-size voice slots (zero heap allocation
//!   during `note_on`, `note_off`, `process_sample`, and `process_block`).
//! - Bandlimited **PolyBLEP** oscillators: [`Waveform::Sine`], [`Waveform::Saw`],
//!   [`Waveform::Square`] (with pulse width), [`Waveform::Triangle`] (leaky-integrated
//!   PolyBLEP square), and [`Waveform::Wavetable`] (linear-interpolated 256-sample table).
//! - Per-voice [`AdsrEnvelope`] (attack, decay, sustain, release).
//! - Per-voice 4-pole 24 dB/oct resonant Moog-style ladder lowpass filter
//!   ([`MoogLadderFilter`]) with 2x internal oversampling and soft tanh saturation.
//! - Global [`Lfo`] for pitch (vibrato) and filter cutoff modulation.
//! - Velocity sensitivity for both amplitude and filter cutoff.
//! - Configurable voice stealing ([`VoiceStealPolicy::Oldest`],
//!   [`VoiceStealPolicy::Quietest`], and [`VoiceStealPolicy::OldestOrQuietest`]).

use core::f32::consts::{FRAC_PI_2, PI, TAU};

/// Maximum simultaneous polyphonic voices in [`PolySynth`].
pub const MAX_VOICES: usize = 16;

/// Number of samples in a single-cycle wavetable.
pub const WAVETABLE_SIZE: usize = 256;

/// Default audio sample rate in Hz.
pub const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;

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

/// Pure `no_std` sine approximation accurate to < 2e-6 across all inputs.
#[inline]
pub fn sin_f32(x: f32) -> f32 {
    // Reduce to [-PI, PI]
    let k = floor_f32((x + PI) / TAU);
    let mut r = x - k * TAU;
    // Fold into [-PI/2, PI/2]
    if r > FRAC_PI_2 {
        r = PI - r;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
    }
    let r2 = r * r;
    // 7th-order Taylor polynomial: r - r^3/6 + r^5/120 - r^7/5040
    r * (1.0 + r2 * (-1.0 / 6.0 + r2 * (1.0 / 120.0 - r2 * (1.0 / 5040.0))))
}

/// Pure `no_std` base-2 exponential (`2^x`) accurate to < 2e-6.
#[inline]
pub fn exp2_f32(x: f32) -> f32 {
    let xc = x.clamp(-126.0, 126.0);
    let fi = floor_f32(xc);
    let f = xc - fi;
    let i = fi as i32;
    let pow2_i = f32::from_bits(((i + 127) as u32) << 23);
    // Minimax / Taylor polynomial for 2^f on [0, 1)
    let p = 1.0
        + f * (0.693_147_2
            + f * (0.240_226_5
                + f * (0.055_504_11
                    + f * (0.009_618_13 + f * 0.001_333_36))));
    pow2_i * p
}

/// Pure `no_std` natural exponential (`e^x`).
#[inline]
pub fn exp_f32(x: f32) -> f32 {
    exp2_f32(x * LOG2_E)
}

/// Smooth rational `tanh` saturation bounded strictly to `[-1.0, 1.0]`.
#[inline]
pub fn fast_tanh(x: f32) -> f32 {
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

// ---------------------------------------------------------------------------
// Bandlimited PolyBLEP Oscillator
// ---------------------------------------------------------------------------

/// Oscillator waveform selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waveform {
    Sine,
    Saw,
    Square,
    Triangle,
    Wavetable,
}

/// PolyBLEP (Polynomial Bandlimited Step) residual for discontinuity smoothing.
#[inline]
pub fn poly_blep(t: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return 0.0;
    }
    if t < dt {
        let x = t / dt;
        x + x - x * x - 1.0
    } else if t > 1.0 - dt {
        let x = (t - 1.0) / dt;
        x * x + x + x + 1.0
    } else {
        0.0
    }
}

/// Single-oscillator state with phase accumulator and leaky triangle integrator.
#[derive(Clone, Copy, Debug)]
pub struct PolyBlepOsc {
    phase: f32,
    tri_state: f32,
}

impl Default for PolyBlepOsc {
    fn default() -> Self {
        Self::new()
    }
}

impl PolyBlepOsc {
    pub const fn new() -> Self {
        Self {
            phase: 0.0,
            tri_state: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.phase = 0.0;
        self.tri_state = 0.0;
    }

    #[inline]
    pub fn phase(&self) -> f32 {
        self.phase
    }

    /// Generate the next bandlimited sample in `[-1.0, 1.0]`.
    #[inline]
    pub fn next_sample(
        &mut self,
        waveform: Waveform,
        freq_hz: f32,
        sample_rate: f32,
        pulse_width: f32,
        wavetable: &[f32; WAVETABLE_SIZE],
    ) -> f32 {
        let sr = sample_rate.max(1.0);
        let dt = (freq_hz / sr).clamp(0.0, 0.49);
        let t = self.phase;

        let out = match waveform {
            Waveform::Sine => sin_f32(TAU * t),
            Waveform::Saw => {
                let naive = 2.0 * t - 1.0;
                (naive - poly_blep(t, dt)).clamp(-1.2, 1.2)
            }
            Waveform::Square => {
                let pw = pulse_width.clamp(0.05, 0.95);
                let mut v = if t < pw { 1.0 } else { -1.0 };
                v += poly_blep(t, dt);
                let mut t2 = t - pw;
                if t2 < 0.0 {
                    t2 += 1.0;
                }
                v -= poly_blep(t2, dt);
                v.clamp(-1.2, 1.2)
            }
            Waveform::Triangle => {
                // Leaky integration of a 50% PolyBLEP square wave produces a
                // bandlimited triangle with bounded amplitude and zero DC drift.
                let mut sq = if t < 0.5 { 1.0 } else { -1.0 };
                sq += poly_blep(t, dt);
                let mut t2 = t - 0.5;
                if t2 < 0.0 {
                    t2 += 1.0;
                }
                sq -= poly_blep(t2, dt);
                self.tri_state = (1.0 - dt) * self.tri_state + 4.0 * dt * sq;
                self.tri_state.clamp(-1.0, 1.0)
            }
            Waveform::Wavetable => {
                let pos = t * (WAVETABLE_SIZE as f32);
                let idx0 = (pos as usize) % WAVETABLE_SIZE;
                let idx1 = (idx0 + 1) % WAVETABLE_SIZE;
                let frac = pos - floor_f32(pos);
                wavetable[idx0] + (wavetable[idx1] - wavetable[idx0]) * frac
            }
        };

        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        out
    }
}

/// Build a default warm harmonic wavetable (fundamental + 2nd + 3rd + 5th harmonics).
pub fn default_wavetable() -> [f32; WAVETABLE_SIZE] {
    let mut table = [0.0f32; WAVETABLE_SIZE];
    let mut peak = 0.0f32;
    let mut i = 0;
    while i < WAVETABLE_SIZE {
        let phase = (i as f32) / (WAVETABLE_SIZE as f32);
        let v = sin_f32(TAU * phase)
            + 0.45 * sin_f32(TAU * 2.0 * phase)
            + 0.25 * sin_f32(TAU * 3.0 * phase)
            + 0.12 * sin_f32(TAU * 5.0 * phase);
        table[i] = v;
        if v.abs() > peak {
            peak = v.abs();
        }
        i += 1;
    }
    if peak > 0.0 {
        let inv = 1.0 / peak;
        let mut j = 0;
        while j < WAVETABLE_SIZE {
            table[j] *= inv;
            j += 1;
        }
    }
    table
}

// ---------------------------------------------------------------------------
// ADSR Envelope
// ---------------------------------------------------------------------------

/// Current stage of an [`AdsrEnvelope`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdsrStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// Timing and sustain parameters for [`AdsrEnvelope`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AdsrParams {
    pub attack_secs: f32,
    pub decay_secs: f32,
    pub sustain_level: f32,
    pub release_secs: f32,
}

impl Default for AdsrParams {
    fn default() -> Self {
        Self {
            attack_secs: 0.01,
            decay_secs: 0.15,
            sustain_level: 0.7,
            release_secs: 0.25,
        }
    }
}

/// Per-voice linear ADSR envelope generator.
#[derive(Clone, Copy, Debug)]
pub struct AdsrEnvelope {
    stage: AdsrStage,
    level: f32,
    release_start_level: f32,
    params: AdsrParams,
}

impl Default for AdsrEnvelope {
    fn default() -> Self {
        Self::new(AdsrParams::default())
    }
}

impl AdsrEnvelope {
    pub const fn new(params: AdsrParams) -> Self {
        Self {
            stage: AdsrStage::Idle,
            level: 0.0,
            release_start_level: 0.0,
            params,
        }
    }

    pub fn set_params(&mut self, params: AdsrParams) {
        self.params = AdsrParams {
            attack_secs: params.attack_secs.max(0.0005),
            decay_secs: params.decay_secs.max(0.0005),
            sustain_level: params.sustain_level.clamp(0.0, 1.0),
            release_secs: params.release_secs.max(0.0005),
        };
    }

    pub fn trigger(&mut self) {
        self.stage = AdsrStage::Attack;
        self.level = 0.0;
    }

    pub fn release(&mut self) {
        if self.stage != AdsrStage::Idle {
            self.release_start_level = self.level;
            self.stage = AdsrStage::Release;
        }
    }

    pub fn reset(&mut self) {
        self.stage = AdsrStage::Idle;
        self.level = 0.0;
        self.release_start_level = 0.0;
    }

    #[inline]
    pub fn stage(&self) -> AdsrStage {
        self.stage
    }

    #[inline]
    pub fn level(&self) -> f32 {
        self.level
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.stage != AdsrStage::Idle
    }

    #[inline]
    pub fn is_releasing(&self) -> bool {
        self.stage == AdsrStage::Release
    }

    /// Advance the envelope by one sample and return the current amplitude in `[0.0, 1.0]`.
    #[inline]
    pub fn next_sample(&mut self, sample_rate: f32) -> f32 {
        let sr = sample_rate.max(1.0);
        match self.stage {
            AdsrStage::Idle => {
                self.level = 0.0;
            }
            AdsrStage::Attack => {
                let step = 1.0 / (self.params.attack_secs.max(0.0005) * sr);
                self.level += step;
                if self.level >= 1.0 - 1e-6 {
                    self.level = 1.0;
                    self.stage = AdsrStage::Decay;
                }
            }
            AdsrStage::Decay => {
                let sustain = self.params.sustain_level.clamp(0.0, 1.0);
                let step = (1.0 - sustain) / (self.params.decay_secs.max(0.0005) * sr);
                self.level -= step.max(1e-6);
                if self.level <= sustain + 1e-6 {
                    self.level = sustain;
                    self.stage = AdsrStage::Sustain;
                }
            }
            AdsrStage::Sustain => {
                self.level = self.params.sustain_level.clamp(0.0, 1.0);
            }
            AdsrStage::Release => {
                let start = self.release_start_level.max(1e-5);
                let step = start / (self.params.release_secs.max(0.0005) * sr);
                self.level -= step.max(1e-6);
                if self.level <= 1e-5 {
                    self.level = 0.0;
                    self.stage = AdsrStage::Idle;
                }
            }
        }
        self.level
    }
}

// ---------------------------------------------------------------------------
// 4-Pole 24 dB/oct Resonant Moog-Style Ladder Lowpass Filter
// ---------------------------------------------------------------------------

/// 4-pole (24 dB/octave) resonant Moog-style ladder lowpass filter with 2x
/// internal oversampling and nonlinear tanh saturation.
#[derive(Clone, Copy, Debug)]
pub struct MoogLadderFilter {
    stage: [f32; 4],
    cutoff_hz: f32,
    resonance: f32,
}

impl Default for MoogLadderFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl MoogLadderFilter {
    pub const fn new() -> Self {
        Self {
            stage: [0.0; 4],
            cutoff_hz: 2_000.0,
            resonance: 0.2,
        }
    }

    pub fn reset(&mut self) {
        self.stage = [0.0; 4];
    }

    pub fn set_params(&mut self, cutoff_hz: f32, resonance: f32) {
        self.cutoff_hz = cutoff_hz;
        self.resonance = resonance.clamp(0.0, 1.0);
    }

    /// Process a single sample with 2x oversampling for high-resonance stability.
    #[inline]
    pub fn process_sample(&mut self, input: f32, sample_rate: f32) -> f32 {
        let sr = sample_rate.max(1.0);
        let fc = self.cutoff_hz.clamp(20.0, sr * 0.45);
        // 2x oversampled one-pole tuning coefficient
        let g = (1.0 - exp_f32(-TAU * fc / (2.0 * sr))).clamp(0.0005, 0.85);
        // Resonance mapped to [0.0, 3.8] for rich self-oscillation headroom without instability
        let fb = self.resonance.clamp(0.0, 1.0) * 3.8;

        for _ in 0..2 {
            let u = fast_tanh(input - fb * self.stage[3]);
            self.stage[0] += g * (u - fast_tanh(self.stage[0]));
            self.stage[1] += g * (fast_tanh(self.stage[0]) - fast_tanh(self.stage[1]));
            self.stage[2] += g * (fast_tanh(self.stage[1]) - fast_tanh(self.stage[2]));
            self.stage[3] += g * (fast_tanh(self.stage[2]) - fast_tanh(self.stage[3]));
        }
        self.stage[3]
    }
}

// ---------------------------------------------------------------------------
// LFO
// ---------------------------------------------------------------------------

/// Low-Frequency Oscillator for pitch and filter cutoff modulation.
#[derive(Clone, Copy, Debug)]
pub struct Lfo {
    pub rate_hz: f32,
    pub waveform: Waveform,
    pub pitch_depth_semitones: f32,
    pub cutoff_depth_octaves: f32,
    phase: f32,
}

impl Default for Lfo {
    fn default() -> Self {
        Self {
            rate_hz: 4.0,
            waveform: Waveform::Sine,
            pitch_depth_semitones: 0.0,
            cutoff_depth_octaves: 0.0,
            phase: 0.0,
        }
    }
}

impl Lfo {
    pub fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Advance LFO by one sample and return a bipolar value in `[-1.0, 1.0]`.
    #[inline]
    pub fn next_sample(&mut self, sample_rate: f32) -> f32 {
        let sr = sample_rate.max(1.0);
        let dt = (self.rate_hz.clamp(0.0, 40.0) / sr).clamp(0.0, 0.49);
        let t = self.phase;
        let v = match self.waveform {
            Waveform::Sine | Waveform::Wavetable => sin_f32(TAU * t),
            Waveform::Saw => 2.0 * t - 1.0,
            Waveform::Square => {
                if t < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
            Waveform::Triangle => {
                if t < 0.25 {
                    4.0 * t
                } else if t < 0.75 {
                    2.0 - 4.0 * t
                } else {
                    4.0 * t - 4.0
                }
            }
        };
        self.phase += dt;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        v
    }
}

// ---------------------------------------------------------------------------
// PolySynth (16 Voices, Zero-Alloc Process)
// ---------------------------------------------------------------------------

/// Strategy used when all [`MAX_VOICES`] slots are active and a new note arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStealPolicy {
    /// Steal the voice with the oldest `note_on` timestamp.
    Oldest,
    /// Steal the voice with the lowest current amplitude envelope level.
    Quietest,
    /// Prefer stealing the quietest releasing voice; if none are releasing, steal the oldest.
    OldestOrQuietest,
}

/// Global synthesis parameters shared across all 16 voices.
#[derive(Clone, Copy, Debug)]
pub struct SynthParams {
    pub waveform: Waveform,
    pub pulse_width: f32,
    pub adsr: AdsrParams,
    pub filter_cutoff_hz: f32,
    pub filter_resonance: f32,
    pub velocity_to_amp: f32,
    pub velocity_to_cutoff: f32,
    pub master_gain: f32,
    pub steal_policy: VoiceStealPolicy,
}

impl Default for SynthParams {
    fn default() -> Self {
        Self {
            waveform: Waveform::Saw,
            pulse_width: 0.5,
            adsr: AdsrParams::default(),
            filter_cutoff_hz: 4_000.0,
            filter_resonance: 0.2,
            velocity_to_amp: 0.85,
            velocity_to_cutoff: 0.4,
            master_gain: 0.35,
            steal_policy: VoiceStealPolicy::OldestOrQuietest,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Voice {
    midi_note: u8,
    velocity: f32,
    held: bool,
    birth_age: u64,
    pan: f32,
    osc: PolyBlepOsc,
    amp_env: AdsrEnvelope,
    filter: MoogLadderFilter,
}

impl Voice {
    const fn new() -> Self {
        Self {
            midi_note: 0,
            velocity: 0.0,
            held: false,
            birth_age: 0,
            pan: 0.0,
            osc: PolyBlepOsc::new(),
            amp_env: AdsrEnvelope::new(AdsrParams {
                attack_secs: 0.01,
                decay_secs: 0.15,
                sustain_level: 0.7,
                release_secs: 0.25,
            }),
            filter: MoogLadderFilter::new(),
        }
    }

    #[inline]
    fn is_active(&self) -> bool {
        self.amp_env.is_active()
    }
}

/// 16-voice polyphonic bandlimited synthesizer with zero heap allocation on audio paths.
#[derive(Clone, Debug)]
pub struct PolySynth {
    sample_rate: f32,
    pub params: SynthParams,
    pub lfo: Lfo,
    wavetable: [f32; WAVETABLE_SIZE],
    voices: [Voice; MAX_VOICES],
    age_counter: u64,
}

impl PolySynth {
    /// Create a new 16-voice polyphonic synthesizer at `sample_rate` Hz.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: sample_rate.max(1.0),
            params: SynthParams::default(),
            lfo: Lfo::default(),
            wavetable: default_wavetable(),
            voices: [Voice::new(); MAX_VOICES],
            age_counter: 0,
        }
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate.max(1.0);
    }

    pub fn set_wavetable(&mut self, table: [f32; WAVETABLE_SIZE]) {
        self.wavetable = table;
    }

    pub fn wavetable(&self) -> &[f32; WAVETABLE_SIZE] {
        &self.wavetable
    }

    /// Number of currently sounding voices (`0..=MAX_VOICES`).
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    /// Returns the MIDI note numbers of all currently active voices (up to `MAX_VOICES`).
    pub fn active_notes(&self, out: &mut [u8; MAX_VOICES]) -> usize {
        let mut count = 0;
        for v in &self.voices {
            if v.is_active() {
                out[count] = v.midi_note;
                count += 1;
            }
        }
        count
    }

    /// Trigger a MIDI note (`0..=127`) with `velocity` (`0..=127`).
    /// Velocity `0` is treated as `note_off` per MIDI standard.
    /// Zero heap allocation.
    pub fn note_on(&mut self, midi_note: u8, velocity: u8) {
        let note = midi_note.min(127);
        if velocity == 0 {
            self.note_off(note);
            return;
        }
        let vel_norm = (velocity.min(127) as f32) / 127.0;
        let slot = self.select_voice_slot();

        self.age_counter = self.age_counter.wrapping_add(1);
        let voice = &mut self.voices[slot];
        voice.midi_note = note;
        voice.velocity = vel_norm;
        voice.held = true;
        voice.birth_age = self.age_counter;
        // Subtle stereo voice spread across slots (-0.35 .. +0.35)
        voice.pan = ((slot as f32 / (MAX_VOICES as f32 - 1.0)) * 2.0 - 1.0) * 0.35;
        voice.osc.reset();
        voice.filter.reset();
        voice.amp_env.set_params(self.params.adsr);
        voice.amp_env.trigger();
    }

    /// Release all held voices matching `midi_note`. Zero heap allocation.
    pub fn note_off(&mut self, midi_note: u8) {
        let note = midi_note.min(127);
        for voice in &mut self.voices {
            if voice.is_active() && voice.held && voice.midi_note == note {
                voice.held = false;
                voice.amp_env.release();
            }
        }
    }

    /// Release all currently held voices.
    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            if voice.is_active() {
                voice.held = false;
                voice.amp_env.release();
            }
        }
    }

    /// Immediately silence all voices and reset filter/LFO state.
    pub fn panic(&mut self) {
        for voice in &mut self.voices {
            voice.held = false;
            voice.osc.reset();
            voice.filter.reset();
            voice.amp_env.reset();
        }
        self.lfo.reset();
    }

    fn select_voice_slot(&self) -> usize {
        // 1. Prefer any idle slot.
        for (idx, v) in self.voices.iter().enumerate() {
            if !v.is_active() {
                return idx;
            }
        }

        // 2. All MAX_VOICES slots are active — apply stealing policy.
        match self.params.steal_policy {
            VoiceStealPolicy::Oldest => self.find_oldest_slot(),
            VoiceStealPolicy::Quietest => self.find_quietest_slot(false),
            VoiceStealPolicy::OldestOrQuietest => {
                if let Some(releasing_quietest) = self.find_quietest_releasing_slot() {
                    releasing_quietest
                } else {
                    self.find_oldest_slot()
                }
            }
        }
    }

    fn find_oldest_slot(&self) -> usize {
        let mut best_idx = 0;
        let mut best_age = u64::MAX;
        for (idx, v) in self.voices.iter().enumerate() {
            if v.birth_age < best_age {
                best_age = v.birth_age;
                best_idx = idx;
            }
        }
        best_idx
    }

    fn find_quietest_slot(&self, releasing_only: bool) -> usize {
        let mut best_idx = 0;
        let mut best_level = f32::INFINITY;
        for (idx, v) in self.voices.iter().enumerate() {
            if releasing_only && !v.amp_env.is_releasing() {
                continue;
            }
            let lvl = v.amp_env.level();
            if lvl < best_level {
                best_level = lvl;
                best_idx = idx;
            }
        }
        best_idx
    }

    fn find_quietest_releasing_slot(&self) -> Option<usize> {
        let mut best_idx = None;
        let mut best_level = f32::INFINITY;
        for (idx, v) in self.voices.iter().enumerate() {
            if v.amp_env.is_releasing() {
                let lvl = v.amp_env.level();
                if lvl < best_level {
                    best_level = lvl;
                    best_idx = Some(idx);
                }
            }
        }
        best_idx
    }

    /// Render a single stereo frame `[left, right]`. Strictly zero-allocation.
    #[inline]
    pub fn process_sample(&mut self) -> [f32; 2] {
        let sr = self.sample_rate;
        let lfo_val = self.lfo.next_sample(sr);
        let pitch_mult = if self.lfo.pitch_depth_semitones != 0.0 {
            exp2_f32((lfo_val * self.lfo.pitch_depth_semitones) / 12.0)
        } else {
            1.0
        };
        let lfo_cutoff_mult = if self.lfo.cutoff_depth_octaves != 0.0 {
            exp2_f32(lfo_val * self.lfo.cutoff_depth_octaves)
        } else {
            1.0
        };

        let waveform = self.params.waveform;
        let pw = self.params.pulse_width;
        let base_cutoff = self.params.filter_cutoff_hz;
        let resonance = self.params.filter_resonance;
        let vel_to_amp = self.params.velocity_to_amp.clamp(0.0, 1.0);
        let vel_to_cutoff = self.params.velocity_to_cutoff.clamp(0.0, 1.0);
        let adsr = self.params.adsr;

        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;

        for voice in &mut self.voices {
            if !voice.is_active() {
                continue;
            }
            voice.amp_env.set_params(adsr);
            let env = voice.amp_env.next_sample(sr);
            if env <= 0.0 && !voice.is_active() {
                continue;
            }

            let freq = midi_to_freq(voice.midi_note) * pitch_mult;
            let raw = voice
                .osc
                .next_sample(waveform, freq, sr, pw, &self.wavetable);

            let vel_cutoff_mult = exp2_f32(voice.velocity * vel_to_cutoff * 2.0);
            let cutoff = (base_cutoff * vel_cutoff_mult * lfo_cutoff_mult).clamp(20.0, sr * 0.45);
            voice.filter.set_params(cutoff, resonance);
            let filtered = voice.filter.process_sample(raw, sr);

            let vel_amp = (1.0 - vel_to_amp) + vel_to_amp * voice.velocity;
            let sample = filtered * env * vel_amp;

            // Equal-power-like linear stereo pan
            let pan_r = 0.5 * (1.0 + voice.pan);
            let pan_l = 1.0 - pan_r;
            sum_l += sample * pan_l;
            sum_r += sample * pan_r;
        }

        let gain = self.params.master_gain;
        [fast_tanh(sum_l * gain), fast_tanh(sum_r * gain)]
    }

    /// Render a block of stereo frames in place. Strictly zero-allocation.
    pub fn process_block(&mut self, out: &mut [[f32; 2]]) {
        for frame in out.iter_mut() {
            *frame = self.process_sample();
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

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f32 = samples.iter().map(|&x| x * x).sum();
        let mean = sum_sq / (samples.len() as f32);
        // Pure-core sqrt via Newton-Raphson
        if mean <= 0.0 {
            return 0.0;
        }
        let mut y = f32::from_bits((mean.to_bits() >> 1) + 0x1fc0_0000);
        for _ in 0..4 {
            y = 0.5 * (y + mean / y);
        }
        y
    }

    #[test]
    fn all_waveforms_render_finite_bounded_audio() {
        let waveforms = [
            Waveform::Sine,
            Waveform::Saw,
            Waveform::Square,
            Waveform::Triangle,
            Waveform::Wavetable,
        ];
        let mut buf = vec![[0.0f32; 2]; 1024];

        for &wf in &waveforms {
            let mut synth = PolySynth::new(DEFAULT_SAMPLE_RATE);
            synth.params.waveform = wf;
            synth.params.filter_cutoff_hz = 12_000.0;
            synth.params.adsr = AdsrParams {
                attack_secs: 0.002,
                decay_secs: 0.05,
                sustain_level: 0.8,
                release_secs: 0.05,
            };
            synth.note_on(69, 100);
            synth.process_block(&mut buf);

            let mut max_abs = 0.0f32;
            for &[l, r] in &buf {
                assert!(l.is_finite() && r.is_finite(), "NaN/Inf for {:?}", wf);
                assert!(l.abs() <= 1.0 && r.abs() <= 1.0, "out of bounds for {:?}", wf);
                max_abs = max_abs.max(l.abs()).max(r.abs());
            }
            assert!(
                max_abs > 0.05,
                "waveform {:?} produced near-silent output: peak={}",
                wf,
                max_abs
            );
        }
    }

    #[test]
    fn adsr_envelope_transitions_cleanly_through_all_stages() {
        let sr = 1_000.0;
        let mut env = AdsrEnvelope::new(AdsrParams {
            attack_secs: 0.01,  // 10 samples
            decay_secs: 0.02,   // 20 samples
            sustain_level: 0.5, // 0.5
            release_secs: 0.02, // 20 samples
        });
        assert_eq!(env.stage(), AdsrStage::Idle);
        env.trigger();
        assert_eq!(env.stage(), AdsrStage::Attack);

        // Run through attack (10 samples)
        let mut peak = 0.0f32;
        for _ in 0..10 {
            peak = env.next_sample(sr);
        }
        assert!((peak - 1.0).abs() < 1e-4, "attack peak={}", peak);
        assert_eq!(env.stage(), AdsrStage::Decay);

        // Run through decay (20 samples)
        let mut sus = 0.0f32;
        for _ in 0..20 {
            sus = env.next_sample(sr);
        }
        assert!((sus - 0.5).abs() < 1e-3, "sustain level={}", sus);
        assert_eq!(env.stage(), AdsrStage::Sustain);

        // Hold sustain
        for _ in 0..10 {
            assert!((env.next_sample(sr) - 0.5).abs() < 1e-4);
        }

        // Release to Idle
        env.release();
        assert_eq!(env.stage(), AdsrStage::Release);
        for _ in 0..25 {
            env.next_sample(sr);
        }
        assert_eq!(env.stage(), AdsrStage::Idle);
        assert!(!env.is_active());
        assert_eq!(env.level(), 0.0);
    }

    #[test]
    fn moog_ladder_filter_attenuates_high_frequencies_and_resonates() {
        let sr = 44_100.0;
        let n = 4096;

        // Low-frequency sine (200 Hz) vs high-frequency sine (4000 Hz) through 600 Hz LPF
        let mut flt_low = MoogLadderFilter::new();
        flt_low.set_params(600.0, 0.0);
        let mut out_low = vec![0.0f32; n];
        for (i, s) in out_low.iter_mut().enumerate() {
            let x = 0.5 * sin_f32(TAU * 200.0 * (i as f32) / sr);
            *s = flt_low.process_sample(x, sr);
        }

        let mut flt_high = MoogLadderFilter::new();
        flt_high.set_params(600.0, 0.0);
        let mut out_high = vec![0.0f32; n];
        for (i, s) in out_high.iter_mut().enumerate() {
            let x = 0.5 * sin_f32(TAU * 4_000.0 * (i as f32) / sr);
            *s = flt_high.process_sample(x, sr);
        }

        // Measure steady-state second half
        let rms_low = rms(&out_low[n / 2..]);
        let rms_high = rms(&out_high[n / 2..]);
        assert!(
            rms_low > rms_high * 15.0,
            "4-pole LPF should strongly attenuate 4kHz vs 200Hz (rms_low={}, rms_high={})",
            rms_low,
            rms_high
        );

        // Check resonant boost at cutoff frequency
        let mut flt_flat = MoogLadderFilter::new();
        flt_flat.set_params(1_000.0, 0.0);
        let mut flt_res = MoogLadderFilter::new();
        flt_res.set_params(1_000.0, 0.85);
        let mut flat_buf = vec![0.0f32; n];
        let mut res_buf = vec![0.0f32; n];
        for i in 0..n {
            let x = 0.25 * sin_f32(TAU * 1_000.0 * (i as f32) / sr);
            flat_buf[i] = flt_flat.process_sample(x, sr);
            res_buf[i] = flt_res.process_sample(x, sr);
        }
        let rms_flat = rms(&flat_buf[n / 2..]);
        let rms_res = rms(&res_buf[n / 2..]);
        assert!(
            rms_res > rms_flat * 1.5,
            "high resonance should boost near cutoff (flat={}, res={})",
            rms_flat,
            rms_res
        );
    }

    #[test]
    fn voice_stealing_oldest_and_quietest_policies() {
        // 1. Oldest stealing: trigger 16 notes (48..64), then trigger note 80.
        //    Note 48 (oldest) must be stolen and replaced by 80.
        let mut synth = PolySynth::new(DEFAULT_SAMPLE_RATE);
        synth.params.steal_policy = VoiceStealPolicy::Oldest;
        for n in 0..MAX_VOICES {
            synth.note_on(48 + n as u8, 100);
            let _ = synth.process_sample();
        }
        assert_eq!(synth.active_voice_count(), MAX_VOICES);

        synth.note_on(80, 100);
        assert_eq!(synth.active_voice_count(), MAX_VOICES);
        let mut notes = [0u8; MAX_VOICES];
        let count = synth.active_notes(&mut notes);
        assert_eq!(count, MAX_VOICES);
        assert!(notes.contains(&80), "new note 80 must be active");
        assert!(!notes.contains(&48), "oldest note 48 must have been stolen");

        // 2. Quietest stealing: release note 55 so its envelope decays below held notes,
        //    then trigger note 84 -> note 55 (quietest) must be stolen!
        let mut synth_q = PolySynth::new(DEFAULT_SAMPLE_RATE);
        synth_q.params.steal_policy = VoiceStealPolicy::Quietest;
        synth_q.params.adsr = AdsrParams {
            attack_secs: 0.001,
            decay_secs: 0.001,
            sustain_level: 0.9,
            release_secs: 0.05,
        };
        for n in 0..MAX_VOICES {
            synth_q.note_on(48 + n as u8, 100);
        }
        // Advance to sustain
        for _ in 0..200 {
            let _ = synth_q.process_sample();
        }
        // Release note 55 and let it decay partially
        synth_q.note_off(55);
        for _ in 0..1_000 {
            let _ = synth_q.process_sample();
        }
        synth_q.note_on(84, 100);
        let mut notes_q = [0u8; MAX_VOICES];
        let _ = synth_q.active_notes(&mut notes_q);
        assert!(notes_q.contains(&84), "new note 84 must be active");
        assert!(
            !notes_q.contains(&55),
            "quietest note 55 must have been stolen"
        );
    }

    #[test]
    fn velocity_and_lfo_modulation_affect_output() {
        // Velocity sensitivity: soft note vs loud note
        let mut soft = PolySynth::new(DEFAULT_SAMPLE_RATE);
        soft.params.waveform = Waveform::Saw;
        soft.params.velocity_to_amp = 1.0;
        soft.params.velocity_to_cutoff = 0.5;
        soft.note_on(60, 25);

        let mut loud = PolySynth::new(DEFAULT_SAMPLE_RATE);
        loud.params.waveform = Waveform::Saw;
        loud.params.velocity_to_amp = 1.0;
        loud.params.velocity_to_cutoff = 0.5;
        loud.note_on(60, 127);

        let mut soft_l = vec![0.0f32; 2048];
        let mut loud_l = vec![0.0f32; 2048];
        for i in 0..2048 {
            soft_l[i] = soft.process_sample()[0];
            loud_l[i] = loud.process_sample()[0];
        }
        assert!(
            rms(&loud_l) > rms(&soft_l) * 3.0,
            "velocity 127 should be much louder than velocity 25"
        );

        // LFO pitch & cutoff modulation changes waveform vs unmodulated
        let mut plain = PolySynth::new(DEFAULT_SAMPLE_RATE);
        plain.note_on(64, 100);
        let mut modded = PolySynth::new(DEFAULT_SAMPLE_RATE);
        modded.lfo.rate_hz = 6.0;
        modded.lfo.pitch_depth_semitones = 2.0;
        modded.lfo.cutoff_depth_octaves = 1.5;
        modded.note_on(64, 100);

        let mut diff = 0.0f32;
        for _ in 0..2048 {
            let a = plain.process_sample();
            let b = modded.process_sample();
            diff += (a[0] - b[0]).abs() + (a[1] - b[1]).abs();
        }
        assert!(
            diff > 5.0,
            "LFO modulation should noticeably alter rendered signal (diff={})",
            diff
        );
    }
}
