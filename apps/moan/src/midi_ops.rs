// SPDX-License-Identifier: GPL-3.0-only
//! Non-destructive MIDI operations for Moan (`no_std` + `alloc`).
//!
//! Provides pure, allocation-bounded transformations over tick-based MIDI notes:
//! - [`quantize_notes`]: grid quantization with percentage strength and odd-step swing.
//! - [`snap_to_scale`]: pitch quantization to Major, Minor, Dorian, Pentatonic Minor,
//!   or Chromatic scales relative to an arbitrary root MIDI note.
//! - [`arpeggiate`]: chord arpeggiator supporting Up, Down, and non-repeating-turnaround
//!   UpDown patterns over a target tick span.

use alloc::vec::Vec;

/// A single tick-based MIDI note event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiNote {
    /// Note-on position in MIDI ticks.
    pub start_tick: u64,
    /// Note length in MIDI ticks.
    pub duration_ticks: u64,
    /// MIDI note number (`0..=127`).
    pub pitch: u8,
    /// Note-on velocity (`0..=127`).
    pub velocity: u8,
}

impl MidiNote {
    /// Construct a [`MidiNote`] with `pitch` and `velocity` clamped to valid 7-bit MIDI bounds.
    pub const fn new(start_tick: u64, duration_ticks: u64, pitch: u8, velocity: u8) -> Self {
        let clamped_pitch = if pitch > 127 { 127 } else { pitch };
        let clamped_vel = if velocity > 127 { 127 } else { velocity };
        Self {
            start_tick,
            duration_ticks,
            pitch: clamped_pitch,
            velocity: clamped_vel,
        }
    }
}

/// Musical scale definitions for [`snap_to_scale`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleKind {
    /// Ionian major scale: `[0, 2, 4, 5, 7, 9, 11]`.
    Major,
    /// Natural minor (Aeolian) scale: `[0, 2, 3, 5, 7, 8, 10]`.
    Minor,
    /// Dorian mode: `[0, 2, 3, 5, 7, 9, 10]`.
    Dorian,
    /// Minor pentatonic scale: `[0, 3, 5, 7, 10]`.
    PentatonicMinor,
    /// All 12 chromatic semitones.
    Chromatic,
}

impl ScaleKind {
    /// Semitone intervals above the root pitch class (`0..12`).
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            ScaleKind::Major => &[0, 2, 4, 5, 7, 9, 11],
            ScaleKind::Minor => &[0, 2, 3, 5, 7, 8, 10],
            ScaleKind::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            ScaleKind::PentatonicMinor => &[0, 3, 5, 7, 10],
            ScaleKind::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }

    /// Returns `true` if `pitch` belongs to this scale rooted at `root_midi`.
    #[inline]
    pub fn contains_pitch(self, root_midi: u8, pitch: u8) -> bool {
        let rel = (pitch % 12 + 12 - (root_midi % 12)) % 12;
        self.intervals().contains(&rel)
    }
}

/// Direction pattern for [`arpeggiate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArpPattern {
    /// Ascending pitch order (`low -> high`, repeating).
    Up,
    /// Descending pitch order (`high -> low`, repeating).
    Down,
    /// Ascending then descending without repeating turnaround extremes.
    UpDown,
}

/// Non-destructively quantize note start ticks to a musical grid with strength and swing.
///
/// - `grid_ticks`: grid spacing in ticks. When `0`, returns an unmodified clone of `notes`.
/// - `strength_pct`: quantization strength (`0..=100`, values above `100` clamp to `100`).
///   `0` leaves notes untouched; `100` snaps fully to the swung grid position.
/// - `swing_pct`: odd-grid-step delay (`0..=100`, values above `100` clamp to `100`).
///   Odd grid indices (`1, 3, 5, ...`) are delayed by `(grid_ticks * swing_pct) / 200`,
///   ranging from `0` (straight) up to `grid_ticks / 2` (3:1 dotted feel).
pub fn quantize_notes(
    notes: &[MidiNote],
    grid_ticks: u64,
    strength_pct: u8,
    swing_pct: u8,
) -> Vec<MidiNote> {
    if grid_ticks == 0 {
        return notes.to_vec();
    }

    let strength = u128::from(strength_pct.min(100));
    let swing = u128::from(swing_pct.min(100));
    let grid = u128::from(grid_ticks);
    let swing_offset = (grid * swing) / 200;

    let mut out = Vec::with_capacity(notes.len());
    for &note in notes {
        let orig = u128::from(note.start_tick);
        let rem = orig % grid;
        let grid_idx = if rem * 2 >= grid {
            orig / grid + 1
        } else {
            orig / grid
        };
        let mut target = grid_idx * grid;
        if grid_idx % 2 == 1 {
            target += swing_offset;
        }

        let new_start = if strength == 0 {
            orig
        } else if strength == 100 {
            target
        } else {
            let delta = target as i128 - orig as i128;
            let rounding = if delta >= 0 { 50 } else { -50 };
            let moved = orig as i128 + (delta * strength as i128 + rounding) / 100;
            if moved < 0 { 0 } else { moved as u128 }
        };

        out.push(MidiNote {
            start_tick: new_start.min(u128::from(u64::MAX)) as u64,
            duration_ticks: note.duration_ticks,
            pitch: note.pitch,
            velocity: note.velocity,
        });
    }
    out
}

/// Snap a single MIDI pitch (`0..=127`) to the nearest pitch in `scale` rooted at `root_midi`.
///
/// Ties (equidistant semitone above and below) deterministically prefer the lower pitch
/// within `0..=127`.
pub fn snap_pitch_to_scale(pitch: u8, root_midi: u8, scale: ScaleKind) -> u8 {
    let clamped = pitch.min(127);
    if matches!(scale, ScaleKind::Chromatic) || scale.contains_pitch(root_midi, clamped) {
        return clamped;
    }

    for dist in 1u8..=12 {
        if let Some(down) = clamped.checked_sub(dist) {
            if scale.contains_pitch(root_midi, down) {
                return down;
            }
        }
        let up = clamped.saturating_add(dist);
        if up <= 127 && scale.contains_pitch(root_midi, up) {
            return up;
        }
    }
    clamped
}

/// Non-destructively snap all note pitches to the nearest note in `scale` rooted at `root_midi`.
pub fn snap_to_scale(notes: &[MidiNote], root_midi: u8, scale: ScaleKind) -> Vec<MidiNote> {
    let mut out = Vec::with_capacity(notes.len());
    for &note in notes {
        out.push(MidiNote {
            start_tick: note.start_tick,
            duration_ticks: note.duration_ticks,
            pitch: snap_pitch_to_scale(note.pitch, root_midi, scale),
            velocity: note.velocity,
        });
    }
    out
}

/// Non-destructively arpeggiate `chord_notes` across `total_ticks` using `step_ticks` steps.
///
/// - Chord tones are sorted ascending by pitch and deduplicated by pitch (retaining the
///   highest velocity for duplicate pitches).
/// - Output begins at the earliest `start_tick` among `chord_notes`.
/// - The final step is truncated if `total_ticks` is not an exact multiple of `step_ticks`.
/// - Returns an empty `Vec` if `chord_notes` is empty, `step_ticks == 0`, or `total_ticks == 0`.
pub fn arpeggiate(
    chord_notes: &[MidiNote],
    pattern: ArpPattern,
    step_ticks: u64,
    total_ticks: u64,
) -> Vec<MidiNote> {
    if chord_notes.is_empty() || step_ticks == 0 || total_ticks == 0 {
        return Vec::new();
    }

    let base_start = chord_notes
        .iter()
        .map(|n| n.start_tick)
        .min()
        .unwrap_or(0);

    // Sort ascending by pitch and deduplicate identical pitches (keeping max velocity).
    let mut sorted: Vec<MidiNote> = chord_notes.to_vec();
    sorted.sort_unstable_by_key(|n| n.pitch);
    let mut unique: Vec<MidiNote> = Vec::with_capacity(sorted.len());
    for note in sorted {
        if let Some(last) = unique.last_mut() {
            if last.pitch == note.pitch {
                if note.velocity > last.velocity {
                    last.velocity = note.velocity;
                }
                continue;
            }
        }
        unique.push(note);
    }

    let n = unique.len();
    let mut order: Vec<usize> = Vec::with_capacity(n.saturating_mul(2));
    match pattern {
        ArpPattern::Up => {
            for i in 0..n {
                order.push(i);
            }
        }
        ArpPattern::Down => {
            for i in (0..n).rev() {
                order.push(i);
            }
        }
        ArpPattern::UpDown => {
            if n == 1 {
                order.push(0);
            } else {
                for i in 0..n {
                    order.push(i);
                }
                for i in (1..n - 1).rev() {
                    order.push(i);
                }
            }
        }
    }

    let step_count = total_ticks.div_ceil(step_ticks) as usize;
    let mut out = Vec::with_capacity(step_count);
    let mut offset = 0u64;
    let mut idx = 0usize;
    while offset < total_ticks {
        let dur = step_ticks.min(total_ticks - offset);
        let src = unique[order[idx % order.len()]];
        out.push(MidiNote {
            start_tick: base_start.saturating_add(offset),
            duration_ticks: dur,
            pitch: src.pitch,
            velocity: src.velocity,
        });
        offset = offset.saturating_add(step_ticks);
        idx += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn quantize_strength_and_swing_non_destructive() {
        let input = vec![
            MidiNote::new(15, 100, 60, 100),  // near grid 0 (even)
            MidiNote::new(250, 100, 64, 90),  // near grid 240 (odd idx 1)
            MidiNote::new(470, 100, 67, 110), // near grid 480 (even idx 2)
        ];
        let original = input.clone();

        // 100% strength, 0% swing -> exact grid snap
        let straight = quantize_notes(&input, 240, 100, 0);
        assert_eq!(input, original, "input slice must remain untouched");
        assert_eq!(straight[0].start_tick, 0);
        assert_eq!(straight[1].start_tick, 240);
        assert_eq!(straight[2].start_tick, 480);

        // 50% strength, 0% swing -> halfway toward grid
        let half = quantize_notes(&input, 240, 50, 0);
        assert_eq!(half[0].start_tick, 7); // 15 -> 0, delta -15, -7.5 rounds to -8 => 7
        assert_eq!(half[1].start_tick, 245); // 250 -> 240, halfway = 245
        assert_eq!(half[2].start_tick, 475); // 470 -> 480, halfway = 475

        // 100% strength, 50% swing -> odd step (idx 1) delayed by 240 * 50 / 200 = +60 ticks
        let swung = quantize_notes(&input, 240, 100, 50);
        assert_eq!(swung[0].start_tick, 0);
        assert_eq!(swung[1].start_tick, 300);
        assert_eq!(swung[2].start_tick, 480);

        // 0% strength or 0 grid -> no change
        assert_eq!(quantize_notes(&input, 240, 0, 100), original);
        assert_eq!(quantize_notes(&input, 0, 100, 50), original);
    }

    #[test]
    fn snap_to_scale_covers_all_scales_and_roots() {
        // Chromatic octave from C4 (60) to B4 (71)
        let chromatic: Vec<MidiNote> = (60u8..72)
            .map(|p| MidiNote::new(u64::from(p - 60) * 120, 100, p, 100))
            .collect();

        // C Major: C D E F G A B (60, 62, 64, 65, 67, 69, 71)
        // Out-of-scale pitches (61, 63, 66, 68, 70) are equidistant; tie prefers lower pitch.
        let c_maj = snap_to_scale(&chromatic, 60, ScaleKind::Major);
        let pitches: Vec<u8> = c_maj.iter().map(|n| n.pitch).collect();
        assert_eq!(pitches, vec![60, 60, 62, 62, 64, 65, 65, 67, 67, 69, 69, 71]);
        for n in &c_maj {
            assert!(ScaleKind::Major.contains_pitch(60, n.pitch));
        }

        // D Dorian (root 62): D E F G A B C -> pitch classes {2, 4, 5, 7, 9, 11, 0}
        let d_dor = snap_to_scale(&chromatic, 62, ScaleKind::Dorian);
        for n in &d_dor {
            assert!(ScaleKind::Dorian.contains_pitch(62, n.pitch));
        }
        // D# (63) snaps to D (62), F# (66) snaps to F (65)
        assert_eq!(snap_pitch_to_scale(63, 62, ScaleKind::Dorian), 62);
        assert_eq!(snap_pitch_to_scale(66, 62, ScaleKind::Dorian), 65);

        // A Minor (root 69) & A Pentatonic Minor
        let a_min = snap_to_scale(&chromatic, 69, ScaleKind::Minor);
        for n in &a_min {
            assert!(ScaleKind::Minor.contains_pitch(69, n.pitch));
        }
        let a_pent = snap_to_scale(&chromatic, 69, ScaleKind::PentatonicMinor);
        for n in &a_pent {
            assert!(ScaleKind::PentatonicMinor.contains_pitch(69, n.pitch));
        }
        // In A minor pentatonic (A=69, C=72, D=62, E=64, G=67):
        // F (65) is 1 semitone above E (64) and 2 below G (67) -> snaps to 64
        assert_eq!(snap_pitch_to_scale(65, 69, ScaleKind::PentatonicMinor), 64);

        // Chromatic leaves every pitch unchanged
        let chrom = snap_to_scale(&chromatic, 60, ScaleKind::Chromatic);
        assert_eq!(chrom, chromatic);
    }

    #[test]
    fn arpeggiate_up_down_and_updown_patterns() {
        // Unsorted C major triad starting at tick 480
        let chord = vec![
            MidiNote::new(480, 960, 67, 95), // G4
            MidiNote::new(480, 960, 60, 100), // C4
            MidiNote::new(480, 960, 64, 90), // E4
        ];

        // Up: C, E, G, C, E, G over 6 steps of 120 ticks (720 ticks)
        let up = arpeggiate(&chord, ArpPattern::Up, 120, 720);
        assert_eq!(up.len(), 6);
        let up_pitches: Vec<u8> = up.iter().map(|n| n.pitch).collect();
        assert_eq!(up_pitches, vec![60, 64, 67, 60, 64, 67]);
        assert_eq!(up[0].start_tick, 480);
        assert_eq!(up[5].start_tick, 480 + 5 * 120);
        assert!(up.iter().all(|n| n.duration_ticks == 120));

        // Down: G, E, C, G, E
        let down = arpeggiate(&chord, ArpPattern::Down, 120, 550);
        assert_eq!(down.len(), 5);
        let down_pitches: Vec<u8> = down.iter().map(|n| n.pitch).collect();
        assert_eq!(down_pitches, vec![67, 64, 60, 67, 64]);
        // Final step truncated to remaining 70 ticks (550 - 4*120 = 70)
        assert_eq!(down[4].duration_ticks, 70);

        // UpDown (non-repeating turnaround): C, E, G, E, C, E
        let updown = arpeggiate(&chord, ArpPattern::UpDown, 100, 600);
        let updown_pitches: Vec<u8> = updown.iter().map(|n| n.pitch).collect();
        assert_eq!(updown_pitches, vec![60, 64, 67, 64, 60, 64]);

        // Edge cases
        assert!(arpeggiate(&[], ArpPattern::Up, 120, 480).is_empty());
        assert!(arpeggiate(&chord, ArpPattern::Up, 0, 480).is_empty());
        assert!(arpeggiate(&chord, ArpPattern::Up, 120, 0).is_empty());
    }
}
