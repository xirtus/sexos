// SPDX-License-Identifier: GPL-3.0-only
//! On-device `#![no_std]` + `alloc` prosody predictor and Klatt-style parallel
//! 3-formant (`F1`/`F2`/`F3`) real-time 24 kHz PCM speech synthesizer.
//!
//! Designed for SexOS screen-reader accessibility and Splicy AI dubbing previews
//! with zero external runtime dependencies.

use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, LN_2, PI, TAU};

use crate::phoneme_g2p::{
    text_to_phonemes, PauseKind, Phoneme, PhonemeToken, STRESS_PRIMARY, STRESS_SECONDARY,
};

/// Output PCM sample rate in Hz (24 kHz).
pub const SAMPLE_RATE: u32 = 24_000;
/// Minimum supported speaking rate multiplier (`0.5×`).
pub const MIN_SPEAKING_RATE: f32 = 0.5;
/// Maximum supported speaking rate multiplier (`2.5×`).
pub const MAX_SPEAKING_RATE: f32 = 2.5;

// ---------------------------------------------------------------------------
// Pure-core math helpers (no libm / std dependency)
// ---------------------------------------------------------------------------

#[inline]
fn sin_f32(mut x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    // Range-reduce into [-PI, PI].
    let k = (x / TAU + if x >= 0.0 { 0.5 } else { -0.5 }) as i32;
    x -= (k as f32) * TAU;
    // Fold into [-PI/2, PI/2].
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0 - x2 * (1.0 / 6.0 - x2 * (1.0 / 120.0 - x2 * (1.0 / 5040.0))))
}

#[inline]
fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

#[inline]
fn exp_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return if x.is_sign_negative() { 0.0 } else { 1.0 };
    }
    let x = x.clamp(-80.0, 80.0);
    let kf = x / LN_2;
    let k = if kf >= 0.0 {
        (kf + 0.5) as i32
    } else {
        (kf - 0.5) as i32
    };
    let r = x - (k as f32) * LN_2;
    let poly = 1.0
        + r * (1.0
            + r * (0.5 + r * (1.0 / 6.0 + r * (1.0 / 24.0 + r * (1.0 / 120.0)))));
    let exp2_k = f32::from_bits(((k + 127) as u32) << 23);
    exp2_k * poly
}

#[inline]
fn tanh_f32(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    if x > 10.0 {
        return 1.0;
    }
    if x < -10.0 {
        return -1.0;
    }
    let e2x = exp_f32(2.0 * x);
    (e2x - 1.0) / (e2x + 1.0)
}

#[inline]
fn clamp_finite(v: f32, lo: f32, hi: f32, fallback: f32) -> f32 {
    if v.is_finite() {
        v.clamp(lo, hi)
    } else {
        fallback
    }
}

// ---------------------------------------------------------------------------
// Public voice, prosody, and engine types
// ---------------------------------------------------------------------------

/// Speaker timbre and pacing profile for [`TtsEngine`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoiceProfile {
    /// Baseline fundamental frequency (F0) in Hz (clamped to `65.0..=400.0`).
    pub base_pitch_hz: f32,
    /// Speaking rate multiplier (clamped to `0.5..=2.5`, where `1.0` is normal).
    pub speaking_rate: f32,
    /// Vocal-tract formant frequency scale factor (clamped to `0.75..=1.35`).
    pub formant_scale: f32,
    /// Aspiration / breathiness noise blend (clamped to `0.0..=0.5`).
    pub breathiness: f32,
    /// Output level scale (clamped to `0.0..=1.0`).
    pub gain: f32,
}

impl Default for VoiceProfile {
    fn default() -> Self {
        Self {
            base_pitch_hz: 155.0,
            speaking_rate: 1.0,
            formant_scale: 1.0,
            breathiness: 0.04,
            gain: 0.85,
        }
    }
}

impl VoiceProfile {
    /// Deeper masculine-leaning voice preset.
    pub const fn warm_baritone() -> Self {
        Self {
            base_pitch_hz: 112.0,
            speaking_rate: 1.0,
            formant_scale: 0.92,
            breathiness: 0.03,
            gain: 0.85,
        }
    }

    /// Brighter feminine-leaning voice preset.
    pub const fn bright_soprano() -> Self {
        Self {
            base_pitch_hz: 215.0,
            speaking_rate: 1.0,
            formant_scale: 1.12,
            breathiness: 0.05,
            gain: 0.85,
        }
    }

    /// Returns a copy with all fields clamped to safe, finite synthesis ranges.
    pub fn sanitized(&self) -> Self {
        Self {
            base_pitch_hz: clamp_finite(self.base_pitch_hz, 65.0, 400.0, 155.0),
            speaking_rate: clamp_finite(
                self.speaking_rate,
                MIN_SPEAKING_RATE,
                MAX_SPEAKING_RATE,
                1.0,
            ),
            formant_scale: clamp_finite(self.formant_scale, 0.75, 1.35, 1.0),
            breathiness: clamp_finite(self.breathiness, 0.0, 0.5, 0.04),
            gain: clamp_finite(self.gain, 0.0, 1.0, 0.85),
        }
    }
}

/// Predicted duration, F0 contour, and energy for a single phoneme segment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProsodyFrame {
    pub phoneme: Phoneme,
    /// Lexical stress (`0`, `1`, or `2`).
    pub stress: u8,
    /// Segment duration in milliseconds.
    pub duration_ms: f32,
    /// Fundamental frequency at segment onset (Hz).
    pub f0_start_hz: f32,
    /// Fundamental frequency at segment offset (Hz).
    pub f0_end_hz: f32,
    /// Target segment energy (`0.0..=1.0`).
    pub energy: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClauseKind {
    Declarative,
    Question,
    Exclamation,
    Continuation,
}

// ---------------------------------------------------------------------------
// Acoustic formant targets & Klatt 2-pole resonator
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct FormantTarget {
    f1: f32,
    b1: f32,
    f2: f32,
    b2: f32,
    f3: f32,
    b3: f32,
    voicing: f32,
    frication: f32,
    gain: f32,
    /// Relative weighting of F1/F2/F3 in the parallel bank.
    w1: f32,
    w2: f32,
    w3: f32,
}

impl FormantTarget {
    const fn vowel(f1: f32, f2: f32, f3: f32) -> Self {
        Self {
            f1,
            b1: 80.0,
            f2,
            b2: 110.0,
            f3,
            b3: 160.0,
            voicing: 1.0,
            frication: 0.0,
            gain: 0.90,
            w1: 1.0,
            w2: 0.55,
            w3: 0.25,
        }
    }

    const fn sonorant(f1: f32, b1: f32, f2: f32, b2: f32, f3: f32, b3: f32, gain: f32) -> Self {
        Self {
            f1,
            b1,
            f2,
            b2,
            f3,
            b3,
            voicing: 0.85,
            frication: 0.0,
            gain,
            w1: 0.9,
            w2: 0.45,
            w3: 0.20,
        }
    }

    const fn fricative(
        f1: f32,
        f2: f32,
        f3: f32,
        voicing: f32,
        frication: f32,
        gain: f32,
    ) -> Self {
        Self {
            f1,
            b1: 220.0,
            f2,
            b2: 320.0,
            f3,
            b3: 450.0,
            voicing,
            frication,
            gain,
            w1: 0.30,
            w2: 0.55,
            w3: 0.90,
        }
    }

    const fn stop(f1: f32, f2: f32, f3: f32, voicing: f32, frication: f32) -> Self {
        Self {
            f1,
            b1: 160.0,
            f2,
            b2: 240.0,
            f3,
            b3: 320.0,
            voicing,
            frication,
            gain: 0.45,
            w1: 0.55,
            w2: 0.50,
            w3: 0.40,
        }
    }

    const fn silence() -> Self {
        Self {
            f1: 500.0,
            b1: 120.0,
            f2: 1500.0,
            b2: 160.0,
            f3: 2500.0,
            b3: 200.0,
            voicing: 0.0,
            frication: 0.0,
            gain: 0.0,
            w1: 1.0,
            w2: 0.5,
            w3: 0.25,
        }
    }
}

fn formant_target_for(phoneme: Phoneme) -> FormantTarget {
    use Phoneme::*;
    match phoneme {
        // Vowels (classic Peterson-Barney / Klatt formant targets)
        AA => FormantTarget::vowel(730.0, 1090.0, 2440.0),
        AE => FormantTarget::vowel(660.0, 1720.0, 2410.0),
        AH => FormantTarget::vowel(520.0, 1190.0, 2390.0),
        AO => FormantTarget::vowel(570.0, 840.0, 2410.0),
        AW => FormantTarget::vowel(680.0, 1020.0, 2400.0),
        AY => FormantTarget::vowel(660.0, 1500.0, 2480.0),
        EH => FormantTarget::vowel(530.0, 1840.0, 2480.0),
        ER => FormantTarget::vowel(490.0, 1350.0, 1690.0),
        EY => FormantTarget::vowel(450.0, 2050.0, 2650.0),
        IH => FormantTarget::vowel(390.0, 1990.0, 2550.0),
        IY => FormantTarget::vowel(270.0, 2290.0, 3010.0),
        OW => FormantTarget::vowel(460.0, 920.0, 2380.0),
        OY => FormantTarget::vowel(500.0, 1180.0, 2450.0),
        UH => FormantTarget::vowel(440.0, 1020.0, 2240.0),
        UW => FormantTarget::vowel(300.0, 870.0, 2240.0),

        // Nasals & Liquids & Glides
        M => FormantTarget::sonorant(280.0, 100.0, 1050.0, 180.0, 2200.0, 240.0, 0.55),
        N => FormantTarget::sonorant(280.0, 100.0, 1500.0, 180.0, 2400.0, 240.0, 0.55),
        NG => FormantTarget::sonorant(280.0, 110.0, 1900.0, 200.0, 2500.0, 260.0, 0.52),
        L => FormantTarget::sonorant(360.0, 90.0, 1050.0, 140.0, 2650.0, 200.0, 0.70),
        R => FormantTarget::sonorant(420.0, 100.0, 1300.0, 140.0, 1650.0, 160.0, 0.72),
        W => FormantTarget::sonorant(310.0, 90.0, 760.0, 130.0, 2250.0, 200.0, 0.72),
        Y => FormantTarget::sonorant(280.0, 90.0, 2250.0, 130.0, 3000.0, 200.0, 0.72),

        // Fricatives
        S => FormantTarget::fricative(1200.0, 3400.0, 5600.0, 0.0, 0.75, 0.45),
        Z => FormantTarget::fricative(350.0, 3200.0, 5200.0, 0.55, 0.60, 0.50),
        SH => FormantTarget::fricative(900.0, 2400.0, 3600.0, 0.0, 0.75, 0.48),
        ZH => FormantTarget::fricative(350.0, 2300.0, 3400.0, 0.55, 0.55, 0.50),
        F => FormantTarget::fricative(800.0, 2200.0, 4400.0, 0.0, 0.50, 0.35),
        V => FormantTarget::fricative(320.0, 1400.0, 3600.0, 0.60, 0.35, 0.45),
        TH => FormantTarget::fricative(900.0, 2500.0, 4600.0, 0.0, 0.48, 0.35),
        DH => FormantTarget::fricative(320.0, 1600.0, 3800.0, 0.60, 0.32, 0.45),
        HH => FormantTarget::fricative(600.0, 1500.0, 2600.0, 0.0, 0.45, 0.35),

        // Stops & Affricates
        P => FormantTarget::stop(400.0, 1100.0, 2200.0, 0.0, 0.35),
        B => FormantTarget::stop(260.0, 1000.0, 2100.0, 0.55, 0.15),
        T => FormantTarget::stop(500.0, 1800.0, 3600.0, 0.0, 0.42),
        D => FormantTarget::stop(280.0, 1700.0, 2800.0, 0.55, 0.18),
        K => FormantTarget::stop(450.0, 1600.0, 2600.0, 0.0, 0.38),
        G => FormantTarget::stop(260.0, 1500.0, 2400.0, 0.55, 0.16),
        CH => FormantTarget::stop(600.0, 2400.0, 3700.0, 0.0, 0.55),
        JH => FormantTarget::stop(320.0, 2200.0, 3400.0, 0.50, 0.42),

        // Pauses
        Pause(_) => FormantTarget::silence(),
    }
}

fn base_duration_ms(phoneme: Phoneme) -> f32 {
    use Phoneme::*;
    match phoneme {
        Pause(PauseKind::Short) => 160.0,
        Pause(PauseKind::Period | PauseKind::Question | PauseKind::Exclamation) => 300.0,
        p if p.is_diphthong() => 135.0,
        p if p.is_vowel() => 100.0,
        S | SH | Z | ZH | F | V | TH | DH | HH => 82.0,
        CH | JH => 78.0,
        M | N | NG | L | R | W | Y => 68.0,
        P | B | T | D | K | G => 55.0,
        _ => 70.0,
    }
}

/// Klatt 2-pole digital resonator: `y[n] = a * x[n] + b * y[n-1] + c * y[n-2]`.
#[derive(Clone, Copy, Debug, Default)]
struct Resonator {
    y1: f32,
    y2: f32,
}

impl Resonator {
    #[inline]
    fn process(&mut self, input: f32, freq_hz: f32, bw_hz: f32, sample_rate: f32) -> f32 {
        let f = freq_hz.clamp(80.0, sample_rate * 0.45);
        let bw = bw_hz.clamp(40.0, 2400.0);
        let w = TAU * f / sample_rate;
        let r = exp_f32(-PI * bw / sample_rate);
        let c = -(r * r);
        let b = 2.0 * r * cos_f32(w);
        // Normalize resonator peak gain near unity so high-Q formants never clip.
        let a = (1.0 - r) * 2.0 * sin_f32(w).abs().max(0.05);
        let y = a * input + b * self.y1 + c * self.y2;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Deterministic xorshift32 white noise generator in `[-1.0, 1.0]`.
#[derive(Clone, Copy, Debug)]
struct NoiseGen {
    state: u32,
}

impl NoiseGen {
    const fn new(seed: u32) -> Self {
        Self {
            state: if seed == 0 { 0x6D2B_79F5 } else { seed },
        }
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.state = x;
        // Map u32 to [-1.0, 1.0]
        ((x as f32) / (u32::MAX as f32)) * 2.0 - 1.0
    }
}

/// $C^1$-smooth zero-mean differentiated Rosenberg glottal pulse.
#[inline]
fn glottal_pulse(phase: f32) -> f32 {
    const T_OPEN: f32 = 0.40;
    const T_CLOSE: f32 = 0.56;
    if phase < T_OPEN {
        let u = phase / T_OPEN;
        (PI / (2.0 * T_OPEN)) * sin_f32(PI * u) * 0.25
    } else if phase < T_CLOSE {
        let u = (phase - T_OPEN) / (T_CLOSE - T_OPEN);
        -(PI / (2.0 * (T_CLOSE - T_OPEN))) * sin_f32(PI * u) * 0.25
    } else {
        0.0
    }
}

// ---------------------------------------------------------------------------
// TTS Engine
// ---------------------------------------------------------------------------

/// On-device prosody planner and 24 kHz formant PCM synthesizer.
#[derive(Clone, Debug)]
pub struct TtsEngine {
    profile: VoiceProfile,
}

impl Default for TtsEngine {
    fn default() -> Self {
        Self::new(VoiceProfile::default())
    }
}

impl TtsEngine {
    /// Creates a new engine with the given [`VoiceProfile`] (automatically sanitized).
    pub fn new(profile: VoiceProfile) -> Self {
        Self {
            profile: profile.sanitized(),
        }
    }

    /// Returns the active sanitized [`VoiceProfile`].
    pub const fn profile(&self) -> VoiceProfile {
        self.profile
    }

    /// Replaces the active [`VoiceProfile`] (automatically sanitized).
    pub fn set_profile(&mut self, profile: VoiceProfile) {
        self.profile = profile.sanitized();
    }

    /// Predicts per-phoneme F0 pitch contours and durations scaled by `speaking_rate`.
    pub fn plan_prosody(&self, tokens: &[PhonemeToken]) -> Vec<ProsodyFrame> {
        if tokens.is_empty() {
            return Vec::new();
        }
        let profile = self.profile.sanitized();
        let base_f0 = profile.base_pitch_hz;
        let rate = profile.speaking_rate;

        let mut frames = Vec::with_capacity(tokens.len());
        let mut clause_start = 0usize;

        while clause_start < tokens.len() {
            let mut clause_end = clause_start;
            let mut clause_kind = ClauseKind::Declarative;
            while clause_end < tokens.len() {
                if let Phoneme::Pause(kind) = tokens[clause_end].phoneme {
                    clause_kind = match kind {
                        PauseKind::Question => ClauseKind::Question,
                        PauseKind::Exclamation => ClauseKind::Exclamation,
                        PauseKind::Short => ClauseKind::Continuation,
                        PauseKind::Period => ClauseKind::Declarative,
                    };
                    clause_end += 1;
                    break;
                }
                clause_end += 1;
            }

            let clause = &tokens[clause_start..clause_end];
            // Count non-pause speech segments in this clause for normalized position t in [0, 1].
            let speech_count = clause.iter().filter(|t| !t.phoneme.is_pause()).count();
            let last_speech_idx = clause.iter().rposition(|t| !t.phoneme.is_pause());

            let mut speech_pos = 0usize;
            for (local_idx, tok) in clause.iter().enumerate() {
                let mut dur = base_duration_ms(tok.phoneme);
                if tok.stress == STRESS_PRIMARY {
                    dur *= 1.20;
                } else if tok.stress == STRESS_SECONDARY {
                    dur *= 1.08;
                }
                if Some(local_idx) == last_speech_idx {
                    // Pre-pausal final lengthening
                    dur *= 1.15;
                }
                dur /= rate;

                if tok.phoneme.is_pause() {
                    frames.push(ProsodyFrame {
                        phoneme: tok.phoneme,
                        stress: tok.stress,
                        duration_ms: dur,
                        f0_start_hz: base_f0,
                        f0_end_hz: base_f0,
                        energy: 0.0,
                    });
                    continue;
                }

                let denom = speech_count.max(1) as f32;
                let t0 = (speech_pos as f32) / denom;
                let t1 = ((speech_pos + 1) as f32) / denom;
                speech_pos += 1;

                let contour_mul = |t: f32| -> f32 {
                    match clause_kind {
                        // Declarative fall: 1.06 -> 0.80
                        ClauseKind::Declarative => 1.06 - 0.26 * t,
                        // Question rise: slight dip then strong terminal rise up to 1.32
                        ClauseKind::Question => {
                            if t < 0.60 {
                                0.98 - 0.04 * (t / 0.60)
                            } else {
                                let u = (t - 0.60) / 0.40;
                                0.94 + 0.38 * u * u
                            }
                        }
                        // Exclamation: higher onset, energetic fall
                        ClauseKind::Exclamation => 1.14 - 0.22 * t,
                        // Continuation (comma): mild fall then gentle lift
                        ClauseKind::Continuation => {
                            if t < 0.75 {
                                1.04 - 0.10 * (t / 0.75)
                            } else {
                                let u = (t - 0.75) / 0.25;
                                0.94 + 0.12 * u
                            }
                        }
                    }
                };

                let stress_mul = match tok.stress {
                    STRESS_PRIMARY => 1.14,
                    STRESS_SECONDARY => 1.06,
                    _ => 1.0,
                };

                let f0_start_hz = (base_f0 * contour_mul(t0) * stress_mul).clamp(55.0, 500.0);
                let f0_end_hz = (base_f0 * contour_mul(t1) * stress_mul).clamp(55.0, 500.0);
                let energy = if tok.phoneme.is_vowel() {
                    match tok.stress {
                        STRESS_PRIMARY => 1.0,
                        STRESS_SECONDARY => 0.90,
                        _ => 0.80,
                    }
                } else if tok.phoneme.is_voiced() {
                    0.72
                } else {
                    0.62
                };

                frames.push(ProsodyFrame {
                    phoneme: tok.phoneme,
                    stress: tok.stress,
                    duration_ms: dur,
                    f0_start_hz,
                    f0_end_hz,
                    energy,
                });
            }

            clause_start = clause_end;
        }

        frames
    }

    /// Synthesizes 24 kHz mono `f32` PCM samples in `[-1.0, 1.0]` from [`ProsodyFrame`]s.
    pub fn synthesize_prosody(&self, frames: &[ProsodyFrame]) -> Vec<f32> {
        if frames.is_empty() {
            return Vec::new();
        }
        let profile = self.profile.sanitized();
        let fs = SAMPLE_RATE as f32;

        // Precompute exact sample count per frame.
        let mut frame_samples = Vec::with_capacity(frames.len());
        let mut total_samples = 0usize;
        for f in frames {
            let n = ((f.duration_ms * fs / 1000.0) + 0.5) as usize;
            let n = n.max(1);
            frame_samples.push(n);
            total_samples = total_samples.saturating_add(n);
        }

        let mut pcm = Vec::with_capacity(total_samples);
        let mut res1 = Resonator::default();
        let mut res2 = Resonator::default();
        let mut res3 = Resonator::default();
        let mut noise = NoiseGen::new(0x5E05_7751);

        // Smooth coarticulation state (~6 ms time constant).
        let smooth_alpha = 1.0 - exp_f32(-1.0 / (0.006 * fs));
        let first_tgt = formant_target_for(frames[0].phoneme);
        let mut cur_f1 = first_tgt.f1 * profile.formant_scale;
        let mut cur_b1 = first_tgt.b1;
        let mut cur_f2 = first_tgt.f2 * profile.formant_scale;
        let mut cur_b2 = first_tgt.b2;
        let mut cur_f3 = first_tgt.f3 * profile.formant_scale;
        let mut cur_b3 = first_tgt.b3;
        let mut cur_voicing = 0.0f32;
        let mut cur_frication = 0.0f32;
        let mut cur_gain = 0.0f32;
        let mut cur_w1 = first_tgt.w1;
        let mut cur_w2 = first_tgt.w2;
        let mut cur_w3 = first_tgt.w3;

        let mut glottal_phase = 0.0f32;
        let mut dc_x1 = 0.0f32;
        let mut dc_y1 = 0.0f32;
        let mut lp_y1 = 0.0f32;

        for (frame, &n_samples) in frames.iter().zip(frame_samples.iter()) {
            let tgt = formant_target_for(frame.phoneme);
            let tgt_f1 = tgt.f1 * profile.formant_scale;
            let tgt_f2 = tgt.f2 * profile.formant_scale;
            let tgt_f3 = tgt.f3 * profile.formant_scale;
            let tgt_gain = tgt.gain * frame.energy;

            let denom = (n_samples.saturating_sub(1)).max(1) as f32;
            for i in 0..n_samples {
                let u = (i as f32) / denom;
                let f0 = frame.f0_start_hz + (frame.f0_end_hz - frame.f0_start_hz) * u;

                // Smoothly interpolate acoustic parameters (prevents boundary clicks).
                cur_f1 += smooth_alpha * (tgt_f1 - cur_f1);
                cur_b1 += smooth_alpha * (tgt.b1 - cur_b1);
                cur_f2 += smooth_alpha * (tgt_f2 - cur_f2);
                cur_b2 += smooth_alpha * (tgt.b2 - cur_b2);
                cur_f3 += smooth_alpha * (tgt_f3 - cur_f3);
                cur_b3 += smooth_alpha * (tgt.b3 - cur_b3);
                cur_voicing += smooth_alpha * (tgt.voicing - cur_voicing);
                cur_frication += smooth_alpha * (tgt.frication - cur_frication);
                cur_gain += smooth_alpha * (tgt_gain - cur_gain);
                cur_w1 += smooth_alpha * (tgt.w1 - cur_w1);
                cur_w2 += smooth_alpha * (tgt.w2 - cur_w2);
                cur_w3 += smooth_alpha * (tgt.w3 - cur_w3);

                // Advance continuous glottal phase.
                glottal_phase += f0 / fs;
                if glottal_phase >= 1.0 {
                    glottal_phase -= (glottal_phase as u32) as f32;
                }

                let n_sample = noise.next_f32();
                let glottal = glottal_pulse(glottal_phase) + profile.breathiness * n_sample * 0.20;
                let exc = cur_voicing * glottal + cur_frication * n_sample * 0.22;

                // Klatt parallel 3-formant resonator bank.
                let y1 = res1.process(exc, cur_f1, cur_b1, fs);
                let y2 = res2.process(exc, cur_f2, cur_b2, fs);
                let y3 = res3.process(exc, cur_f3, cur_b3, fs);
                let raw = (cur_w1 * y1 + cur_w2 * y2 + cur_w3 * y3) * cur_gain;

                // DC-blocking filter + gentle 6.5 kHz low-pass smoothing for clean vocal timbre.
                let hp = raw - dc_x1 + 0.995 * dc_y1;
                dc_x1 = raw;
                dc_y1 = hp;
                lp_y1 += 0.55 * (hp - lp_y1);

                // Soft-limiting output stage guarantees bounded [-1.0, 1.0] finite samples.
                let out = tanh_f32(lp_y1 * profile.gain * 1.4);
                pcm.push(if out.is_finite() {
                    out.clamp(-1.0, 1.0)
                } else {
                    0.0
                });
            }
        }

        // Raised-cosine utterance fade-in (5 ms) and fade-out (8 ms) for click-free edges.
        let fade_in = ((0.005 * fs) as usize).min(pcm.len() / 2);
        for (i, s) in pcm.iter_mut().take(fade_in).enumerate() {
            let w = 0.5 * (1.0 - cos_f32(PI * (i as f32) / (fade_in.max(1) as f32)));
            *s *= w;
        }
        let fade_out = ((0.008 * fs) as usize).min(pcm.len() / 2);
        let start_out = pcm.len().saturating_sub(fade_out);
        for (i, s) in pcm[start_out..].iter_mut().enumerate() {
            let w = 0.5 * (1.0 + cos_f32(PI * (i as f32) / (fade_out.max(1) as f32)));
            *s *= w;
        }

        pcm
    }

    /// Full text-to-PCM pipeline: normalize -> G2P -> prosody -> 24 kHz `f32` PCM.
    pub fn synthesize_text(&self, text: &str) -> Vec<f32> {
        let tokens = text_to_phonemes(text);
        let frames = self.plan_prosody(&tokens);
        self.synthesize_prosody(&frames)
    }

    /// Full text-to-PCM pipeline quantized to signed 16-bit PCM (`i16`) at 24 kHz.
    pub fn synthesize_text_i16(&self, text: &str) -> Vec<i16> {
        self.synthesize_text(text)
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_rises_and_statement_falls_in_f0() {
        let engine = TtsEngine::default();

        let stmt_tokens = text_to_phonemes("Hello world.");
        let stmt_frames = engine.plan_prosody(&stmt_tokens);
        let stmt_voiced: Vec<&ProsodyFrame> = stmt_frames
            .iter()
            .filter(|f| !f.phoneme.is_pause())
            .collect();
        assert!(stmt_voiced.len() >= 4);
        // Declarative statement falls toward the end.
        assert!(
            stmt_voiced.last().unwrap().f0_end_hz < stmt_voiced.first().unwrap().f0_start_hz,
            "expected declarative fall: start={} end={}",
            stmt_voiced.first().unwrap().f0_start_hz,
            stmt_voiced.last().unwrap().f0_end_hz
        );

        let q_tokens = text_to_phonemes("Hello world?");
        let q_frames = engine.plan_prosody(&q_tokens);
        let q_voiced: Vec<&ProsodyFrame> = q_frames
            .iter()
            .filter(|f| !f.phoneme.is_pause())
            .collect();
        // Question rises strongly at the end and finishes higher than statement.
        assert!(
            q_voiced.last().unwrap().f0_end_hz > q_voiced.first().unwrap().f0_start_hz,
            "expected question rise: start={} end={}",
            q_voiced.first().unwrap().f0_start_hz,
            q_voiced.last().unwrap().f0_end_hz
        );
        assert!(
            q_voiced.last().unwrap().f0_end_hz > stmt_voiced.last().unwrap().f0_end_hz + 30.0
        );

        // Stressed syllables receive a pitch boost over adjacent unstressed syllables.
        let stressed = stmt_voiced
            .iter()
            .find(|f| f.stress == STRESS_PRIMARY)
            .unwrap();
        let unstressed = stmt_voiced.iter().find(|f| f.stress == 0).unwrap();
        assert!(stressed.f0_start_hz > unstressed.f0_start_hz);
    }

    #[test]
    fn speaking_rate_scales_duration_and_clamps_bounds() {
        let tokens = text_to_phonemes("Audio system ready.");

        let slow = TtsEngine::new(VoiceProfile {
            speaking_rate: 0.5,
            ..VoiceProfile::default()
        });
        let normal = TtsEngine::new(VoiceProfile {
            speaking_rate: 1.0,
            ..VoiceProfile::default()
        });
        let fast = TtsEngine::new(VoiceProfile {
            speaking_rate: 2.5,
            ..VoiceProfile::default()
        });
        let clamped_fast = TtsEngine::new(VoiceProfile {
            speaking_rate: 9.0,
            ..VoiceProfile::default()
        });

        let sum_ms = |e: &TtsEngine| -> f32 {
            e.plan_prosody(&tokens)
                .iter()
                .map(|f| f.duration_ms)
                .sum()
        };

        let d_slow = sum_ms(&slow);
        let d_norm = sum_ms(&normal);
        let d_fast = sum_ms(&fast);
        let d_clamped = sum_ms(&clamped_fast);

        assert!((d_slow - d_norm * 2.0).abs() < 1e-3);
        assert!((d_fast - d_norm / 2.5).abs() < 1e-3);
        assert!((d_clamped - d_fast).abs() < 1e-3);
    }

    #[test]
    fn synthesizes_bounded_finite_click_free_24khz_pcm() {
        let engine = TtsEngine::new(VoiceProfile::warm_baritone());
        let pcm = engine.synthesize_text("Dr. Smith paid $42.50, right?");
        assert!(
            pcm.len() > (SAMPLE_RATE as usize),
            "expected > 1 second of 24 kHz audio, got {} samples",
            pcm.len()
        );

        let mut peak = 0.0f32;
        let mut max_delta = 0.0f32;
        let mut prev = 0.0f32;
        for &s in &pcm {
            assert!(s.is_finite(), "non-finite PCM sample encountered");
            assert!(
                (-1.0..=1.0).contains(&s),
                "PCM sample out of [-1, 1] bounds: {s}"
            );
            let a = s.abs();
            if a > peak {
                peak = a;
            }
            let d = (s - prev).abs();
            if d > max_delta {
                max_delta = d;
            }
            prev = s;
        }

        // Audible non-silent output, smooth edges, and no hard click discontinuities.
        assert!(peak > 0.05, "synthesized speech was too quiet: peak={peak}");
        assert!(
            pcm[0].abs() < 1e-4 && pcm[pcm.len() - 1].abs() < 1e-2,
            "utterance edges should fade smoothly"
        );
        assert!(
            max_delta < 0.65,
            "unexpected click discontinuity: max sample-to-sample delta={max_delta}"
        );

        // Verify i16 conversion path and empty input handling.
        assert!(engine.synthesize_text("").is_empty());
        let pcm_i16 = engine.synthesize_text_i16("Hello.");
        assert!(!pcm_i16.is_empty());
        assert!(pcm_i16.iter().any(|&s| s.abs() > 500));
    }

    #[test]
    fn voice_profile_sanitizes_extreme_and_non_finite_values() {
        let dirty = VoiceProfile {
            base_pitch_hz: f32::NAN,
            speaking_rate: f32::INFINITY,
            formant_scale: -5.0,
            breathiness: 9.0,
            gain: f32::NEG_INFINITY,
        };
        let clean = dirty.sanitized();
        assert_eq!(clean.base_pitch_hz, 155.0);
        assert_eq!(clean.speaking_rate, 1.0);
        assert_eq!(clean.formant_scale, 0.75);
        assert_eq!(clean.breathiness, 0.5);
        assert_eq!(clean.gain, 0.85);

        let engine = TtsEngine::new(dirty);
        let pcm = engine.synthesize_text("SexOS 16ms.");
        assert!(!pcm.is_empty());
        assert!(pcm.iter().all(|s| s.is_finite() && (-1.0..=1.0).contains(s)));
    }
}
