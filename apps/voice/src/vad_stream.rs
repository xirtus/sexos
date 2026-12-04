// SPDX-License-Identifier: GPL-3.0-only
//! Streaming WebRTC-style Voice Activity Detector (`StreamVad`).
//!
//! Pure `no_std` + `alloc` with `#![forbid(unsafe_code)]`:
//! - Frame-level log-energy (dBFS) and zero-crossing rate (ZCR)
//! - Adaptive minimum-statistics noise floor tracker
//! - Configurable trigger and hangover frame counts
//! - Fixed-capacity pre-roll ring buffer so the first syllable of Push-to-Talk
//!   speech is never clipped on onset.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Default frame length: 160 samples (10 ms at 16 kHz).
pub const DEFAULT_FRAME_SAMPLES: usize = 160;
/// Default sample rate in Hz.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 16_000;
/// Default SNR threshold above the tracked noise floor (dB).
pub const DEFAULT_SNR_THRESHOLD_DB: f32 = 6.0;
/// Default absolute energy floor (dBFS) below which frames are always silence.
pub const DEFAULT_MIN_SPEECH_ENERGY_DB: f32 = -55.0;
/// Default minimum zero-crossing rate (rejects DC / sub-bass rumble).
pub const DEFAULT_ZCR_MIN: f32 = 0.015;
/// Default maximum zero-crossing rate (rejects wideband Nyquist hiss).
pub const DEFAULT_ZCR_MAX: f32 = 0.55;
/// Default consecutive active frames required to enter `SpeechStart`.
pub const DEFAULT_TRIGGER_FRAMES: u32 = 3;
/// Default hangover frames retained after speech energy drops.
pub const DEFAULT_HANGOVER_FRAMES: u32 = 15;
/// Default pre-roll ring buffer capacity in frames (80 ms at 10 ms/frame).
pub const DEFAULT_PRE_ROLL_FRAMES: usize = 8;
/// Default sliding window size (in frames) for minimum-statistics noise tracking.
pub const DEFAULT_NOISE_WINDOW_FRAMES: usize = 50;
/// Default bias compensation added to the sliding minimum (dB).
pub const DEFAULT_NOISE_BIAS_DB: f32 = 1.5;

/// Minimum clamp for log-energy in dBFS.
const MIN_ENERGY_DB: f32 = -120.0;
/// Small floor to prevent `log10(0)`.
const ENERGY_EPS: f32 = 1.0e-12;

/// Streaming VAD state machine states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VadState {
    /// Background noise / silence. Frames are buffered in the pre-roll ring.
    Silence,
    /// First confirmed speech frame (onset). Caller should flush pre-roll audio
    /// via [`StreamVad::take_pre_roll`] before appending this frame.
    SpeechStart,
    /// Active continuous speech.
    Speech,
    /// Post-speech hangover tail keeping the utterance open across brief pauses.
    Hangover,
}

impl VadState {
    /// Returns `true` when the state represents active utterance audio
    /// (`SpeechStart`, `Speech`, or `Hangover`).
    #[inline]
    pub const fn is_speech(self) -> bool {
        matches!(self, Self::SpeechStart | Self::Speech | Self::Hangover)
    }
}

/// Configuration for [`StreamVad`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamVadConfig {
    /// Expected number of PCM samples per frame (e.g. 160 for 10 ms @ 16 kHz).
    pub frame_samples: usize,
    /// Audio sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Required frame energy above the tracked noise floor (dB).
    pub snr_threshold_db: f32,
    /// Absolute minimum frame energy (dBFS) to qualify as speech.
    pub min_speech_energy_db: f32,
    /// Minimum zero-crossing rate `[0.0, 1.0]` for voiced/unvoiced speech.
    pub zcr_min: f32,
    /// Maximum zero-crossing rate `[0.0, 1.0]` for voiced/unvoiced speech.
    pub zcr_max: f32,
    /// Consecutive active frames required to transition `Silence -> SpeechStart`.
    pub trigger_frames: u32,
    /// Number of inactive frames kept in `Hangover` before returning to `Silence`.
    pub hangover_frames: u32,
    /// Fixed capacity (in frames) of the pre-roll ring buffer.
    pub pre_roll_frames: usize,
    /// Sliding window length (in frames) for minimum-statistics noise floor tracking.
    pub noise_window_frames: usize,
    /// Bias compensation (dB) added to the window minimum estimate.
    pub noise_bias_db: f32,
}

impl Default for StreamVadConfig {
    fn default() -> Self {
        Self {
            frame_samples: DEFAULT_FRAME_SAMPLES,
            sample_rate_hz: DEFAULT_SAMPLE_RATE_HZ,
            snr_threshold_db: DEFAULT_SNR_THRESHOLD_DB,
            min_speech_energy_db: DEFAULT_MIN_SPEECH_ENERGY_DB,
            zcr_min: DEFAULT_ZCR_MIN,
            zcr_max: DEFAULT_ZCR_MAX,
            trigger_frames: DEFAULT_TRIGGER_FRAMES,
            hangover_frames: DEFAULT_HANGOVER_FRAMES,
            pre_roll_frames: DEFAULT_PRE_ROLL_FRAMES,
            noise_window_frames: DEFAULT_NOISE_WINDOW_FRAMES,
            noise_bias_db: DEFAULT_NOISE_BIAS_DB,
        }
    }
}

/// Per-frame acoustic metrics computed by [`StreamVad`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameStats {
    /// Frame RMS energy in dBFS (`[-120.0, 0.0]`).
    pub log_energy_db: f32,
    /// Zero-crossing rate in `[0.0, 1.0]`.
    pub zcr: f32,
    /// Current tracked noise floor in dBFS.
    pub noise_floor_db: f32,
    /// Estimated frame SNR (`log_energy_db - noise_floor_db`) in dB.
    pub snr_db: f32,
    /// Whether this single frame passed energy, SNR, and ZCR thresholds.
    pub raw_active: bool,
}

/// Decision returned by [`StreamVad::process_frame`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VadDecision {
    /// Updated VAD state after consuming this frame.
    pub state: VadState,
    /// Acoustic statistics for this frame.
    pub stats: FrameStats,
    /// Convenience flag equal to `state.is_speech()`.
    pub is_speech: bool,
}

/// Fixed-capacity ring buffer storing recent silence/onset PCM frames so the
/// leading syllable of Push-to-Talk speech is never clipped.
#[derive(Clone, Debug)]
struct PreRollRing {
    frame_samples: usize,
    capacity_frames: usize,
    buf: Vec<i16>,
    write_slot: usize,
    stored_frames: usize,
}

impl PreRollRing {
    fn new(capacity_frames: usize, frame_samples: usize) -> Self {
        let frame_samples = frame_samples.max(1);
        let buf = vec![0i16; capacity_frames.saturating_mul(frame_samples)];
        Self {
            frame_samples,
            capacity_frames,
            buf,
            write_slot: 0,
            stored_frames: 0,
        }
    }

    fn push(&mut self, frame: &[i16]) {
        if self.capacity_frames == 0 {
            return;
        }
        let start = self.write_slot * self.frame_samples;
        let end = start + self.frame_samples;
        let dst = &mut self.buf[start..end];
        let copy_len = frame.len().min(self.frame_samples);
        dst[..copy_len].copy_from_slice(&frame[..copy_len]);
        if copy_len < self.frame_samples {
            dst[copy_len..].fill(0);
        }
        self.write_slot = (self.write_slot + 1) % self.capacity_frames;
        if self.stored_frames < self.capacity_frames {
            self.stored_frames += 1;
        }
    }

    fn len_frames(&self) -> usize {
        self.stored_frames
    }

    fn clear(&mut self) {
        self.write_slot = 0;
        self.stored_frames = 0;
    }

    /// Copies buffered frames in strict chronological order into `out` and
    /// clears the ring.
    fn drain_into(&mut self, out: &mut Vec<i16>) {
        if self.stored_frames == 0 || self.capacity_frames == 0 {
            return;
        }
        let oldest = if self.stored_frames < self.capacity_frames {
            0
        } else {
            self.write_slot
        };
        out.reserve(self.stored_frames * self.frame_samples);
        for i in 0..self.stored_frames {
            let slot = (oldest + i) % self.capacity_frames;
            let start = slot * self.frame_samples;
            out.extend_from_slice(&self.buf[start..start + self.frame_samples]);
        }
        self.clear();
    }
}

/// Adaptive minimum-statistics noise floor tracker over a sliding frame window.
#[derive(Clone, Debug)]
struct MinStatsNoiseTracker {
    window: Vec<f32>,
    write_idx: usize,
    filled: usize,
    floor_db: f32,
    bias_db: f32,
    initialized: bool,
}

impl MinStatsNoiseTracker {
    fn new(window_frames: usize, bias_db: f32) -> Self {
        let len = window_frames.max(4);
        Self {
            window: vec![MIN_ENERGY_DB; len],
            write_idx: 0,
            filled: 0,
            floor_db: MIN_ENERGY_DB,
            bias_db,
            initialized: false,
        }
    }

    fn reset(&mut self) {
        self.window.fill(MIN_ENERGY_DB);
        self.write_idx = 0;
        self.filled = 0;
        self.floor_db = MIN_ENERGY_DB;
        self.initialized = false;
    }

    fn current_floor_db(&self) -> f32 {
        self.floor_db
    }

    /// Updates the sliding minimum window and smoothly adapts `floor_db`.
    ///
    /// - Downward adaptation (quieter environment) is fast (`alpha = 0.70`).
    /// - Upward adaptation during non-speech is moderate (`alpha = 0.85`).
    /// - Upward adaptation during speech only occurs once the full sliding
    ///   window has rolled over with elevated minimum (indicating stationary
    ///   ambient noise rise rather than modulated speech), at `alpha = 0.90`.
    fn observe(&mut self, log_energy_db: f32, in_speech: bool) -> f32 {
        let clamped = log_energy_db.clamp(MIN_ENERGY_DB, 0.0);
        self.window[self.write_idx] = clamped;
        self.write_idx = (self.write_idx + 1) % self.window.len();
        if self.filled < self.window.len() {
            self.filled += 1;
        }

        if !self.initialized {
            self.floor_db = clamped;
            self.initialized = true;
            return self.floor_db;
        }

        let mut win_min = f32::INFINITY;
        for &v in &self.window[..self.filled] {
            if v < win_min {
                win_min = v;
            }
        }
        let target = (win_min + self.bias_db).clamp(MIN_ENERGY_DB, 0.0);

        if target < self.floor_db {
            // Fast downward tracking when background becomes quieter.
            self.floor_db = 0.70 * self.floor_db + 0.30 * target;
        } else if !in_speech {
            // Moderate upward tracking during non-speech.
            self.floor_db = 0.85 * self.floor_db + 0.15 * target;
        } else if self.filled == self.window.len() {
            // During active speech, only track upward once the entire sliding
            // window's minimum has risen (stationary noise step-up).
            self.floor_db = 0.90 * self.floor_db + 0.10 * target;
        }

        self.floor_db
    }
}

/// Streaming WebRTC-style Voice Activity Detector with adaptive noise floor
/// tracking and a fixed-capacity pre-roll ring buffer.
#[derive(Clone, Debug)]
pub struct StreamVad {
    config: StreamVadConfig,
    state: VadState,
    noise_tracker: MinStatsNoiseTracker,
    pre_roll: PreRollRing,
    active_run: u32,
    hangover_remaining: u32,
    frames_processed: u64,
}

impl StreamVad {
    /// Creates a new [`StreamVad`] with the given configuration.
    pub fn new(config: StreamVadConfig) -> Self {
        let mut cfg = config;
        if cfg.frame_samples == 0 {
            cfg.frame_samples = DEFAULT_FRAME_SAMPLES;
        }
        if cfg.trigger_frames == 0 {
            cfg.trigger_frames = 1;
        }
        if cfg.noise_window_frames < 4 {
            cfg.noise_window_frames = 4;
        }
        Self {
            noise_tracker: MinStatsNoiseTracker::new(cfg.noise_window_frames, cfg.noise_bias_db),
            pre_roll: PreRollRing::new(cfg.pre_roll_frames, cfg.frame_samples),
            config: cfg,
            state: VadState::Silence,
            active_run: 0,
            hangover_remaining: 0,
            frames_processed: 0,
        }
    }

    /// Creates a [`StreamVad`] with [`StreamVadConfig::default`].
    pub fn with_defaults() -> Self {
        Self::new(StreamVadConfig::default())
    }

    /// Resets state machine, noise tracker, and pre-roll buffer.
    pub fn reset(&mut self) {
        self.state = VadState::Silence;
        self.noise_tracker.reset();
        self.pre_roll.clear();
        self.active_run = 0;
        self.hangover_remaining = 0;
        self.frames_processed = 0;
    }

    /// Returns the active configuration.
    #[inline]
    pub const fn config(&self) -> StreamVadConfig {
        self.config
    }

    /// Returns the current VAD state.
    #[inline]
    pub const fn state(&self) -> VadState {
        self.state
    }

    /// Returns the current tracked noise floor in dBFS.
    #[inline]
    pub fn noise_floor_db(&self) -> f32 {
        self.noise_tracker.current_floor_db()
    }

    /// Returns the number of frames currently buffered in the pre-roll ring.
    #[inline]
    pub fn pre_roll_len_frames(&self) -> usize {
        self.pre_roll.len_frames()
    }

    /// Returns total frames processed since creation or last reset.
    #[inline]
    pub const fn frames_processed(&self) -> u64 {
        self.frames_processed
    }

    /// Drains all buffered pre-roll samples in chronological order.
    ///
    /// Call this when [`StreamVad::process_frame`] returns [`VadState::SpeechStart`]
    /// and prepend the returned samples before the triggering frame so the
    /// initial syllable is never clipped.
    pub fn take_pre_roll(&mut self) -> Vec<i16> {
        let mut out = Vec::new();
        self.pre_roll.drain_into(&mut out);
        out
    }

    /// Appends all buffered pre-roll samples in chronological order into `out`
    /// and clears the pre-roll ring.
    pub fn drain_pre_roll_into(&mut self, out: &mut Vec<i16>) {
        self.pre_roll.drain_into(out);
    }

    /// Processes one 16-bit mono PCM frame and updates the VAD state machine.
    pub fn process_frame(&mut self, frame: &[i16]) -> VadDecision {
        self.frames_processed = self.frames_processed.saturating_add(1);

        let log_energy_db = frame_log_energy_db(frame);
        let zcr = frame_zcr(frame);

        // Evaluate SNR against the current tracked noise floor before updating
        // the tracker with this frame's energy.
        let floor_before = if self.noise_tracker.initialized {
            self.noise_tracker.current_floor_db()
        } else {
            log_energy_db
        };
        let snr_db = log_energy_db - floor_before;

        let energy_ok = log_energy_db >= self.config.min_speech_energy_db;
        let snr_ok = snr_db >= self.config.snr_threshold_db;
        let zcr_ok = zcr >= self.config.zcr_min && zcr <= self.config.zcr_max;
        let raw_active = energy_ok && snr_ok && zcr_ok;

        let prev_state = self.state;
        let next_state = match prev_state {
            VadState::Silence => {
                if raw_active {
                    self.active_run = self.active_run.saturating_add(1);
                    if self.active_run >= self.config.trigger_frames {
                        self.hangover_remaining = self.config.hangover_frames;
                        VadState::SpeechStart
                    } else {
                        self.pre_roll.push(frame);
                        VadState::Silence
                    }
                } else {
                    self.active_run = 0;
                    self.pre_roll.push(frame);
                    VadState::Silence
                }
            }
            VadState::SpeechStart | VadState::Speech => {
                if raw_active {
                    self.hangover_remaining = self.config.hangover_frames;
                    VadState::Speech
                } else if self.config.hangover_frames > 0 {
                    self.hangover_remaining = self.config.hangover_frames - 1;
                    VadState::Hangover
                } else {
                    self.active_run = 0;
                    self.pre_roll.clear();
                    self.pre_roll.push(frame);
                    VadState::Silence
                }
            }
            VadState::Hangover => {
                if raw_active {
                    self.hangover_remaining = self.config.hangover_frames;
                    VadState::Speech
                } else if self.hangover_remaining > 0 {
                    self.hangover_remaining -= 1;
                    VadState::Hangover
                } else {
                    self.active_run = 0;
                    self.pre_roll.clear();
                    self.pre_roll.push(frame);
                    VadState::Silence
                }
            }
        };

        self.state = next_state;
        let updated_floor = self
            .noise_tracker
            .observe(log_energy_db, matches!(next_state, VadState::SpeechStart | VadState::Speech));

        VadDecision {
            state: next_state,
            stats: FrameStats {
                log_energy_db,
                zcr,
                noise_floor_db: updated_floor,
                snr_db,
                raw_active,
            },
            is_speech: next_state.is_speech(),
        }
    }
}

/// Computes frame RMS log-energy in dBFS (`10 * log10(mean_square)`), clamped
/// to `[-120.0, 0.0]`.
pub fn frame_log_energy_db(frame: &[i16]) -> f32 {
    if frame.is_empty() {
        return MIN_ENERGY_DB;
    }
    let mut sum_sq: f64 = 0.0;
    for &s in frame {
        let norm = (s as f64) / 32768.0;
        sum_sq += norm * norm;
    }
    let mean_sq = (sum_sq / (frame.len() as f64)) as f32;
    if mean_sq <= ENERGY_EPS {
        return MIN_ENERGY_DB;
    }
    (10.0 * log10_f32(mean_sq)).clamp(MIN_ENERGY_DB, 0.0)
}

/// Computes the zero-crossing rate of a PCM frame in `[0.0, 1.0]`.
pub fn frame_zcr(frame: &[i16]) -> f32 {
    if frame.len() < 2 {
        return 0.0;
    }
    let mut crossings: u32 = 0;
    let mut prev = frame[0];
    for &cur in &frame[1..] {
        if (prev >= 0 && cur < 0) || (prev < 0 && cur >= 0) {
            crossings += 1;
        }
        prev = cur;
    }
    (crossings as f32) / ((frame.len() - 1) as f32)
}

/// Pure-Rust `no_std` base-10 logarithm for positive normal `f32` values.
#[inline]
fn log10_f32(x: f32) -> f32 {
    ln_f32(x) * core::f32::consts::LOG10_E
}

/// Pure-Rust `no_std` natural logarithm using IEEE-754 mantissa/exponent
/// decomposition and an artanh polynomial series (full `f32` accuracy).
fn ln_f32(x: f32) -> f32 {
    if x <= 1.0e-30 {
        return -69.077_55;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127;
    let mant_bits = (bits & 0x007F_FFFF) | 0x3F80_0000;
    let mut m = f32::from_bits(mant_bits) as f64;
    let mut e = exp as f64;
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1.0;
    }
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let poly = u
        * (2.0
            + u2 * (2.0 / 3.0
                + u2 * (2.0 / 5.0 + u2 * (2.0 / 7.0 + u2 * (2.0 / 9.0)))));
    (e * core::f64::consts::LN_2 + poly) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generates a deterministic voice-like sine frame (fundamental ~400 Hz at
    /// 16 kHz -> ZCR ≈ 0.05) with given peak amplitude.
    fn speech_frame(len: usize, amplitude: i16, phase_offset: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(len);
        // Period = 40 samples (400 Hz at 16 kHz)
        for i in 0..len {
            let idx = (phase_offset + i) % 40;
            // Clean triangle/sine-like wave with 2 zero-crossings per 40 samples (ZCR = 0.05)
            let v = if idx < 10 {
                (idx as f32) / 10.0
            } else if idx < 30 {
                1.0 - ((idx - 10) as f32) / 10.0
            } else {
                -1.0 + ((idx - 30) as f32) / 10.0
            };
            out.push((v * (amplitude as f32)) as i16);
        }
        out
    }

    /// Generates deterministic low-level background noise using an LCG.
    fn noise_frame(len: usize, amplitude: i16, seed: &mut u64) -> Vec<i16> {
        let mut out = Vec::with_capacity(len);
        let amp = amplitude as i64;
        for _ in 0..len {
            *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let raw = ((*seed >> 33) as i64) - (1i64 << 30);
            let sample = (raw * amp) / (1i64 << 30);
            out.push(sample.clamp(i16::MIN as i64, i16::MAX as i64) as i16);
        }
        out
    }

    #[test]
    fn silence_vs_speech_onset_detection() {
        let mut vad = StreamVad::with_defaults();
        let mut seed = 0x1234_5678u64;

        // Feed 15 frames of quiet background noise.
        for _ in 0..15 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 40, &mut seed);
            let dec = vad.process_frame(&frame);
            assert_eq!(dec.state, VadState::Silence);
            assert!(!dec.is_speech);
        }

        // Feed speech frames: first 2 should still be Silence (trigger_frames = 3),
        // 3rd triggers SpeechStart, 4th transitions to Speech.
        let mut states = Vec::new();
        for f in 0..6 {
            let frame = speech_frame(DEFAULT_FRAME_SAMPLES, 6000, f * DEFAULT_FRAME_SAMPLES);
            let dec = vad.process_frame(&frame);
            states.push(dec.state);
            assert!(dec.stats.raw_active);
            assert!(dec.stats.snr_db > 15.0);
        }

        assert_eq!(
            states,
            vec![
                VadState::Silence,
                VadState::Silence,
                VadState::SpeechStart,
                VadState::Speech,
                VadState::Speech,
                VadState::Speech,
            ]
        );
    }

    #[test]
    fn hangover_tail_and_mid_pause_recovery() {
        let cfg = StreamVadConfig {
            trigger_frames: 2,
            hangover_frames: 4,
            ..StreamVadConfig::default()
        };
        let mut vad = StreamVad::new(cfg);
        let mut seed = 0xCAFE_BABEu64;

        // Warm up silence floor.
        for _ in 0..10 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 30, &mut seed);
            assert_eq!(vad.process_frame(&frame).state, VadState::Silence);
        }

        // Trigger speech (2 frames -> SpeechStart, 3rd -> Speech).
        for f in 0..3 {
            let frame = speech_frame(DEFAULT_FRAME_SAMPLES, 7000, f * DEFAULT_FRAME_SAMPLES);
            vad.process_frame(&frame);
        }
        assert_eq!(vad.state(), VadState::Speech);

        // Brief 2-frame pause: stays in Hangover, then recovers to Speech.
        for _ in 0..2 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 30, &mut seed);
            let dec = vad.process_frame(&frame);
            assert_eq!(dec.state, VadState::Hangover);
            assert!(dec.is_speech);
        }
        let resume = speech_frame(DEFAULT_FRAME_SAMPLES, 7000, 0);
        assert_eq!(vad.process_frame(&resume).state, VadState::Speech);

        // Full trailing silence: exactly 4 Hangover frames, then Silence on 5th.
        for i in 0..4 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 30, &mut seed);
            let dec = vad.process_frame(&frame);
            assert_eq!(dec.state, VadState::Hangover, "hangover frame {i}");
            assert!(dec.is_speech);
        }
        let tail = noise_frame(DEFAULT_FRAME_SAMPLES, 30, &mut seed);
        let dec = vad.process_frame(&tail);
        assert_eq!(dec.state, VadState::Silence);
        assert!(!dec.is_speech);
    }

    #[test]
    fn pre_roll_preserves_first_syllable_without_clipping() {
        let cfg = StreamVadConfig {
            frame_samples: 80,
            trigger_frames: 3,
            pre_roll_frames: 5,
            ..StreamVadConfig::default()
        };
        let mut vad = StreamVad::new(cfg);
        let mut seed = 0xDEAD_BEEFu64;

        // Feed 10 silence frames so ring buffer wraps past its capacity of 5.
        for _ in 0..10 {
            let frame = noise_frame(80, 25, &mut seed);
            assert_eq!(vad.process_frame(&frame).state, VadState::Silence);
        }
        assert_eq!(vad.pre_roll_len_frames(), 5);

        // Feed the first syllable: 3 speech frames with distinct marker amplitudes.
        let syl0 = speech_frame(80, 4000, 0);
        let syl1 = speech_frame(80, 5000, 80);
        let syl2 = speech_frame(80, 6000, 160);

        assert_eq!(vad.process_frame(&syl0).state, VadState::Silence);
        assert_eq!(vad.process_frame(&syl1).state, VadState::Silence);
        let onset = vad.process_frame(&syl2);
        assert_eq!(onset.state, VadState::SpeechStart);

        // Drain pre-roll: should contain 5 frames (3 silence + syl0 + syl1) in
        // exact chronological order, without duplicating syl2.
        let pre = vad.take_pre_roll();
        assert_eq!(pre.len(), 5 * 80);
        assert_eq!(&pre[3 * 80..4 * 80], &syl0[..]);
        assert_eq!(&pre[4 * 80..5 * 80], &syl1[..]);
        assert_eq!(vad.pre_roll_len_frames(), 0);
    }

    #[test]
    fn noise_floor_adapts_to_elevated_stationary_noise() {
        let cfg = StreamVadConfig {
            noise_window_frames: 20,
            hangover_frames: 3,
            ..StreamVadConfig::default()
        };
        let mut vad = StreamVad::new(cfg);
        let mut seed = 0x55AA_1234u64;

        // Establish a very quiet baseline (-70 dBFS range).
        for _ in 0..25 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 15, &mut seed);
            vad.process_frame(&frame);
        }
        let quiet_floor = vad.noise_floor_db();
        assert!(quiet_floor < -60.0, "expected quiet floor < -60 dB, got {quiet_floor}");

        // Step up stationary background noise by ~25 dB (amplitude 350).
        for _ in 0..80 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 350, &mut seed);
            vad.process_frame(&frame);
        }
        let adapted_floor = vad.noise_floor_db();
        assert!(
            adapted_floor > quiet_floor + 15.0,
            "expected noise floor to adapt up from {quiet_floor} dB, got {adapted_floor} dB"
        );
        assert_eq!(
            vad.state(),
            VadState::Silence,
            "VAD should settle back to Silence after adapting to stationary noise"
        );

        // Loud speech above the adapted noise floor must still trigger cleanly.
        let mut triggered = false;
        for f in 0..5 {
            let frame = speech_frame(DEFAULT_FRAME_SAMPLES, 9000, f * DEFAULT_FRAME_SAMPLES);
            if vad.process_frame(&frame).state == VadState::SpeechStart {
                triggered = true;
            }
        }
        assert!(triggered, "speech above adapted noise floor should trigger");
    }

    #[test]
    fn rejects_dc_rumble_and_high_frequency_hiss() {
        let mut vad = StreamVad::with_defaults();
        let mut seed = 0x7777u64;
        for _ in 0..10 {
            let frame = noise_frame(DEFAULT_FRAME_SAMPLES, 20, &mut seed);
            vad.process_frame(&frame);
        }

        // Pure DC offset (ZCR = 0.0 < zcr_min) should not trigger speech.
        let dc = vec![8000i16; DEFAULT_FRAME_SAMPLES];
        for _ in 0..6 {
            let dec = vad.process_frame(&dc);
            assert!(!dec.stats.raw_active);
            assert_eq!(dec.state, VadState::Silence);
        }

        // Alternating Nyquist hiss (ZCR = 1.0 > zcr_max) should not trigger speech.
        let hiss: Vec<i16> = (0..DEFAULT_FRAME_SAMPLES)
            .map(|i| if i % 2 == 0 { 8000 } else { -8000 })
            .collect();
        for _ in 0..6 {
            let dec = vad.process_frame(&hiss);
            assert!(!dec.stats.raw_active);
            assert_eq!(dec.state, VadState::Silence);
        }
    }

    #[test]
    fn reset_and_empty_frame_edge_cases() {
        assert_eq!(frame_log_energy_db(&[]), MIN_ENERGY_DB);
        assert_eq!(frame_zcr(&[]), 0.0);
        assert_eq!(frame_zcr(&[100]), 0.0);

        let mut vad = StreamVad::with_defaults();
        let zeros = vec![0i16; DEFAULT_FRAME_SAMPLES];
        for _ in 0..5 {
            let dec = vad.process_frame(&zeros);
            assert_eq!(dec.state, VadState::Silence);
            assert_eq!(dec.stats.log_energy_db, MIN_ENERGY_DB);
        }
        assert_eq!(vad.pre_roll_len_frames(), 5);
        assert_eq!(vad.frames_processed(), 5);

        vad.reset();
        assert_eq!(vad.state(), VadState::Silence);
        assert_eq!(vad.pre_roll_len_frames(), 0);
        assert_eq!(vad.frames_processed(), 0);
    }
}
