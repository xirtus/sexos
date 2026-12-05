// SPDX-License-Identifier: GPL-3.0-only
//! Tempo-synced polyphonic MIDI Arpeggiator (`#![no_std]` + `alloc`).
//!
//! Features:
//! - Modes: [`ArpMode::Up`], [`ArpMode::Down`], [`ArpMode::UpDown`], [`ArpMode::DownUp`],
//!   [`ArpMode::Order`], [`ArpMode::Chord`], and deterministic [`ArpMode::Random`].
//! - Octave span `1..=4`, straight and triplet note divisions (`1/4` through `1/32T`).
//! - Gate length `5..=100%`, MPC-style pair swing `50..=75%`, per-step ratchet/retrigger `1..=4`.
//! - Hardware-style latch/hold mode (releasing all keys arms a fresh chord on the next press).
//! - Sample-accurate block processing via [`Arpeggiator::advance`] with zero long-term tempo drift.

use alloc::vec::Vec;

/// Maximum polyphonic held/latched input notes tracked by the arpeggiator.
pub const MAX_HELD_NOTES: usize = 32;

/// Arpeggiator playback order mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpMode {
    /// Ascending pitch order across the configured octave span.
    Up,
    /// Descending pitch order across the configured octave span.
    Down,
    /// Ascending then descending without repeating turnaround extremes.
    UpDown,
    /// Descending then ascending without repeating turnaround extremes.
    DownUp,
    /// In the chronological order notes were pressed, repeated across octaves.
    Order,
    /// Triggers all expanded chord tones simultaneously on every step.
    Chord,
    /// Deterministic PRNG selection from the expanded note pool on each step.
    Random,
}

/// Tempo-synced musical note division for each arpeggiator step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpRate {
    /// Quarter note (`1/4`, 1.0 beat).
    Quarter,
    /// Eighth note (`1/8`, 0.5 beat).
    Eighth,
    /// Sixteenth note (`1/16`, 0.25 beat).
    Sixteenth,
    /// Thirty-second note (`1/32`, 0.125 beat).
    ThirtySecond,
    /// Quarter-note triplet (`1/4T`, 2/3 beat).
    QuarterTriplet,
    /// Eighth-note triplet (`1/8T`, 1/3 beat).
    EighthTriplet,
    /// Sixteenth-note triplet (`1/16T`, 1/6 beat).
    SixteenthTriplet,
    /// Thirty-second-note triplet (`1/32T`, 1/12 beat).
    ThirtySecondTriplet,
}

impl ArpRate {
    /// Duration of one straight step in quarter-note beats.
    #[inline]
    pub const fn beats(self) -> f64 {
        match self {
            ArpRate::Quarter => 1.0,
            ArpRate::Eighth => 0.5,
            ArpRate::Sixteenth => 0.25,
            ArpRate::ThirtySecond => 0.125,
            ArpRate::QuarterTriplet => 2.0 / 3.0,
            ArpRate::EighthTriplet => 1.0 / 3.0,
            ArpRate::SixteenthTriplet => 1.0 / 6.0,
            ArpRate::ThirtySecondTriplet => 1.0 / 12.0,
        }
    }
}

/// Event kind emitted by [`Arpeggiator::advance`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpEventKind {
    /// MIDI Note-On trigger.
    NoteOn,
    /// MIDI Note-Off release.
    NoteOff,
}

/// Sample-accurate MIDI event emitted during [`Arpeggiator::advance`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArpEvent {
    /// Zero-based sample offset within the current block (`0..num_samples`).
    pub sample_offset: usize,
    /// MIDI pitch (`0..=127`).
    pub pitch: u8,
    /// MIDI velocity (`0..=127`).
    pub velocity: u8,
    /// Note-On or Note-Off.
    pub kind: ArpEventKind,
}

/// Configuration parameters for [`Arpeggiator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArpConfig {
    /// Pattern direction/selection mode.
    pub mode: ArpMode,
    /// Tempo-synced step division.
    pub rate: ArpRate,
    /// Number of octaves to span (`1..=4`).
    pub octave_span: u8,
    /// Gate length as a percentage of substep duration (`5..=100`).
    pub gate_pct: u8,
    /// Pair swing percentage (`50..=75`, where `50` is straight and `67` is triplet feel).
    pub swing_pct: u8,
    /// Retrigger/ratchet subdivisions per step (`1..=4`).
    pub ratchet: u8,
    /// Hold/latch mode: notes stay active after physical key release.
    pub latch: bool,
    /// Initial seed for deterministic [`ArpMode::Random`] PRNG.
    pub seed: u64,
}

impl Default for ArpConfig {
    fn default() -> Self {
        Self {
            mode: ArpMode::Up,
            rate: ArpRate::Sixteenth,
            octave_span: 1,
            gate_pct: 80,
            swing_pct: 50,
            ratchet: 1,
            latch: false,
            seed: 0x5EED_A2B1_C3D4_E5F6,
        }
    }
}

impl ArpConfig {
    /// Return a copy with all numeric fields clamped to their valid bounds.
    #[inline]
    pub const fn clamped(self) -> Self {
        let octave_span = if self.octave_span < 1 {
            1
        } else if self.octave_span > 4 {
            4
        } else {
            self.octave_span
        };
        let gate_pct = if self.gate_pct < 5 {
            5
        } else if self.gate_pct > 100 {
            100
        } else {
            self.gate_pct
        };
        let swing_pct = if self.swing_pct < 50 {
            50
        } else if self.swing_pct > 75 {
            75
        } else {
            self.swing_pct
        };
        let ratchet = if self.ratchet < 1 {
            1
        } else if self.ratchet > 4 {
            4
        } else {
            self.ratchet
        };
        let seed = if self.seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            self.seed
        };
        Self {
            mode: self.mode,
            rate: self.rate,
            octave_span,
            gate_pct,
            swing_pct,
            ratchet,
            latch: self.latch,
            seed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeldNote {
    pitch: u8,
    velocity: u8,
    order: u64,
}

#[derive(Clone, Copy, Debug)]
struct ActiveNote {
    pitch: u8,
    remaining_samples: f64,
}

/// Deterministic xorshift64* PRNG for [`ArpMode::Random`].
#[derive(Clone, Copy, Debug)]
struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    #[inline]
    const fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    #[inline]
    fn next_index(&mut self, len: usize) -> usize {
        if len <= 1 {
            0
        } else {
            (self.next_u64() as usize) % len
        }
    }
}

/// Tempo-synced polyphonic MIDI Arpeggiator.
#[derive(Clone, Debug)]
pub struct Arpeggiator {
    config: ArpConfig,
    /// Notes currently physically depressed on the controller.
    physically_held: Vec<u8>,
    /// Active chord pool (mirrors held notes when unlatched, or latched notes when latched).
    pool: Vec<HeldNote>,
    /// Monotonic press counter for [`ArpMode::Order`].
    next_order: u64,
    /// Sounding notes awaiting gate expiration.
    active_notes: Vec<ActiveNote>,
    /// Pending note-offs queued outside `advance` (e.g., on `clear` or unlatching).
    pending_note_offs: Vec<u8>,
    /// Notes cached for the current step so ratchets retrigger identical pitches.
    current_step_notes: Vec<(u8, u8)>,
    /// Reusable output event buffer returned by [`Self::advance`].
    events: Vec<ArpEvent>,
    /// Current step index in the pattern.
    step_index: usize,
    /// Current ratchet substep (`0..config.ratchet`).
    substep_index: u8,
    /// Even (`0`) vs odd (`1`) step parity for swing timing.
    pair_phase: u8,
    /// Fractional samples remaining until the next substep boundary.
    samples_until_next_substep: f64,
    /// Deterministic PRNG state for [`ArpMode::Random`].
    rng: XorShift64,
}

impl Default for Arpeggiator {
    fn default() -> Self {
        Self::new(ArpConfig::default())
    }
}

impl Arpeggiator {
    /// Create a new [`Arpeggiator`] with the given configuration.
    pub fn new(config: ArpConfig) -> Self {
        let config = config.clamped();
        Self {
            rng: XorShift64::new(config.seed),
            config,
            physically_held: Vec::with_capacity(MAX_HELD_NOTES),
            pool: Vec::with_capacity(MAX_HELD_NOTES),
            next_order: 0,
            active_notes: Vec::with_capacity(MAX_HELD_NOTES * 4),
            pending_note_offs: Vec::with_capacity(MAX_HELD_NOTES * 4),
            current_step_notes: Vec::with_capacity(MAX_HELD_NOTES * 4),
            events: Vec::with_capacity(128),
            step_index: 0,
            substep_index: 0,
            pair_phase: 0,
            samples_until_next_substep: 0.0,
        }
    }

    /// Current configuration snapshot.
    #[inline]
    pub const fn config(&self) -> ArpConfig {
        self.config
    }

    /// Set arpeggiator mode.
    #[inline]
    pub fn set_mode(&mut self, mode: ArpMode) {
        self.config.mode = mode;
    }

    /// Set tempo-synced note division.
    #[inline]
    pub fn set_rate(&mut self, rate: ArpRate) {
        self.config.rate = rate;
    }

    /// Set octave span (clamped to `1..=4`).
    #[inline]
    pub fn set_octave_span(&mut self, octaves: u8) {
        self.config.octave_span = octaves.clamp(1, 4);
    }

    /// Set gate length percentage (clamped to `5..=100`).
    #[inline]
    pub fn set_gate_pct(&mut self, gate_pct: u8) {
        self.config.gate_pct = gate_pct.clamp(5, 100);
    }

    /// Set pair swing percentage (clamped to `50..=75`).
    #[inline]
    pub fn set_swing_pct(&mut self, swing_pct: u8) {
        self.config.swing_pct = swing_pct.clamp(50, 75);
    }

    /// Set per-step ratchet/retrigger count (clamped to `1..=4`).
    #[inline]
    pub fn set_ratchet(&mut self, ratchet: u8) {
        self.config.ratchet = ratchet.clamp(1, 4);
        if self.substep_index >= self.config.ratchet {
            self.substep_index = 0;
        }
    }

    /// Enable or disable latch/hold mode.
    ///
    /// Disabling latch removes any notes that are no longer physically held and
    /// schedules Note-Offs if the pool becomes empty.
    pub fn set_latch(&mut self, latch: bool) {
        self.config.latch = latch;
        if !latch {
            self.pool
                .retain(|n| self.physically_held.contains(&n.pitch));
            if self.pool.is_empty() {
                self.schedule_all_active_note_offs();
                self.reset_phase_internal();
            }
        }
    }

    /// Reset deterministic PRNG seed for [`ArpMode::Random`].
    #[inline]
    pub fn set_seed(&mut self, seed: u64) {
        let s = if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        };
        self.config.seed = s;
        self.rng = XorShift64::new(s);
    }

    /// Number of notes currently in the active arpeggiator pool (held or latched).
    #[inline]
    pub fn pool_len(&self) -> usize {
        self.pool.len()
    }

    /// Reset step index and timing phase without clearing held/latched notes.
    pub fn reset_transport(&mut self) {
        self.reset_phase_internal();
    }

    /// Clear all held and latched notes, queueing Note-Offs for any sounding notes.
    pub fn clear(&mut self) {
        self.physically_held.clear();
        self.pool.clear();
        self.current_step_notes.clear();
        self.schedule_all_active_note_offs();
        self.reset_phase_internal();
    }

    /// Register an incoming MIDI Note-On.
    ///
    /// Velocity `0` is handled as [`Self::note_off`]. In latch mode, pressing a new key
    /// after all physical keys have been released starts a fresh latched chord.
    pub fn note_on(&mut self, pitch: u8, velocity: u8) {
        let pitch = pitch.min(127);
        let velocity = velocity.min(127);
        if velocity == 0 {
            self.note_off(pitch);
            return;
        }

        // In latch mode, pressing a new note after releasing all keys replaces the old chord.
        if self.config.latch && self.physically_held.is_empty() && !self.pool.is_empty() {
            self.pool.clear();
            self.reset_phase_internal();
        }

        let was_empty = self.pool.is_empty();

        if !self.physically_held.contains(&pitch) && self.physically_held.len() < MAX_HELD_NOTES {
            self.physically_held.push(pitch);
        }

        if let Some(existing) = self.pool.iter_mut().find(|n| n.pitch == pitch) {
            existing.velocity = velocity;
        } else if self.pool.len() < MAX_HELD_NOTES {
            let order = self.next_order;
            self.next_order = self.next_order.wrapping_add(1);
            self.pool.push(HeldNote {
                pitch,
                velocity,
                order,
            });
        }

        if was_empty {
            self.reset_phase_internal();
        }
    }

    /// Register an incoming MIDI Note-Off.
    pub fn note_off(&mut self, pitch: u8) {
        let pitch = pitch.min(127);
        self.physically_held.retain(|&p| p != pitch);

        if !self.config.latch {
            self.pool.retain(|n| n.pitch != pitch);
            if self.pool.is_empty() {
                self.schedule_all_active_note_offs();
                self.reset_phase_internal();
            }
        }
    }

    /// Advance the arpeggiator by `num_samples` at the given `bpm` and `sample_rate`,
    /// returning a slice of sample-accurate [`ArpEvent`]s within `[0, num_samples)`.
    pub fn advance(&mut self, num_samples: usize, bpm: f32, sample_rate: f32) -> &[ArpEvent] {
        self.events.clear();
        if num_samples == 0 {
            return &self.events;
        }

        // Flush any Note-Offs queued outside `advance` (e.g. from `note_off` / `clear`).
        if !self.pending_note_offs.is_empty() {
            for &pitch in &self.pending_note_offs {
                self.events.push(ArpEvent {
                    sample_offset: 0,
                    pitch,
                    velocity: 0,
                    kind: ArpEventKind::NoteOff,
                });
            }
            self.pending_note_offs.clear();
        }

        let safe_bpm = if bpm.is_finite() && bpm > 0.0 {
            (bpm as f64).clamp(20.0, 999.0)
        } else {
            120.0
        };
        let safe_sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            (sample_rate as f64).clamp(8_000.0, 384_000.0)
        } else {
            48_000.0
        };

        // If no notes are held/latched, only drain any remaining active gate timers.
        if self.pool.is_empty() {
            self.drain_active_notes_only(num_samples);
            return &self.events;
        }

        let base_step_samples = (60.0 / safe_bpm) * safe_sr * self.config.rate.beats();
        let mut cursor: usize = 0;

        while cursor < num_samples {
            // Determine integer sample delta to the earliest upcoming event.
            let step_dt = if self.samples_until_next_substep < 1.0 {
                0usize
            } else {
                self.samples_until_next_substep as usize
            };

            let off_dt = self
                .active_notes
                .iter()
                .map(|n| {
                    if n.remaining_samples < 1.0 {
                        0usize
                    } else {
                        n.remaining_samples as usize
                    }
                })
                .min()
                .unwrap_or(usize::MAX);

            let next_dt = step_dt.min(off_dt);

            if cursor.saturating_add(next_dt) >= num_samples {
                let rem = (num_samples - cursor) as f64;
                self.samples_until_next_substep -= rem;
                for n in &mut self.active_notes {
                    n.remaining_samples -= rem;
                }
                break;
            }

            if next_dt > 0 {
                cursor += next_dt;
                let adv = next_dt as f64;
                self.samples_until_next_substep -= adv;
                for n in &mut self.active_notes {
                    n.remaining_samples -= adv;
                }
            }

            // 1. Emit Note-Offs for any expired gates at `cursor`.
            let mut i = 0;
            while i < self.active_notes.len() {
                if self.active_notes[i].remaining_samples < 1.0 {
                    let pitch = self.active_notes[i].pitch;
                    self.active_notes.swap_remove(i);
                    self.events.push(ArpEvent {
                        sample_offset: cursor,
                        pitch,
                        velocity: 0,
                        kind: ArpEventKind::NoteOff,
                    });
                } else {
                    i += 1;
                }
            }

            // 2. Trigger substep if due at `cursor`.
            if self.samples_until_next_substep < 1.0 {
                // Close any lingering sounding notes before retriggering (e.g. 100% gate).
                if !self.active_notes.is_empty() {
                    for n in self.active_notes.drain(..) {
                        self.events.push(ArpEvent {
                            sample_offset: cursor,
                            pitch: n.pitch,
                            velocity: 0,
                            kind: ArpEventKind::NoteOff,
                        });
                    }
                }

                let swing = self.config.swing_pct as f64;
                let step_samples = if self.pair_phase == 0 {
                    base_step_samples * (2.0 * swing / 100.0)
                } else {
                    base_step_samples * (2.0 * (100.0 - swing) / 100.0)
                };
                let ratchet = self.config.ratchet.max(1) as f64;
                let substep_samples = (step_samples / ratchet).max(1.0);
                let gate_samples = (substep_samples * (self.config.gate_pct as f64 / 100.0))
                    .max(1.0)
                    .min(substep_samples);

                if self.substep_index == 0 {
                    self.populate_current_step_notes();
                }

                for &(pitch, velocity) in &self.current_step_notes {
                    self.events.push(ArpEvent {
                        sample_offset: cursor,
                        pitch,
                        velocity,
                        kind: ArpEventKind::NoteOn,
                    });
                    self.active_notes.push(ActiveNote {
                        pitch,
                        remaining_samples: gate_samples,
                    });
                }

                self.substep_index += 1;
                if self.substep_index >= self.config.ratchet {
                    self.substep_index = 0;
                    self.step_index = self.step_index.wrapping_add(1);
                    self.pair_phase ^= 1;
                }

                self.samples_until_next_substep += substep_samples;
            }
        }

        &self.events
    }

    fn drain_active_notes_only(&mut self, num_samples: usize) {
        if self.active_notes.is_empty() {
            return;
        }
        let mut expired: Vec<(usize, u8)> = Vec::new();
        let mut i = 0;
        while i < self.active_notes.len() {
            let rem = self.active_notes[i].remaining_samples;
            let dt = if rem < 1.0 { 0 } else { rem as usize };
            if dt < num_samples {
                let pitch = self.active_notes[i].pitch;
                self.active_notes.swap_remove(i);
                expired.push((dt, pitch));
            } else {
                self.active_notes[i].remaining_samples -= num_samples as f64;
                i += 1;
            }
        }
        expired.sort_by_key(|&(offset, pitch)| (offset, pitch));
        for (offset, pitch) in expired {
            self.events.push(ArpEvent {
                sample_offset: offset,
                pitch,
                velocity: 0,
                kind: ArpEventKind::NoteOff,
            });
        }
    }

    fn schedule_all_active_note_offs(&mut self) {
        for n in self.active_notes.drain(..) {
            if !self.pending_note_offs.contains(&n.pitch) {
                self.pending_note_offs.push(n.pitch);
            }
        }
    }

    fn reset_phase_internal(&mut self) {
        self.step_index = 0;
        self.substep_index = 0;
        self.pair_phase = 0;
        self.samples_until_next_substep = 0.0;
        self.current_step_notes.clear();
    }

    /// Expand the current pool across `octave_span` (`1..=4`) in either pitch-sorted
    /// or press-order form, deduplicating pitches while retaining maximum velocity.
    fn build_expanded_pool(&self, by_press_order: bool) -> Vec<(u8, u8)> {
        let octaves = self.config.octave_span.clamp(1, 4);
        let mut base: Vec<HeldNote> = self.pool.clone();
        if by_press_order {
            base.sort_by_key(|n| n.order);
        } else {
            base.sort_by_key(|n| n.pitch);
        }

        let mut expanded: Vec<(u8, u8)> = Vec::with_capacity(base.len() * octaves as usize);
        for oct in 0..octaves {
            let shift = oct * 12;
            for n in &base {
                let Some(p) = n.pitch.checked_add(shift) else {
                    continue;
                };
                if p > 127 {
                    continue;
                }
                if let Some(existing) = expanded.iter_mut().find(|(ep, _)| *ep == p) {
                    if n.velocity > existing.1 {
                        existing.1 = n.velocity;
                    }
                } else {
                    expanded.push((p, n.velocity));
                }
            }
        }

        if !by_press_order {
            expanded.sort_by_key(|&(p, _)| p);
        }
        expanded
    }

    /// Populate `self.current_step_notes` for the current `step_index` and `mode`.
    fn populate_current_step_notes(&mut self) {
        self.current_step_notes.clear();
        if self.pool.is_empty() {
            return;
        }

        let by_order = matches!(self.config.mode, ArpMode::Order);
        let expanded = self.build_expanded_pool(by_order);
        let n = expanded.len();
        if n == 0 {
            return;
        }

        match self.config.mode {
            ArpMode::Up | ArpMode::Order => {
                self.current_step_notes.push(expanded[self.step_index % n]);
            }
            ArpMode::Down => {
                let idx = (n - 1) - (self.step_index % n);
                self.current_step_notes.push(expanded[idx]);
            }
            ArpMode::UpDown => {
                let idx = if n == 1 {
                    0
                } else {
                    let cycle = 2 * n - 2;
                    let pos = self.step_index % cycle;
                    if pos < n {
                        pos
                    } else {
                        cycle - pos
                    }
                };
                self.current_step_notes.push(expanded[idx]);
            }
            ArpMode::DownUp => {
                let idx = if n == 1 {
                    0
                } else {
                    let cycle = 2 * n - 2;
                    let pos = self.step_index % cycle;
                    let up_idx = if pos < n { pos } else { cycle - pos };
                    (n - 1) - up_idx
                };
                self.current_step_notes.push(expanded[idx]);
            }
            ArpMode::Chord => {
                self.current_step_notes.extend_from_slice(&expanded);
            }
            ArpMode::Random => {
                let idx = self.rng.next_index(n);
                self.current_step_notes.push(expanded[idx]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Collect all Note-On pitches emitted over `total_samples` processed in `block_size` chunks.
    fn collect_note_ons(
        arp: &mut Arpeggiator,
        total_samples: usize,
        block_size: usize,
        bpm: f32,
        sample_rate: f32,
    ) -> Vec<(usize, u8, u8)> {
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < total_samples {
            let len = block_size.min(total_samples - pos);
            for ev in arp.advance(len, bpm, sample_rate) {
                if ev.kind == ArpEventKind::NoteOn {
                    out.push((pos + ev.sample_offset, ev.pitch, ev.velocity));
                }
            }
            pos += len;
        }
        out
    }

    #[test]
    fn arp_up_down_updown_downup_order_and_chord_sequences() {
        // 120 BPM, 48_000 Hz, 1/4 note = 24_000 samples per step.
        // 6 steps = 144_000 samples (processed in irregular 512-sample blocks).
        let sr = 48_000.0;
        let bpm = 120.0;
        let step = 24_000usize;
        let total = step * 6 - 1; // exactly 6 triggers at 0, 24k, 48k, 72k, 96k, 120k

        // Up: [60, 64, 67, 60, 64, 67]
        let mut up = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        up.note_on(67, 100);
        up.note_on(60, 100);
        up.note_on(64, 100);
        let up_events = collect_note_ons(&mut up, total, 512, bpm, sr);
        let up_pitches: Vec<u8> = up_events.iter().map(|e| e.1).collect();
        assert_eq!(up_pitches, vec![60, 64, 67, 60, 64, 67]);
        assert_eq!(
            up_events.iter().map(|e| e.0).collect::<Vec<_>>(),
            vec![0, step, step * 2, step * 3, step * 4, step * 5]
        );

        // Down: [67, 64, 60, 67, 64, 60]
        let mut down = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Down,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        down.note_on(60, 100);
        down.note_on(64, 100);
        down.note_on(67, 100);
        let down_pitches: Vec<u8> = collect_note_ons(&mut down, total, 333, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        assert_eq!(down_pitches, vec![67, 64, 60, 67, 64, 60]);

        // UpDown (non-repeating extremes): [60, 64, 67, 64, 60, 64]
        let mut updown = Arpeggiator::new(ArpConfig {
            mode: ArpMode::UpDown,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        updown.note_on(60, 100);
        updown.note_on(64, 100);
        updown.note_on(67, 100);
        let updown_pitches: Vec<u8> = collect_note_ons(&mut updown, total, 512, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        assert_eq!(updown_pitches, vec![60, 64, 67, 64, 60, 64]);

        // DownUp (non-repeating extremes): [67, 64, 60, 64, 67, 64]
        let mut downup = Arpeggiator::new(ArpConfig {
            mode: ArpMode::DownUp,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        downup.note_on(60, 100);
        downup.note_on(64, 100);
        downup.note_on(67, 100);
        let downup_pitches: Vec<u8> = collect_note_ons(&mut downup, total, 512, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        assert_eq!(downup_pitches, vec![67, 64, 60, 64, 67, 64]);

        // Order: preserves press sequence [67, 60, 64, 67, 60, 64]
        let mut order = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Order,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        order.note_on(67, 90);
        order.note_on(60, 100);
        order.note_on(64, 110);
        let order_pitches: Vec<u8> = collect_note_ons(&mut order, total, 512, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        assert_eq!(order_pitches, vec![67, 60, 64, 67, 60, 64]);

        // Chord: triggers all 3 notes simultaneously on each step
        let mut chord = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Chord,
            rate: ArpRate::Quarter,
            ..ArpConfig::default()
        });
        chord.note_on(60, 100);
        chord.note_on(64, 100);
        chord.note_on(67, 100);
        let chord_events = collect_note_ons(&mut chord, step * 2 - 1, 512, bpm, sr);
        assert_eq!(chord_events.len(), 6);
        assert_eq!(
            chord_events[0..3].iter().map(|e| (e.0, e.1)).collect::<Vec<_>>(),
            vec![(0, 60), (0, 64), (0, 67)]
        );
        assert_eq!(
            chord_events[3..6].iter().map(|e| (e.0, e.1)).collect::<Vec<_>>(),
            vec![(step, 60), (step, 64), (step, 67)]
        );
    }

    #[test]
    fn arp_octave_span_latch_and_ratchet_behavior() {
        let sr = 48_000.0;
        let bpm = 120.0;
        // 1/8 note at 120 BPM = 12_000 samples; ratchet = 3 => 4_000 samples per substep.
        let step = 12_000usize;
        let substep = 4_000usize;

        let mut arp = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::Eighth,
            octave_span: 2,
            gate_pct: 50,
            swing_pct: 50,
            ratchet: 3,
            latch: true,
            ..ArpConfig::default()
        });

        arp.note_on(60, 100);
        arp.note_on(64, 110);
        // Release both keys physically — latch must keep the chord playing!
        arp.note_off(60);
        arp.note_off(64);
        assert_eq!(arp.pool_len(), 2);

        // 4 steps = [60, 64, 72, 76], each ratcheted 3 times => 12 Note-Ons.
        let events = collect_note_ons(&mut arp, step * 4 - 1, 256, bpm, sr);
        assert_eq!(events.len(), 12);
        let pitches: Vec<u8> = events.iter().map(|e| e.1).collect();
        assert_eq!(
            pitches,
            vec![60, 60, 60, 64, 64, 64, 72, 72, 72, 76, 76, 76]
        );
        // Verify exact substep sample offsets (0, 4000, 8000, 12000, ...).
        for (i, &(offset, _, _)) in events.iter().enumerate() {
            assert_eq!(offset, i * substep);
        }

        // Pressing a new key while latched after all keys were released replaces the chord.
        arp.note_on(69, 95);
        assert_eq!(arp.pool_len(), 1);
        let next_events = collect_note_ons(&mut arp, step - 1, 256, bpm, sr);
        assert_eq!(next_events.len(), 3);
        assert!(next_events.iter().all(|e| e.1 == 69));

        // Advance just past step 1 (octave +1 => pitch 81, gate = 2000 samples, so still sounding).
        let _ = arp.advance(512, bpm, sr);
        // Disabling latch while key is released clears pool and immediately queues Note-Off for 81.
        arp.note_off(69);
        arp.set_latch(false);
        assert_eq!(arp.pool_len(), 0);
        let tail = arp.advance(256, bpm, sr);
        assert!(tail
            .iter()
            .any(|e| e.kind == ArpEventKind::NoteOff && e.pitch == 81 && e.sample_offset == 0));
    }

    #[test]
    fn arp_swing_triplets_gate_and_deterministic_random() {
        let sr = 48_000.0;
        let bpm = 120.0;
        // 1/16 note at 120 BPM = 6_000 samples.
        // At 75% swing: even step = 9_000 samples, odd step = 3_000 samples (sum = 12_000).
        let mut swung = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::Sixteenth,
            gate_pct: 50,
            swing_pct: 75,
            ..ArpConfig::default()
        });
        swung.note_on(60, 100);
        swung.note_on(67, 100);

        let mut note_ons = Vec::new();
        let mut note_offs = Vec::new();
        let total = 24_000;
        let mut pos = 0;
        while pos < total {
            let len = 512.min(total - pos);
            for ev in swung.advance(len, bpm, sr) {
                match ev.kind {
                    ArpEventKind::NoteOn => note_ons.push((pos + ev.sample_offset, ev.pitch)),
                    ArpEventKind::NoteOff => note_offs.push((pos + ev.sample_offset, ev.pitch)),
                }
            }
            pos += len;
        }
        // Step triggers at 0, 9000, 12000, 21000.
        assert_eq!(
            note_ons,
            vec![(0, 60), (9_000, 67), (12_000, 60), (21_000, 67)]
        );
        // 50% gate: first note off at 4500, second at 9000 + 1500 = 10500, third at 16500, fourth at 22500.
        assert_eq!(
            note_offs,
            vec![(4_500, 60), (10_500, 67), (16_500, 60), (22_500, 67)]
        );

        // Triplet rate: 1/8T at 120 BPM = 8_000 samples per step (3 steps per beat = 24_000).
        let mut triplet = Arpeggiator::new(ArpConfig {
            mode: ArpMode::Up,
            rate: ArpRate::EighthTriplet,
            ..ArpConfig::default()
        });
        triplet.note_on(60, 100);
        let tri_ons = collect_note_ons(&mut triplet, 24_000 - 1, 512, bpm, sr);
        assert_eq!(
            tri_ons.iter().map(|e| e.0).collect::<Vec<_>>(),
            vec![0, 8_000, 16_000]
        );

        // Random mode determinism: two instances with the same seed emit identical sequences.
        let cfg = ArpConfig {
            mode: ArpMode::Random,
            rate: ArpRate::Sixteenth,
            octave_span: 3,
            seed: 0xDEAD_BEEF_1234_5678,
            ..ArpConfig::default()
        };
        let mut r1 = Arpeggiator::new(cfg);
        let mut r2 = Arpeggiator::new(cfg);
        for p in [60, 64, 67, 71] {
            r1.note_on(p, 100);
            r2.note_on(p, 100);
        }
        let seq1: Vec<u8> = collect_note_ons(&mut r1, 6_000 * 16 - 1, 512, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        let seq2: Vec<u8> = collect_note_ons(&mut r2, 6_000 * 16 - 1, 257, bpm, sr)
            .into_iter()
            .map(|e| e.1)
            .collect();
        assert_eq!(seq1, seq2);
        assert_eq!(seq1.len(), 16);
        // Should not be degenerate (more than 1 unique pitch across 16 steps).
        assert!(seq1.iter().any(|&p| p != seq1[0]));
    }
}
