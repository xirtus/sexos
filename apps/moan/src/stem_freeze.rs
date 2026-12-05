// SPDX-License-Identifier: GPL-3.0-only
//! Content-Hashed Track Stem Freeze-to-Audio (`#![no_std]` + `alloc`).
//!
//! Features:
//! - Deterministic 64-bit content hashing ([`StemHasher`], combining FNV-1a with
//!   `SplitMix64` avalanche mixing) over MIDI notes ([`MidiNote`]), synth parameters
//!   ([`SynthParams`]), and FX chain descriptors ([`FxSlotDescriptor`]).
//! - [`StemFreezeCache`]: renders heavy synth + FX tracks once to stereo `Vec<f32>`
//!   stems ([`FrozenStem`]) and streams them at ~0% CPU during playback via zero-alloc
//!   [`FrozenStem::stream_block`] and [`FrozenStem::add_block`].
//! - Automatic content-hash invalidation: re-freezes a track *only* when its MIDI notes,
//!   synth parameters, FX chain hash, tempo/timing, or sample rate change.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::midi_ops::MidiNote;
use crate::synth_engine::{PolySynth, SynthParams, VoiceStealPolicy, Waveform};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// `SplitMix64` bijective finalizer / mixer for strong bit avalanche.
#[inline]
pub const fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Deterministic `no_std` content hasher (FNV-1a core + `SplitMix64` finalizer).
#[derive(Clone, Copy, Debug)]
pub struct StemHasher {
    state: u64,
}

impl Default for StemHasher {
    fn default() -> Self {
        Self::new()
    }
}

impl StemHasher {
    /// Create a new [`StemHasher`] initialized with the 64-bit FNV-1a offset basis.
    pub const fn new() -> Self {
        Self {
            state: FNV_OFFSET_BASIS,
        }
    }

    /// Feed a single byte via FNV-1a.
    #[inline]
    pub fn write_u8(&mut self, b: u8) {
        self.state ^= b as u64;
        self.state = self.state.wrapping_mul(FNV_PRIME);
    }

    /// Feed a byte slice via FNV-1a.
    #[inline]
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u8(b);
        }
    }

    /// Feed a boolean.
    #[inline]
    pub fn write_bool(&mut self, v: bool) {
        self.write_u8(u8::from(v));
    }

    /// Feed a `u32` in canonical little-endian byte order.
    #[inline]
    pub fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Feed a `u64` in canonical little-endian byte order.
    #[inline]
    pub fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    /// Feed a `usize` as canonical `u64`.
    #[inline]
    pub fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }

    /// Feed an `f32` with canonicalized `-0.0 -> +0.0` and canonical NaN bits.
    #[inline]
    pub fn write_f32(&mut self, v: f32) {
        let bits = if v == 0.0 {
            0.0f32.to_bits()
        } else if v.is_nan() {
            0x7fc0_0000u32
        } else {
            v.to_bits()
        };
        self.write_u32(bits);
    }

    /// Finalize with `SplitMix64` mixing.
    #[inline]
    pub const fn finish(&self) -> u64 {
        splitmix64(self.state)
    }
}

/// Serializable descriptor of a single FX insert slot for content hashing.
#[derive(Clone, Debug, PartialEq)]
pub struct FxSlotDescriptor {
    /// Stable effect type identifier (e.g. compressor=1, delay=2, reverb=3).
    pub effect_id: u32,
    /// Whether this FX slot is currently bypassed.
    pub bypassed: bool,
    /// Ordered parameter values for this FX slot.
    pub params: Vec<f32>,
}

impl FxSlotDescriptor {
    /// Construct a new FX slot descriptor.
    pub fn new(effect_id: u32, bypassed: bool, params: Vec<f32>) -> Self {
        Self {
            effect_id,
            bypassed,
            params,
        }
    }
}

/// Hash a slice of MIDI notes deterministically.
pub fn hash_midi_notes(notes: &[MidiNote]) -> u64 {
    let mut h = StemHasher::new();
    h.write_usize(notes.len());
    for n in notes {
        h.write_u64(n.start_tick);
        h.write_u64(n.duration_ticks);
        h.write_u8(n.pitch);
        h.write_u8(n.velocity);
    }
    h.finish()
}

/// Hash [`SynthParams`] deterministically.
pub fn hash_synth_params(params: &SynthParams) -> u64 {
    let mut h = StemHasher::new();
    let wf_tag: u8 = match params.waveform {
        Waveform::Sine => 0,
        Waveform::Saw => 1,
        Waveform::Square => 2,
        Waveform::Triangle => 3,
        Waveform::Wavetable => 4,
    };
    let steal_tag: u8 = match params.steal_policy {
        VoiceStealPolicy::Oldest => 0,
        VoiceStealPolicy::Quietest => 1,
        VoiceStealPolicy::OldestOrQuietest => 2,
    };
    h.write_u8(wf_tag);
    h.write_f32(params.pulse_width);
    h.write_f32(params.adsr.attack_secs);
    h.write_f32(params.adsr.decay_secs);
    h.write_f32(params.adsr.sustain_level);
    h.write_f32(params.adsr.release_secs);
    h.write_f32(params.filter_cutoff_hz);
    h.write_f32(params.filter_resonance);
    h.write_f32(params.velocity_to_amp);
    h.write_f32(params.velocity_to_cutoff);
    h.write_f32(params.master_gain);
    h.write_u8(steal_tag);
    h.finish()
}

/// Hash an ordered FX insert chain deterministically.
pub fn hash_fx_chain(slots: &[FxSlotDescriptor]) -> u64 {
    let mut h = StemHasher::new();
    h.write_usize(slots.len());
    for slot in slots {
        h.write_u32(slot.effect_id);
        h.write_bool(slot.bypassed);
        h.write_usize(slot.params.len());
        for &p in &slot.params {
            h.write_f32(p);
        }
    }
    h.finish()
}

/// Composite content fingerprint for a track's frozen stem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackFingerprint {
    /// Combined 64-bit hash over notes, synth params, FX chain, and render settings.
    pub combined: u64,
    /// Sub-hash of MIDI notes.
    pub notes_hash: u64,
    /// Sub-hash of synth parameters.
    pub synth_hash: u64,
    /// Sub-hash of the FX chain.
    pub fx_hash: u64,
}

/// Compute a deterministic [`TrackFingerprint`] for a synth + FX track.
pub fn compute_track_fingerprint(
    notes: &[MidiNote],
    synth: &SynthParams,
    fx_chain_hash: u64,
    bpm: f32,
    ppq: u32,
    sample_rate: u32,
    tail_frames: usize,
) -> TrackFingerprint {
    let notes_hash = hash_midi_notes(notes);
    let synth_hash = hash_synth_params(synth);
    let mut h = StemHasher::new();
    h.write_u64(notes_hash);
    h.write_u64(synth_hash);
    h.write_u64(fx_chain_hash);
    h.write_f32(bpm);
    h.write_u32(ppq);
    h.write_u32(sample_rate);
    h.write_usize(tail_frames);
    TrackFingerprint {
        combined: h.finish(),
        notes_hash,
        synth_hash,
        fx_hash: fx_chain_hash,
    }
}

/// A pre-rendered stereo audio stem for a single track.
#[derive(Clone, Debug)]
pub struct FrozenStem {
    /// Left channel PCM samples (`[-1.0, 1.0]` nominal).
    pub left: Vec<f32>,
    /// Right channel PCM samples (`[-1.0, 1.0]` nominal).
    pub right: Vec<f32>,
    /// Content fingerprint that produced this stem.
    pub fingerprint: TrackFingerprint,
    /// Sample rate in Hz at which this stem was rendered.
    pub sample_rate: u32,
    /// Monotonic render count for this track (increments on every freeze/re-freeze).
    pub render_generation: u64,
}

impl FrozenStem {
    /// Length of the frozen stem in stereo frames.
    #[inline]
    pub fn len_frames(&self) -> usize {
        self.left.len().min(self.right.len())
    }

    /// Returns `true` if the stem has zero frames.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len_frames() == 0
    }

    /// Heap memory footprint of the stereo PCM buffers in bytes.
    #[inline]
    pub fn memory_bytes(&self) -> usize {
        (self.left.len() + self.right.len()) * core::mem::size_of::<f32>()
    }

    /// Maximum absolute sample amplitude across both channels.
    pub fn peak_amplitude(&self) -> f32 {
        let len = self.len_frames();
        let mut peak = 0.0f32;
        for i in 0..len {
            let a = self.left[i].abs().max(self.right[i].abs());
            if a > peak {
                peak = a;
            }
        }
        peak
    }

    /// Zero-allocation playback streaming: copies frames starting at `start_frame`
    /// into `out_left` / `out_right`, zero-filling any samples past the end of the stem.
    ///
    /// Returns the number of active frames copied from the stem.
    pub fn stream_block(
        &self,
        start_frame: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
    ) -> usize {
        let block_len = out_left.len().min(out_right.len());
        let stem_len = self.len_frames();
        if start_frame >= stem_len || block_len == 0 {
            out_left[..block_len].fill(0.0);
            out_right[..block_len].fill(0.0);
            return 0;
        }
        let avail = (stem_len - start_frame).min(block_len);
        out_left[..avail].copy_from_slice(&self.left[start_frame..start_frame + avail]);
        out_right[..avail].copy_from_slice(&self.right[start_frame..start_frame + avail]);
        if avail < block_len {
            out_left[avail..block_len].fill(0.0);
            out_right[avail..block_len].fill(0.0);
        }
        avail
    }

    /// Zero-allocation mix-bus accumulation: adds `stem * gain` starting at `start_frame`
    /// into `out_left` / `out_right`. Returns the number of active frames summed.
    pub fn add_block(
        &self,
        start_frame: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
        gain: f32,
    ) -> usize {
        let block_len = out_left.len().min(out_right.len());
        let stem_len = self.len_frames();
        if start_frame >= stem_len || block_len == 0 {
            return 0;
        }
        let avail = (stem_len - start_frame).min(block_len);
        let src_l = &self.left[start_frame..start_frame + avail];
        let src_r = &self.right[start_frame..start_frame + avail];
        for i in 0..avail {
            out_left[i] += src_l[i] * gain;
            out_right[i] += src_r[i] * gain;
        }
        avail
    }
}

/// Cache hit / miss / invalidation telemetry for [`StemFreezeCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FreezeStats {
    /// Number of cache hits where rendering was completely skipped.
    pub hits: u64,
    /// Number of cache misses (initial freezes + re-freezes).
    pub misses: u64,
    /// Number of times an existing cached stem was invalidated due to content changes.
    pub invalidations: u64,
    /// Total offline stem renders performed.
    pub total_renders: u64,
}

/// Content-hashed cache of pre-rendered stereo audio stems per track.
///
/// Tracks are rendered once to stereo `Vec<f32>` buffers and streamed at ~0% CPU
/// during playback, automatically invalidating and re-freezing *only* when a track's
/// MIDI notes, synth parameters, FX chain hash, or timing/sample-rate change.
#[derive(Clone, Debug, Default)]
pub struct StemFreezeCache {
    stems: BTreeMap<usize, FrozenStem>,
    stats: FreezeStats,
}

impl StemFreezeCache {
    /// Create an empty [`StemFreezeCache`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Return cache hit/miss/invalidation statistics.
    #[inline]
    pub const fn stats(&self) -> FreezeStats {
        self.stats
    }

    /// Number of currently frozen tracks in the cache.
    #[inline]
    pub fn frozen_track_count(&self) -> usize {
        self.stems.len()
    }

    /// Total PCM memory used across all cached stems in bytes.
    pub fn memory_bytes(&self) -> usize {
        self.stems.values().map(FrozenStem::memory_bytes).sum()
    }

    /// Returns `true` if `track_id` currently has a frozen stem in cache.
    #[inline]
    pub fn is_frozen(&self, track_id: usize) -> bool {
        self.stems.contains_key(&track_id)
    }

    /// Returns `true` if `track_id` has a cached stem whose combined content hash
    /// and sample rate match `content_hash` and `sample_rate`.
    #[inline]
    pub fn is_valid(&self, track_id: usize, content_hash: u64, sample_rate: u32) -> bool {
        self.stems.get(&track_id).is_some_and(|s| {
            s.fingerprint.combined == content_hash && s.sample_rate == sample_rate
        })
    }

    /// Borrow a cached [`FrozenStem`] without modifying stats.
    #[inline]
    pub fn get(&self, track_id: usize) -> Option<&FrozenStem> {
        self.stems.get(&track_id)
    }

    /// Return the cached [`FrozenStem`] if its fingerprint & sample rate match;
    /// otherwise invoke `render_fn` once, replace the cached stem, and return it.
    pub fn get_or_freeze<F>(
        &mut self,
        track_id: usize,
        fingerprint: TrackFingerprint,
        sample_rate: u32,
        render_fn: F,
    ) -> &FrozenStem
    where
        F: FnOnce() -> (Vec<f32>, Vec<f32>),
    {
        if self.is_valid(track_id, fingerprint.combined, sample_rate) {
            self.stats.hits += 1;
            return self.stems.get(&track_id).expect("verified stem exists");
        }

        let prev_gen = match self.stems.get(&track_id) {
            Some(old) => {
                self.stats.invalidations += 1;
                old.render_generation
            }
            None => 0,
        };
        self.stats.misses += 1;
        self.stats.total_renders += 1;

        let (mut left, mut right) = render_fn();
        let len = left.len().min(right.len());
        left.truncate(len);
        right.truncate(len);

        let stem = FrozenStem {
            left,
            right,
            fingerprint,
            sample_rate,
            render_generation: prev_gen + 1,
        };
        self.stems.insert(track_id, stem);
        self.stems.get(&track_id).expect("just inserted stem")
    }

    /// Freeze (or return cached) stereo stem for a `PolySynth` + FX track.
    ///
    /// Computes the content fingerprint over `(notes, synth_params, fx_chain_hash, bpm, ppq,
    /// sample_rate, tail_frames)`. On a cache hit, neither `PolySynth` nor `fx_process` runs.
    /// On a cache miss or invalidation, renders all MIDI notes offline through [`PolySynth`],
    /// runs `fx_process(&mut left, &mut right)`, and caches the resulting stereo stem.
    #[allow(clippy::too_many_arguments)]
    pub fn freeze_synth_track<F>(
        &mut self,
        track_id: usize,
        notes: &[MidiNote],
        synth_params: &SynthParams,
        fx_chain_hash: u64,
        bpm: f32,
        ppq: u32,
        sample_rate: u32,
        tail_frames: usize,
        fx_process: F,
    ) -> &FrozenStem
    where
        F: FnOnce(&mut [f32], &mut [f32]),
    {
        let fp = compute_track_fingerprint(
            notes,
            synth_params,
            fx_chain_hash,
            bpm,
            ppq,
            sample_rate,
            tail_frames,
        );
        self.get_or_freeze(track_id, fp, sample_rate, || {
            let (mut left, mut right) =
                render_midi_synth_offline(notes, synth_params, bpm, ppq, sample_rate, tail_frames);
            fx_process(&mut left, &mut right);
            (left, right)
        })
    }

    /// Stream a frozen track's audio block into `out_left` / `out_right` at ~0% CPU.
    /// Returns `true` if the track was frozen and streamed, or `false` if not frozen.
    pub fn stream_track(
        &self,
        track_id: usize,
        start_frame: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
    ) -> bool {
        if let Some(stem) = self.stems.get(&track_id) {
            stem.stream_block(start_frame, out_left, out_right);
            true
        } else {
            false
        }
    }

    /// Accumulate a frozen track's audio block into a stereo mix bus.
    /// Returns `true` if the track was frozen and summed, or `false` if not frozen.
    pub fn add_track_to_bus(
        &self,
        track_id: usize,
        start_frame: usize,
        out_left: &mut [f32],
        out_right: &mut [f32],
        gain: f32,
    ) -> bool {
        if let Some(stem) = self.stems.get(&track_id) {
            stem.add_block(start_frame, out_left, out_right, gain);
            true
        } else {
            false
        }
    }

    /// Explicitly invalidate and remove a track's frozen stem.
    pub fn invalidate(&mut self, track_id: usize) -> bool {
        if self.stems.remove(&track_id).is_some() {
            self.stats.invalidations += 1;
            true
        } else {
            false
        }
    }

    /// Unfreeze a track and return its previously cached [`FrozenStem`], if any.
    pub fn unfreeze(&mut self, track_id: usize) -> Option<FrozenStem> {
        self.stems.remove(&track_id)
    }

    /// Drop all frozen stems from the cache.
    pub fn clear(&mut self) {
        self.stems.clear();
    }
}

/// Convert a MIDI tick position to a sample frame index at `(bpm, ppq, sample_rate)`.
#[inline]
pub fn ticks_to_samples(tick: u64, bpm: f32, ppq: u32, sample_rate: u32) -> usize {
    let safe_bpm = bpm.max(1.0) as f64;
    let safe_ppq = ppq.max(1) as f64;
    let sr = sample_rate.max(1) as f64;
    let secs = (tick as f64) * 60.0 / (safe_bpm * safe_ppq);
    (secs * sr + 0.5) as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MidiSampleEvent {
    sample: usize,
    is_note_on: bool,
    pitch: u8,
    velocity: u8,
}

/// Offline-render a list of MIDI notes through [`PolySynth`] into stereo `Vec<f32>` buffers.
pub fn render_midi_synth_offline(
    notes: &[MidiNote],
    synth_params: &SynthParams,
    bpm: f32,
    ppq: u32,
    sample_rate: u32,
    tail_frames: usize,
) -> (Vec<f32>, Vec<f32>) {
    if notes.is_empty() {
        return (vec![0.0; tail_frames], vec![0.0; tail_frames]);
    }

    let mut events = Vec::with_capacity(notes.len() * 2);
    let mut last_sample: usize = 0;

    for n in notes {
        let on_sample = ticks_to_samples(n.start_tick, bpm, ppq, sample_rate);
        let off_sample = ticks_to_samples(
            n.start_tick.saturating_add(n.duration_ticks),
            bpm,
            ppq,
            sample_rate,
        )
        .max(on_sample + 1);
        last_sample = last_sample.max(off_sample);

        events.push(MidiSampleEvent {
            sample: on_sample,
            is_note_on: true,
            pitch: n.pitch,
            velocity: n.velocity,
        });
        events.push(MidiSampleEvent {
            sample: off_sample,
            is_note_on: false,
            pitch: n.pitch,
            velocity: 0,
        });
    }

    // Sort by sample timestamp; process note-off before note-on at identical timestamps
    // to prevent voice-stealing glitches on back-to-back legato notes of the same pitch.
    events.sort_unstable_by(|a, b| {
        a.sample
            .cmp(&b.sample)
            .then_with(|| a.is_note_on.cmp(&b.is_note_on))
    });

    let total_frames = last_sample.saturating_add(tail_frames);
    let mut left = vec![0.0f32; total_frames];
    let mut right = vec![0.0f32; total_frames];

    let mut synth = PolySynth::new(sample_rate.max(1) as f32);
    synth.params = *synth_params;

    let mut ev_idx = 0usize;
    for frame in 0..total_frames {
        while ev_idx < events.len() && events[ev_idx].sample == frame {
            let ev = events[ev_idx];
            if ev.is_note_on {
                synth.note_on(ev.pitch, ev.velocity);
            } else {
                synth.note_off(ev.pitch);
            }
            ev_idx += 1;
        }
        let [l, r] = synth.process_sample();
        left[frame] = l;
        right[frame] = r;
    }

    (left, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation_fx::{FreeverbStereo, PingPongDelay};

    const SR: u32 = 44_100;

    fn sample_notes() -> Vec<MidiNote> {
        vec![
            MidiNote::new(0, 480, 60, 100),
            MidiNote::new(480, 480, 64, 96),
            MidiNote::new(960, 480, 67, 110),
        ]
    }

    fn sample_fx_chain() -> Vec<FxSlotDescriptor> {
        vec![
            FxSlotDescriptor::new(1, false, vec![-12.0, 4.0, 6.0]),
            FxSlotDescriptor::new(2, false, vec![0.35, 0.25, 0.4]),
        ]
    }

    #[test]
    fn content_fingerprint_is_deterministic_and_sensitive_to_every_input() {
        let notes = sample_notes();
        let synth = SynthParams::default();
        let fx = sample_fx_chain();
        let fx_hash = hash_fx_chain(&fx);

        let fp1 = compute_track_fingerprint(&notes, &synth, fx_hash, 120.0, 480, SR, 4096);
        let fp2 = compute_track_fingerprint(&notes, &synth, fx_hash, 120.0, 480, SR, 4096);
        assert_eq!(fp1, fp2);

        // Changing a single note's velocity changes notes_hash & combined.
        let mut notes_edited = notes.clone();
        notes_edited[1].velocity = 95;
        let fp_notes =
            compute_track_fingerprint(&notes_edited, &synth, fx_hash, 120.0, 480, SR, 4096);
        assert_ne!(fp1.notes_hash, fp_notes.notes_hash);
        assert_ne!(fp1.combined, fp_notes.combined);

        // Changing a synth parameter changes synth_hash & combined.
        let mut synth_edited = synth;
        synth_edited.filter_cutoff_hz = 2_500.0;
        let fp_synth =
            compute_track_fingerprint(&notes, &synth_edited, fx_hash, 120.0, 480, SR, 4096);
        assert_ne!(fp1.synth_hash, fp_synth.synth_hash);
        assert_ne!(fp1.combined, fp_synth.combined);

        // Toggling FX bypass or changing an FX param changes fx_hash & combined.
        let mut fx_edited = fx.clone();
        fx_edited[0].bypassed = true;
        let fx_hash_edited = hash_fx_chain(&fx_edited);
        let fp_fx =
            compute_track_fingerprint(&notes, &synth, fx_hash_edited, 120.0, 480, SR, 4096);
        assert_ne!(fp1.fx_hash, fp_fx.fx_hash);
        assert_ne!(fp1.combined, fp_fx.combined);
    }

    #[test]
    fn stem_freeze_cache_hits_on_unchanged_and_invalidates_only_on_change() {
        let mut cache = StemFreezeCache::new();
        let notes = sample_notes();
        let mut synth = SynthParams::default();
        let mut fx = sample_fx_chain();

        let mut render_invocations = 0u32;

        // 1. First freeze -> miss & render.
        {
            let fx_hash = hash_fx_chain(&fx);
            let stem = cache.freeze_synth_track(
                0,
                &notes,
                &synth,
                fx_hash,
                120.0,
                480,
                SR,
                2048,
                |l, r| {
                    render_invocations += 1;
                    let mut delay = PingPongDelay::new(SR as f32, 120.0);
                    for i in 0..l.len() {
                        let [ol, or] = delay.process_sample([l[i], r[i]]);
                        l[i] = ol;
                        r[i] = or;
                    }
                },
            );
            assert!(stem.len_frames() > 2048);
            assert!(stem.peak_amplitude() > 0.01);
            assert_eq!(stem.render_generation, 1);
        }
        assert_eq!(render_invocations, 1);
        assert_eq!(cache.stats().hits, 0);
        assert_eq!(cache.stats().misses, 1);
        assert_eq!(cache.stats().invalidations, 0);

        // 2. Repeated call with identical notes/synth/FX -> cache hit, closure NOT called!
        {
            let fx_hash = hash_fx_chain(&fx);
            let stem = cache.freeze_synth_track(
                0,
                &notes,
                &synth,
                fx_hash,
                120.0,
                480,
                SR,
                2048,
                |_l, _r| {
                    render_invocations += 1;
                },
            );
            assert_eq!(stem.render_generation, 1);
        }
        assert_eq!(render_invocations, 1, "cache hit must skip re-render");
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 1);

        // 3. Edit a MIDI note -> automatic invalidation and re-freeze!
        let mut notes2 = notes.clone();
        notes2[0].pitch = 62;
        {
            let fx_hash = hash_fx_chain(&fx);
            let stem = cache.freeze_synth_track(
                0,
                &notes2,
                &synth,
                fx_hash,
                120.0,
                480,
                SR,
                2048,
                |_l, _r| {
                    render_invocations += 1;
                },
            );
            assert_eq!(stem.render_generation, 2);
        }
        assert_eq!(render_invocations, 2);
        assert_eq!(cache.stats().invalidations, 1);

        // 4. Edit FX parameter -> automatic invalidation and re-freeze!
        fx[1].params[0] = 0.65;
        {
            let fx_hash = hash_fx_chain(&fx);
            let stem = cache.freeze_synth_track(
                0,
                &notes2,
                &synth,
                fx_hash,
                120.0,
                480,
                SR,
                2048,
                |l, r| {
                    render_invocations += 1;
                    let mut verb = FreeverbStereo::new(SR as f32);
                    for i in 0..l.len() {
                        let [ol, or] = verb.process_sample([l[i], r[i]]);
                        l[i] = ol;
                        r[i] = or;
                    }
                },
            );
            assert_eq!(stem.render_generation, 3);
        }
        assert_eq!(render_invocations, 3);
        assert_eq!(cache.stats().invalidations, 2);

        // 5. Edit synth waveform -> automatic invalidation and re-freeze!
        synth.waveform = Waveform::Square;
        {
            let fx_hash = hash_fx_chain(&fx);
            let stem = cache.freeze_synth_track(
                0,
                &notes2,
                &synth,
                fx_hash,
                120.0,
                480,
                SR,
                2048,
                |_l, _r| {
                    render_invocations += 1;
                },
            );
            assert_eq!(stem.render_generation, 4);
        }
        assert_eq!(render_invocations, 4);
        assert_eq!(cache.stats().invalidations, 3);
    }

    #[test]
    fn frozen_stem_streams_exact_blocks_and_sums_into_mix_bus() {
        let mut cache = StemFreezeCache::new();
        let notes = vec![MidiNote::new(0, 240, 69, 120)];
        let synth = SynthParams::default();
        let fp = compute_track_fingerprint(&notes, &synth, 0, 120.0, 480, SR, 1024);

        cache.freeze_synth_track(7, &notes, &synth, 0, 120.0, 480, SR, 1024, |_, _| {});
        assert!(cache.is_frozen(7));
        assert!(cache.is_valid(7, fp.combined, SR));
        assert!(cache.memory_bytes() > 0);

        let total = cache.get(7).unwrap().len_frames();
        let mut block_l = [0.0f32; 256];
        let mut block_r = [0.0f32; 256];

        // Stream from interior and verify exact sample match against cached stem.
        assert!(cache.stream_track(7, 512, &mut block_l, &mut block_r));
        let stem = cache.get(7).unwrap();
        assert_eq!(&block_l[..], &stem.left[512..512 + 256]);
        assert_eq!(&block_r[..], &stem.right[512..512 + 256]);

        // Stream past end of stem -> cleanly zero-filled.
        assert!(cache.stream_track(7, total + 100, &mut block_l, &mut block_r));
        assert!(block_l.iter().all(|&s| s == 0.0));
        assert!(block_r.iter().all(|&s| s == 0.0));

        // Mix-bus accumulation with gain 0.5.
        let mut bus_l = [0.0f32; 128];
        let mut bus_r = [0.0f32; 128];
        assert!(cache.add_track_to_bus(7, 256, &mut bus_l, &mut bus_r, 0.5));
        for i in 0..128 {
            assert!((bus_l[i] - 0.5 * stem.left[256 + i]).abs() < 1e-6);
            assert!((bus_r[i] - 0.5 * stem.right[256 + i]).abs() < 1e-6);
        }

        // Unfrozen track returns false.
        assert!(!cache.stream_track(99, 0, &mut block_l, &mut block_r));
    }

    #[test]
    fn independent_tracks_do_not_invalidate_each_other() {
        let mut cache = StemFreezeCache::new();
        let notes_a = vec![MidiNote::new(0, 480, 60, 100)];
        let notes_b = vec![MidiNote::new(0, 480, 72, 100)];
        let synth = SynthParams::default();

        cache.freeze_synth_track(1, &notes_a, &synth, 11, 120.0, 480, SR, 512, |_, _| {});
        cache.freeze_synth_track(2, &notes_b, &synth, 22, 120.0, 480, SR, 512, |_, _| {});
        assert_eq!(cache.frozen_track_count(), 2);

        // Mutate track 1 only.
        let notes_a2 = vec![MidiNote::new(0, 480, 61, 100)];
        cache.freeze_synth_track(1, &notes_a2, &synth, 11, 120.0, 480, SR, 512, |_, _| {});

        // Track 2 remains valid and hits cache without re-rendering.
        let mut t2_rendered = false;
        cache.freeze_synth_track(2, &notes_b, &synth, 22, 120.0, 480, SR, 512, |_, _| {
            t2_rendered = true;
        });
        assert!(!t2_rendered, "editing track 1 must not invalidate track 2");
        assert_eq!(cache.get(1).unwrap().render_generation, 2);
        assert_eq!(cache.get(2).unwrap().render_generation, 1);
    }
}
