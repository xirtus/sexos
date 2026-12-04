// SPDX-License-Identifier: GPL-3.0-only
//! Transient Beat Slicer & Velocity-Layered Multi-Sample Sampler (`#![no_std]`, zero-alloc render).
//!
//! Features:
//! - Transient-based beat slicer ([`detect_transients_mono`], [`detect_transients_stereo`],
//!   [`slice_beats_mono`], [`slice_beats_stereo`]) using half-wave rectified RMS energy-flux
//!   onset detection with configurable sensitivity, adaptive local threshold, and minimum
//!   slice gap enforcement.
//! - Velocity-layered multi-sample [`SampleZone`] mapping with root note, inclusive key range
//!   (`key_low..=key_high`), inclusive velocity range (`vel_low..=vel_high`), pitch-ratio
//!   resampling, loop start/end points ([`LoopMode::OneShot`], [`LoopMode::Forward`]), and
//!   linear sample interpolation.
//! - Choke groups: triggering a zone with `choke_group = Some(g)` immediately ramps down and
//!   silences all active voices in group `g` (e.g., closed hi-hat choking open hi-hat).
//! - Zero-allocation audio-thread [`Sampler::render_block`] and [`Sampler::render_block_additive`]
//!   over a fixed-capacity voice pool ([`MAX_SAMPLER_VOICES`]).

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::synth_engine::{exp2_f32, DEFAULT_SAMPLE_RATE};

/// Maximum simultaneous polyphonic voices in [`Sampler`].
pub const MAX_SAMPLER_VOICES: usize = 32;

/// Default choke fade-out ramp length in samples (~1.45 ms at 44.1 kHz).
pub const DEFAULT_CHOKE_RAMP_SAMPLES: usize = 64;

// ---------------------------------------------------------------------------
// Pure `core` (`no_std`) math helpers
// ---------------------------------------------------------------------------

#[inline]
fn sqrt_f32(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + (0x3f80_0000 >> 1));
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

// ---------------------------------------------------------------------------
// Transient-based Beat Slicer
// ---------------------------------------------------------------------------

/// Configuration for the energy-flux transient onset detector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransientConfig {
    /// Analysis window size in samples (e.g., 256).
    pub window_size: usize,
    /// Hop size between successive analysis windows in samples (e.g., 64).
    pub hop_size: usize,
    /// Sensitivity in `[0.0, 1.0]`. Higher values detect softer transients.
    pub sensitivity: f32,
    /// Minimum distance in samples between two consecutive detected transients.
    pub min_slice_gap_samples: usize,
    /// Absolute RMS-flux noise floor below which onsets are ignored.
    pub noise_floor: f32,
    /// Number of prior hops averaged to compute the adaptive local threshold.
    pub history_hops: usize,
}

impl Default for TransientConfig {
    fn default() -> Self {
        Self {
            window_size: 256,
            hop_size: 64,
            sensitivity: 0.6,
            min_slice_gap_samples: 2205, // 50 ms at 44.1 kHz
            noise_floor: 0.015,
            history_hops: 8,
        }
    }
}

/// A beat slice delimited by transient detection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeatSlice {
    /// Inclusive start frame in the source buffer.
    pub start_frame: usize,
    /// Exclusive end frame in the source buffer.
    pub end_frame: usize,
    /// Peak absolute amplitude inside this slice.
    pub peak_amplitude: f32,
    /// Energy-flux strength at the slice onset.
    pub onset_flux: f32,
}

impl BeatSlice {
    /// Number of frames in this slice.
    #[inline]
    pub const fn len(&self) -> usize {
        self.end_frame.saturating_sub(self.start_frame)
    }

    /// Returns `true` if the slice contains zero frames.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.start_frame >= self.end_frame
    }
}

/// Detect transient onset frame indices in a mono `f32` PCM buffer using
/// half-wave rectified RMS energy flux with an adaptive local threshold.
pub fn detect_transients_mono(samples: &[f32], config: &TransientConfig) -> Vec<usize> {
    if samples.is_empty() {
        return Vec::new();
    }
    let window = config.window_size.max(16);
    let hop = config.hop_size.max(1);
    let sens = config.sensitivity.clamp(0.0, 1.0);
    let history = config.history_hops.max(1);
    let min_gap = config.min_slice_gap_samples;

    // 1. Compute per-hop RMS energy.
    let num_hops = if samples.len() <= window {
        1
    } else {
        (samples.len() - window) / hop + 1
    };

    let mut rms = Vec::with_capacity(num_hops);
    for h in 0..num_hops {
        let start = h * hop;
        let end = (start + window).min(samples.len());
        let count = (end - start) as f32;
        let mut sum_sq = 0.0f32;
        for &s in &samples[start..end] {
            sum_sq += s * s;
        }
        rms.push(sqrt_f32(sum_sq / count));
    }

    // 2. Half-wave rectified energy flux: flux[k] = max(0, rms[k] - rms[k-1]).
    //    For k == 0, compare against 0.0 so an impulse right at frame 0 is caught.
    let mut flux = Vec::with_capacity(num_hops);
    for k in 0..num_hops {
        let prev = if k == 0 { 0.0 } else { rms[k - 1] };
        let diff = rms[k] - prev;
        flux.push(if diff > 0.0 { diff } else { 0.0 });
    }

    // 3. Adaptive threshold peak picking with minimum gap enforcement.
    //    Multiplier ranges from 4.0 (sensitivity = 0.0) down to 1.25 (sensitivity = 1.0).
    let threshold_mult = 4.0 - 2.75 * sens;
    let floor = config.noise_floor.max(1e-5) * (1.6 - 0.8 * sens);

    let mut onsets: Vec<usize> = Vec::new();
    for k in 0..num_hops {
        let f = flux[k];
        if f <= floor {
            continue;
        }
        // Local peak check over immediate neighbors.
        let prev_f = if k > 0 { flux[k - 1] } else { 0.0 };
        let next_f = if k + 1 < num_hops { flux[k + 1] } else { 0.0 };
        if f < prev_f || f < next_f {
            continue;
        }

        // Local moving average of prior flux values.
        let win_start = k.saturating_sub(history);
        let win_count = k - win_start;
        let local_mean = if win_count == 0 {
            0.0
        } else {
            let mut acc = 0.0f32;
            for &v in &flux[win_start..k] {
                acc += v;
            }
            acc / (win_count as f32)
        };

        let adaptive_thresh = floor + local_mean * threshold_mult;
        if f < adaptive_thresh {
            continue;
        }

        // Refine onset position within the hop window to the first sample
        // crossing 25% of the window's peak amplitude.
        let hop_start = k * hop;
        let refine_end = (hop_start + window).min(samples.len());
        let mut win_peak = 0.0f32;
        for &s in &samples[hop_start..refine_end] {
            let a = s.abs();
            if a > win_peak {
                win_peak = a;
            }
        }
        let onset_thresh = win_peak * 0.25;
        let mut onset_frame = hop_start;
        for (offset, &s) in samples[hop_start..refine_end].iter().enumerate() {
            if s.abs() >= onset_thresh {
                onset_frame = hop_start + offset;
                break;
            }
        }

        if let Some(&last) = onsets.last() {
            if onset_frame.saturating_sub(last) < min_gap {
                continue;
            }
        }
        onsets.push(onset_frame);
    }

    onsets
}

/// Detect transient onset frame indices in a planar stereo `f32` PCM buffer.
pub fn detect_transients_stereo(
    left: &[f32],
    right: &[f32],
    config: &TransientConfig,
) -> Vec<usize> {
    let len = left.len().min(right.len());
    if len == 0 {
        return Vec::new();
    }
    let mut mono = Vec::with_capacity(len);
    for i in 0..len {
        mono.push(0.5 * (left[i] + right[i]));
    }
    detect_transients_mono(&mono, config)
}

/// Slice a mono PCM buffer at detected transient boundaries.
pub fn slice_beats_mono(samples: &[f32], config: &TransientConfig) -> Vec<BeatSlice> {
    let onsets = detect_transients_mono(samples, config);
    build_slices_from_onsets(samples, None, &onsets)
}

/// Slice a planar stereo PCM buffer at detected transient boundaries.
pub fn slice_beats_stereo(
    left: &[f32],
    right: &[f32],
    config: &TransientConfig,
) -> Vec<BeatSlice> {
    let len = left.len().min(right.len());
    let onsets = detect_transients_stereo(&left[..len], &right[..len], config);
    build_slices_from_onsets(&left[..len], Some(&right[..len]), &onsets)
}

fn build_slices_from_onsets(
    left: &[f32],
    right: Option<&[f32]>,
    onsets: &[usize],
) -> Vec<BeatSlice> {
    let total = left.len();
    if total == 0 || onsets.is_empty() {
        return Vec::new();
    }
    let mut slices = Vec::with_capacity(onsets.len());
    for (idx, &start) in onsets.iter().enumerate() {
        let end = if idx + 1 < onsets.len() {
            onsets[idx + 1].min(total)
        } else {
            total
        };
        if start >= end {
            continue;
        }
        let mut peak = 0.0f32;
        let mut onset_energy = 0.0f32;
        let onset_win = (start + 64).min(end);
        for i in start..end {
            let l = left[i].abs();
            let r = right.map_or(l, |rb| rb[i].abs());
            let m = if l > r { l } else { r };
            if m > peak {
                peak = m;
            }
            if i < onset_win {
                onset_energy += m * m;
            }
        }
        let onset_flux = sqrt_f32(onset_energy / (onset_win - start).max(1) as f32);
        slices.push(BeatSlice {
            start_frame: start,
            end_frame: end,
            peak_amplitude: peak,
            onset_flux,
        });
    }
    slices
}

// ---------------------------------------------------------------------------
// Multi-Sample Buffer & Zone Mapping
// ---------------------------------------------------------------------------

/// Immutable stereo PCM sample buffer shared across zones.
#[derive(Clone, Debug)]
pub struct SampleBuffer {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: f32,
}

impl SampleBuffer {
    /// Create a stereo sample buffer (truncating to the shorter channel if lengths differ).
    pub fn from_stereo(left: Vec<f32>, right: Vec<f32>, sample_rate: f32) -> Self {
        let len = left.len().min(right.len());
        let mut l = left;
        let mut r = right;
        l.truncate(len);
        r.truncate(len);
        Self {
            left: l,
            right: r,
            sample_rate: if sample_rate > 0.0 {
                sample_rate
            } else {
                DEFAULT_SAMPLE_RATE
            },
        }
    }

    /// Create a stereo sample buffer by duplicating a mono slice into left and right.
    pub fn from_mono(mono: &[f32], sample_rate: f32) -> Self {
        Self::from_stereo(mono.to_vec(), mono.to_vec(), sample_rate)
    }

    /// Number of stereo frames in the buffer.
    #[inline]
    pub fn len(&self) -> usize {
        self.left.len()
    }

    /// Returns `true` if the buffer is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }
}

/// Playback loop behavior for a [`SampleZone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopMode {
    /// Play once from `start_frame` to `end_frame` and stop.
    OneShot,
    /// Sustain by wrapping from `loop_end` back to `loop_start`.
    Forward,
}

/// A velocity-layered, key-mapped sample zone referencing a registered [`SampleBuffer`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleZone {
    /// Index of the [`SampleBuffer`] inside [`Sampler`].
    pub sample_id: usize,
    /// MIDI root note (`0..=127`) where playback pitch ratio is 1.0 (before fine tuning).
    pub root_note: u8,
    /// Inclusive lower MIDI key bound (`0..=127`).
    pub key_low: u8,
    /// Inclusive upper MIDI key bound (`0..=127`).
    pub key_high: u8,
    /// Inclusive lower MIDI velocity bound (`0..=127`).
    pub vel_low: u8,
    /// Inclusive upper MIDI velocity bound (`0..=127`).
    pub vel_high: u8,
    /// Inclusive start frame within the referenced buffer.
    pub start_frame: usize,
    /// Exclusive end frame within the referenced buffer (`0` means full buffer length).
    pub end_frame: usize,
    /// Loop mode for sustained playback.
    pub loop_mode: LoopMode,
    /// Inclusive loop start frame (clamped to `[start_frame, end_frame)`).
    pub loop_start: usize,
    /// Exclusive loop end frame (clamped to `(loop_start, end_frame]`).
    pub loop_end: usize,
    /// Optional choke group ID; triggering this zone silences active voices in the same group.
    pub choke_group: Option<u8>,
    /// Linear output gain for this zone.
    pub gain: f32,
    /// Stereo pan in `[-1.0, 1.0]` (`-1.0` = hard left, `0.0` = center, `1.0` = hard right).
    pub pan: f32,
    /// Fine pitch offset in cents (`100.0` cents = 1 semitone).
    pub tune_cents: f32,
    /// Release ramp length in samples on `note_off`.
    pub release_samples: usize,
}

impl SampleZone {
    /// Create a full-range one-shot zone for a sample buffer at the given root note.
    pub fn new(sample_id: usize, root_note: u8, num_frames: usize) -> Self {
        Self {
            sample_id,
            root_note: root_note.min(127),
            key_low: 0,
            key_high: 127,
            vel_low: 1,
            vel_high: 127,
            start_frame: 0,
            end_frame: num_frames,
            loop_mode: LoopMode::OneShot,
            loop_start: 0,
            loop_end: num_frames,
            choke_group: None,
            gain: 1.0,
            pan: 0.0,
            tune_cents: 0.0,
            release_samples: 256,
        }
    }

    /// Builder helper to set the inclusive MIDI key range.
    pub const fn with_key_range(mut self, low: u8, high: u8) -> Self {
        self.key_low = low;
        self.key_high = high;
        self
    }

    /// Builder helper to set the inclusive MIDI velocity range.
    pub const fn with_velocity_range(mut self, low: u8, high: u8) -> Self {
        self.vel_low = low;
        self.vel_high = high;
        self
    }

    /// Builder helper to set the slice frame range `[start_frame, end_frame)`.
    pub const fn with_slice(mut self, start_frame: usize, end_frame: usize) -> Self {
        self.start_frame = start_frame;
        self.end_frame = end_frame;
        self
    }

    /// Builder helper to enable forward looping over `[loop_start, loop_end)`.
    pub const fn with_forward_loop(mut self, loop_start: usize, loop_end: usize) -> Self {
        self.loop_mode = LoopMode::Forward;
        self.loop_start = loop_start;
        self.loop_end = loop_end;
        self
    }

    /// Builder helper to assign a choke group.
    pub const fn with_choke_group(mut self, group: u8) -> Self {
        self.choke_group = Some(group);
        self
    }

    /// Returns `true` if `(note, velocity)` falls inside this zone's key and velocity ranges.
    #[inline]
    pub const fn matches(&self, note: u8, velocity: u8) -> bool {
        note >= self.key_low
            && note <= self.key_high
            && velocity >= self.vel_low
            && velocity <= self.vel_high
    }

    /// Compute the playback pitch ratio for `note` at engine `output_sample_rate`.
    #[inline]
    pub fn pitch_ratio(&self, note: u8, output_sample_rate: f32, buffer_sample_rate: f32) -> f32 {
        let semitones = (note as f32 - self.root_note as f32) + self.tune_cents / 100.0;
        let rate_ratio = if output_sample_rate > 0.0 && buffer_sample_rate > 0.0 {
            buffer_sample_rate / output_sample_rate
        } else {
            1.0
        };
        exp2_f32(semitones / 12.0) * rate_ratio
    }
}

// ---------------------------------------------------------------------------
// Zero-Alloc Polyphonic Sampler Voice Pool
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceStage {
    Inactive,
    Playing,
    Releasing,
    Choking,
}

#[derive(Clone, Copy, Debug)]
struct SamplerVoice {
    stage: VoiceStage,
    note: u8,
    zone_idx: usize,
    sample_id: usize,
    choke_group: Option<u8>,
    playhead: f64,
    pitch_ratio: f64,
    start_frame: usize,
    end_frame: usize,
    loop_mode: LoopMode,
    loop_start: usize,
    loop_end: usize,
    gain_l: f32,
    gain_r: f32,
    env: f32,
    env_step: f32,
    age: u64,
}

impl SamplerVoice {
    const fn inactive() -> Self {
        Self {
            stage: VoiceStage::Inactive,
            note: 0,
            zone_idx: 0,
            sample_id: 0,
            choke_group: None,
            playhead: 0.0,
            pitch_ratio: 1.0,
            start_frame: 0,
            end_frame: 0,
            loop_mode: LoopMode::OneShot,
            loop_start: 0,
            loop_end: 0,
            gain_l: 0.0,
            gain_r: 0.0,
            env: 0.0,
            env_step: 0.0,
            age: 0,
        }
    }

    #[inline]
    const fn is_active(&self) -> bool {
        !matches!(self.stage, VoiceStage::Inactive)
    }
}

/// Zero-allocation-on-render multi-sample polyphonic [`Sampler`] with choke groups.
pub struct Sampler {
    sample_rate: f32,
    choke_ramp_samples: usize,
    buffers: Vec<Arc<SampleBuffer>>,
    zones: Vec<SampleZone>,
    voices: [SamplerVoice; MAX_SAMPLER_VOICES],
    age_counter: u64,
    master_gain: f32,
}

impl Sampler {
    /// Create a new sampler at the given output sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate: if sample_rate > 0.0 {
                sample_rate
            } else {
                DEFAULT_SAMPLE_RATE
            },
            choke_ramp_samples: DEFAULT_CHOKE_RAMP_SAMPLES,
            buffers: Vec::new(),
            zones: Vec::new(),
            voices: [SamplerVoice::inactive(); MAX_SAMPLER_VOICES],
            age_counter: 0,
            master_gain: 1.0,
        }
    }

    /// Output sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Change the output sample rate, keeping loaded buffers and zones. Voices already
    /// sounding are stopped, since their playback step was computed for the old rate.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        if sample_rate > 0.0 && sample_rate != self.sample_rate {
            self.sample_rate = sample_rate;
            self.voices = [SamplerVoice::inactive(); MAX_SAMPLER_VOICES];
        }
    }

    /// Configure the choke fade-out ramp length in samples (minimum 1).
    pub fn set_choke_ramp_samples(&mut self, samples: usize) {
        self.choke_ramp_samples = samples.max(1);
    }

    /// Set linear master gain.
    pub fn set_master_gain(&mut self, gain: f32) {
        self.master_gain = gain.max(0.0);
    }

    /// Register a [`SampleBuffer`] and return its `sample_id`.
    pub fn add_buffer(&mut self, buffer: Arc<SampleBuffer>) -> usize {
        let id = self.buffers.len();
        self.buffers.push(buffer);
        id
    }

    /// Register a [`SampleZone`] and return its zone index.
    pub fn add_zone(&mut self, zone: SampleZone) -> usize {
        let idx = self.zones.len();
        self.zones.push(zone);
        idx
    }

    /// Read-only access to registered zones.
    pub fn zones(&self) -> &[SampleZone] {
        &self.zones
    }

    /// Convenience helper: slice a buffer with [`slice_beats_stereo`] and map each slice
    /// to consecutive chromatic MIDI notes starting at `base_note` (e.g., `36` for C1).
    /// Returns the number of zones created.
    pub fn load_sliced_buffer(
        &mut self,
        buffer: Arc<SampleBuffer>,
        config: &TransientConfig,
        base_note: u8,
        choke_group: Option<u8>,
    ) -> usize {
        let slices = slice_beats_stereo(&buffer.left, &buffer.right, config);
        let sample_id = self.add_buffer(buffer);
        let mut created = 0usize;
        for (i, slice) in slices.iter().enumerate() {
            let Some(note) = base_note.checked_add(i as u8) else {
                break;
            };
            if note > 127 {
                break;
            }
            let mut zone = SampleZone::new(sample_id, note, slice.end_frame)
                .with_key_range(note, note)
                .with_slice(slice.start_frame, slice.end_frame);
            zone.choke_group = choke_group;
            self.add_zone(zone);
            created += 1;
        }
        created
    }

    /// Count currently active voices (playing, releasing, or choking).
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.is_active()).count()
    }

    /// Count active voices belonging to a specific choke group.
    pub fn active_voices_in_choke_group(&self, group: u8) -> usize {
        self.voices
            .iter()
            .filter(|v| v.is_active() && v.choke_group == Some(group))
            .count()
    }

    /// Count voices currently in the choking fade-out stage for a specific choke group.
    pub fn choking_voices_in_group(&self, group: u8) -> usize {
        self.voices
            .iter()
            .filter(|v| matches!(v.stage, VoiceStage::Choking) && v.choke_group == Some(group))
            .count()
    }

    /// Trigger all zones matching `(note, velocity)`.
    ///
    /// Zero-allocation on the audio thread. If a matching zone specifies a `choke_group`,
    /// all previously active voices in that choke group are immediately transitioned to
    /// [`VoiceStage::Choking`]. Returns the number of voices triggered.
    pub fn note_on(&mut self, note: u8, velocity: u8) -> usize {
        if velocity == 0 {
            self.note_off(note);
            return 0;
        }
        let note = note.min(127);
        let velocity = velocity.min(127);

        let mut triggered = 0usize;
        let zone_count = self.zones.len();

        for zone_idx in 0..zone_count {
            let zone = self.zones[zone_idx];
            if !zone.matches(note, velocity) {
                continue;
            }
            let Some(buf) = self.buffers.get(zone.sample_id) else {
                continue;
            };
            let buf_len = buf.len();
            if buf_len == 0 {
                continue;
            }

            let start_frame = zone.start_frame.min(buf_len - 1);
            let end_frame = if zone.end_frame == 0 {
                buf_len
            } else {
                zone.end_frame.min(buf_len)
            };
            if start_frame >= end_frame {
                continue;
            }

            // Choke any currently active voices in the same choke group before spawning.
            if let Some(group) = zone.choke_group {
                let ramp = self.choke_ramp_samples.max(1) as f32;
                for v in &mut self.voices {
                    if v.is_active() && v.choke_group == Some(group) {
                        if !matches!(v.stage, VoiceStage::Choking) {
                            v.stage = VoiceStage::Choking;
                            v.env_step = if v.env > 0.0 { v.env / ramp } else { 1.0 };
                        }
                    }
                }
            }

            let slot = self.allocate_voice_slot();
            self.age_counter = self.age_counter.wrapping_add(1);

            let pitch_ratio = zone.pitch_ratio(note, self.sample_rate, buf.sample_rate) as f64;
            let vel_gain = (velocity as f32 / 127.0) * zone.gain;
            let pan = zone.pan.clamp(-1.0, 1.0);
            // Linear-ish equal-center stereo pan: center (0.0) -> (1.0, 1.0)
            let pan_l = if pan > 0.0 { 1.0 - pan } else { 1.0 };
            let pan_r = if pan < 0.0 { 1.0 + pan } else { 1.0 };

            let loop_start = zone.loop_start.clamp(start_frame, end_frame - 1);
            let loop_end = zone.loop_end.clamp(loop_start + 1, end_frame);
            let loop_mode = if zone.loop_mode == LoopMode::Forward && loop_end > loop_start {
                LoopMode::Forward
            } else {
                LoopMode::OneShot
            };

            self.voices[slot] = SamplerVoice {
                stage: VoiceStage::Playing,
                note,
                zone_idx,
                sample_id: zone.sample_id,
                choke_group: zone.choke_group,
                playhead: start_frame as f64,
                pitch_ratio: if pitch_ratio > 0.0 { pitch_ratio } else { 1.0 },
                start_frame,
                end_frame,
                loop_mode,
                loop_start,
                loop_end,
                gain_l: vel_gain * pan_l,
                gain_r: vel_gain * pan_r,
                env: 1.0,
                env_step: 0.0,
                age: self.age_counter,
            };
            triggered += 1;
        }

        triggered
    }

    /// Release all playing voices matching `note`. Zero-allocation.
    pub fn note_off(&mut self, note: u8) {
        let note = note.min(127);
        for v in &mut self.voices {
            if matches!(v.stage, VoiceStage::Playing) && v.note == note {
                let rel = self
                    .zones
                    .get(v.zone_idx)
                    .map_or(256, |z| z.release_samples)
                    .max(1) as f32;
                v.stage = VoiceStage::Releasing;
                v.env_step = if v.env > 0.0 { v.env / rel } else { 1.0 };
            }
        }
    }

    /// Immediately silence all active voices. Zero-allocation.
    pub fn all_notes_off(&mut self) {
        for v in &mut self.voices {
            v.stage = VoiceStage::Inactive;
            v.env = 0.0;
        }
    }

    /// Zero-allocation audio-thread block render.
    ///
    /// Clears `out_l` and `out_r` (up to `out_l.len().min(out_r.len())`) and renders
    /// all active sampler voices with linear interpolation.
    pub fn render_block(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len().min(out_r.len());
        for i in 0..len {
            out_l[i] = 0.0;
            out_r[i] = 0.0;
        }
        self.render_block_additive(&mut out_l[..len], &mut out_r[..len]);
    }

    /// Zero-allocation audio-thread additive render (sums into `out_l` and `out_r`).
    pub fn render_block_additive(&mut self, out_l: &mut [f32], out_r: &mut [f32]) {
        let len = out_l.len().min(out_r.len());
        if len == 0 {
            return;
        }
        let master = self.master_gain;

        for voice in &mut self.voices {
            if !voice.is_active() {
                continue;
            }
            let Some(buf) = self.buffers.get(voice.sample_id) else {
                voice.stage = VoiceStage::Inactive;
                continue;
            };
            let src_l = &buf.left;
            let src_r = &buf.right;
            let end_frame = voice.end_frame.min(src_l.len());
            if voice.start_frame >= end_frame {
                voice.stage = VoiceStage::Inactive;
                continue;
            }
            let loop_len = (voice.loop_end - voice.loop_start) as f64;

            for i in 0..len {
                if !voice.is_active() {
                    break;
                }

                // Handle end-of-sample / loop wrapping.
                if voice.loop_mode == LoopMode::Forward
                    && matches!(voice.stage, VoiceStage::Playing)
                {
                    if voice.playhead >= voice.loop_end as f64 && loop_len > 0.0 {
                        let excess = voice.playhead - voice.loop_start as f64;
                        let wraps = (excess / loop_len) as u64;
                        voice.playhead =
                            voice.loop_start as f64 + (excess - wraps as f64 * loop_len);
                    }
                } else if voice.playhead >= end_frame as f64 {
                    voice.stage = VoiceStage::Inactive;
                    break;
                }

                let idx0 = (voice.playhead as usize).min(end_frame - 1);
                let frac = (voice.playhead - idx0 as f64) as f32;
                let idx1 = if voice.loop_mode == LoopMode::Forward
                    && matches!(voice.stage, VoiceStage::Playing)
                    && idx0 + 1 >= voice.loop_end
                {
                    voice.loop_start
                } else {
                    (idx0 + 1).min(end_frame - 1)
                };

                // Linear interpolation
                let s0_l = src_l[idx0];
                let s1_l = src_l[idx1];
                let sample_l = s0_l + (s1_l - s0_l) * frac;

                let s0_r = src_r[idx0];
                let s1_r = src_r[idx1];
                let sample_r = s0_r + (s1_r - s0_r) * frac;

                let amp = voice.env * master;
                out_l[i] += sample_l * voice.gain_l * amp;
                out_r[i] += sample_r * voice.gain_r * amp;

                voice.playhead += voice.pitch_ratio;

                // Advance release or choke ramp.
                if matches!(voice.stage, VoiceStage::Releasing | VoiceStage::Choking) {
                    voice.env -= voice.env_step;
                    if voice.env <= 0.0 {
                        voice.env = 0.0;
                        voice.stage = VoiceStage::Inactive;
                    }
                }
            }
        }
    }

    fn allocate_voice_slot(&self) -> usize {
        // 1. Prefer an inactive voice.
        if let Some(idx) = self.voices.iter().position(|v| !v.is_active()) {
            return idx;
        }
        // 2. Prefer a choking or releasing voice (lowest envelope first).
        let mut best_rel: Option<(usize, f32)> = None;
        for (i, v) in self.voices.iter().enumerate() {
            if matches!(v.stage, VoiceStage::Choking | VoiceStage::Releasing) {
                match best_rel {
                    None => best_rel = Some((i, v.env)),
                    Some((_, best_env)) if v.env < best_env => best_rel = Some((i, v.env)),
                    _ => {}
                }
            }
        }
        if let Some((idx, _)) = best_rel {
            return idx;
        }
        // 3. Steal oldest voice.
        let mut oldest_idx = 0;
        let mut oldest_age = u64::MAX;
        for (i, v) in self.voices.iter().enumerate() {
            if v.age < oldest_age {
                oldest_age = v.age;
                oldest_idx = i;
            }
        }
        oldest_idx
    }
}

/// Convenience helper to create a simple synthetic drum hit buffer (for tests or previews).
pub fn synthesize_click_burst(len: usize, amplitude: f32) -> Vec<f32> {
    let mut out = vec![0.0f32; len];
    for (i, s) in out.iter_mut().enumerate() {
        let decay = 1.0 - (i as f32 / len.max(1) as f32);
        let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
        *s = sign * amplitude * decay * decay;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_slicer_detects_four_drum_hits_and_respects_min_gap() {
        let sr = 44_100usize;
        let total = sr * 2; // 2 seconds
        let mut pcm = vec![0.0f32; total];
        let hit_positions = [4_000usize, 22_050, 44_100, 66_150];
        let burst = synthesize_click_burst(600, 0.9);
        for &pos in &hit_positions {
            for (i, &s) in burst.iter().enumerate() {
                pcm[pos + i] += s;
            }
        }

        let cfg = TransientConfig {
            window_size: 256,
            hop_size: 64,
            sensitivity: 0.65,
            min_slice_gap_samples: 4_000,
            noise_floor: 0.015,
            history_hops: 8,
        };

        let slices = slice_beats_mono(&pcm, &cfg);
        assert_eq!(
            slices.len(),
            4,
            "expected 4 slices for 4 drum hits, got {:?}",
            slices
        );
        for (slice, &expected_pos) in slices.iter().zip(hit_positions.iter()) {
            let delta = slice.start_frame.abs_diff(expected_pos);
            assert!(
                delta <= cfg.window_size,
                "slice start {} too far from expected {} (delta {})",
                slice.start_frame,
                expected_pos,
                delta
            );
            assert!(slice.peak_amplitude > 0.5);
        }

        // With a large min_slice_gap_samples (> 25_000), adjacent hits 22_050 apart must merge.
        let wide_cfg = TransientConfig {
            min_slice_gap_samples: 30_000,
            ..cfg
        };
        let wide_onsets = detect_transients_mono(&pcm, &wide_cfg);
        assert!(
            wide_onsets.len() < 4,
            "wide min_slice_gap should suppress close transients, got {:?}",
            wide_onsets
        );
    }

    #[test]
    fn velocity_layered_zones_select_matching_layer_and_pitch_resample() {
        // Two velocity layers on C4 (note 60): soft layer outputs +0.25 DC, loud layer outputs +0.80 DC.
        let soft_buf = Arc::new(SampleBuffer::from_mono(&vec![0.25f32; 512], 44_100.0));
        let loud_buf = Arc::new(SampleBuffer::from_mono(&vec![0.80f32; 512], 44_100.0));

        let mut sampler = Sampler::new(44_100.0);
        let soft_id = sampler.add_buffer(soft_buf);
        let loud_id = sampler.add_buffer(loud_buf);

        sampler.add_zone(
            SampleZone::new(soft_id, 60, 512)
                .with_key_range(48, 72)
                .with_velocity_range(1, 63),
        );
        sampler.add_zone(
            SampleZone::new(loud_id, 60, 512)
                .with_key_range(48, 72)
                .with_velocity_range(64, 127),
        );

        // Trigger soft layer (vel 50)
        assert_eq!(sampler.note_on(60, 50), 1);
        let mut l = [0.0f32; 32];
        let mut r = [0.0f32; 32];
        sampler.render_block(&mut l, &mut r);
        let expected_soft = 0.25 * (50.0 / 127.0);
        assert!(
            (l[0] - expected_soft).abs() < 1e-4,
            "soft layer mismatch: got {}, expected {}",
            l[0],
            expected_soft
        );

        // Trigger loud layer (vel 127) after clearing
        sampler.all_notes_off();
        assert_eq!(sampler.note_on(60, 127), 1);
        sampler.render_block(&mut l, &mut r);
        assert!(
            (l[0] - 0.80).abs() < 1e-4,
            "loud layer mismatch: got {}, expected 0.80",
            l[0]
        );

        // Out-of-key-range note triggers nothing
        sampler.all_notes_off();
        assert_eq!(sampler.note_on(80, 100), 0);

        // Verify linear interpolation & pitch ratio (+12 semitones = 2.0x speed)
        let ramp: Vec<f32> = (0..128).map(|i| i as f32 / 128.0).collect();
        let ramp_buf = Arc::new(SampleBuffer::from_mono(&ramp, 44_100.0));
        let mut pitch_sampler = Sampler::new(44_100.0);
        let ramp_id = pitch_sampler.add_buffer(ramp_buf);
        pitch_sampler.add_zone(SampleZone::new(ramp_id, 60, 128).with_key_range(0, 127));
        // Note 72 = +12 semitones => pitch_ratio ~= 2.0
        assert_eq!(pitch_sampler.note_on(72, 127), 1);
        let mut out_l = [0.0f32; 16];
        let mut out_r = [0.0f32; 16];
        pitch_sampler.render_block(&mut out_l, &mut out_r);
        // Sample 5 should be near ramp[10] = 10/128
        let expected = 10.0 / 128.0;
        assert!(
            (out_l[5] - expected).abs() < 1e-3,
            "octave-up linear interpolation mismatch: got {}, expected {}",
            out_l[5],
            expected
        );
    }

    #[test]
    fn forward_loop_sustains_past_loop_end_and_stops_on_note_off() {
        let data: Vec<f32> = (0..64).map(|i| 0.5 + 0.005 * i as f32).collect();
        let buf = Arc::new(SampleBuffer::from_mono(&data, 44_100.0));
        let mut sampler = Sampler::new(44_100.0);
        let id = sampler.add_buffer(buf);
        let mut zone = SampleZone::new(id, 60, 64).with_forward_loop(16, 48);
        zone.release_samples = 16;
        sampler.add_zone(zone);

        assert_eq!(sampler.note_on(60, 127), 1);
        let mut l = [0.0f32; 256];
        let mut r = [0.0f32; 256];
        // Render 256 samples (4x buffer length); voice must stay active & non-zero.
        sampler.render_block(&mut l, &mut r);
        assert_eq!(sampler.active_voice_count(), 1);
        assert!(l[255] > 0.4, "looped voice should still output audio at frame 255");

        // Note off triggers release ramp and deactivates voice.
        sampler.note_off(60);
        let mut tail_l = [0.0f32; 32];
        let mut tail_r = [0.0f32; 32];
        sampler.render_block(&mut tail_l, &mut tail_r);
        assert_eq!(sampler.active_voice_count(), 0);
        assert_eq!(tail_l[31], 0.0);
    }

    #[test]
    fn choke_group_closed_hihat_silences_open_hihat() {
        // Open hi-hat (note 46, choke group 1): long sustained signal at +0.6
        // Closed hi-hat (note 42, choke group 1): short signal at -0.4
        // Kick drum (note 36, no choke group): long signal at +0.3
        let open_hh = Arc::new(SampleBuffer::from_mono(&vec![0.6f32; 4096], 44_100.0));
        let closed_hh = Arc::new(SampleBuffer::from_mono(&vec![-0.4f32; 16], 44_100.0));
        let kick = Arc::new(SampleBuffer::from_mono(&vec![0.3f32; 4096], 44_100.0));

        let mut sampler = Sampler::new(44_100.0);
        sampler.set_choke_ramp_samples(16);

        let open_id = sampler.add_buffer(open_hh);
        let closed_id = sampler.add_buffer(closed_hh);
        let kick_id = sampler.add_buffer(kick);

        sampler.add_zone(
            SampleZone::new(open_id, 46, 4096)
                .with_key_range(46, 46)
                .with_choke_group(1),
        );
        sampler.add_zone(
            SampleZone::new(closed_id, 42, 16)
                .with_key_range(42, 42)
                .with_choke_group(1),
        );
        sampler.add_zone(SampleZone::new(kick_id, 36, 4096).with_key_range(36, 36));

        // Trigger open hi-hat and kick
        assert_eq!(sampler.note_on(46, 127), 1);
        assert_eq!(sampler.note_on(36, 127), 1);
        assert_eq!(sampler.active_voice_count(), 2);
        assert_eq!(sampler.active_voices_in_choke_group(1), 1);

        let mut l = [0.0f32; 64];
        let mut r = [0.0f32; 64];
        sampler.render_block(&mut l, &mut r);
        // Both open HH (0.6) and kick (0.3) playing => ~0.9
        assert!((l[32] - 0.9).abs() < 1e-4);

        // Trigger closed hi-hat in choke group 1 => open HH immediately enters Choking
        assert_eq!(sampler.note_on(42, 127), 1);
        assert_eq!(sampler.choking_voices_in_group(1), 1);

        // After rendering 64 samples (> 16-sample choke ramp and > 16-sample closed HH),
        // both hi-hats are done and ONLY the kick (0.3) remains active.
        sampler.render_block(&mut l, &mut r);
        assert_eq!(sampler.active_voices_in_choke_group(1), 0);
        assert_eq!(sampler.active_voice_count(), 1);
        assert!(
            (l[63] - 0.3).abs() < 1e-4,
            "only kick should remain after hi-hat choke, got {}",
            l[63]
        );
    }

    #[test]
    fn load_sliced_buffer_maps_chromatic_pads_with_choke() {
        let mut pcm = vec![0.0f32; 44_100];
        let burst = synthesize_click_burst(512, 0.85);
        for &pos in &[2_000usize, 16_000, 30_000] {
            for (i, &s) in burst.iter().enumerate() {
                pcm[pos + i] += s;
            }
        }
        let buf = Arc::new(SampleBuffer::from_mono(&pcm, 44_100.0));
        let mut sampler = Sampler::new(44_100.0);
        let created = sampler.load_sliced_buffer(buf, &TransientConfig::default(), 36, Some(2));
        assert_eq!(created, 3);
        assert_eq!(sampler.zones().len(), 3);
        assert_eq!(sampler.note_on(36, 120), 1);
        assert_eq!(sampler.note_on(37, 120), 1);
        assert_eq!(sampler.choking_voices_in_group(2), 1);

        let mut l = [0.0f32; 128];
        let mut r = [0.0f32; 128];
        sampler.render_block(&mut l, &mut r);
        assert!(l.iter().any(|&s| s.abs() > 0.01));
    }
}
