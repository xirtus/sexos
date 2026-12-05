// SPDX-License-Identifier: GPL-3.0-only
//! Groove-Template MIDI Humanizer & Musical Scale-Lock Quantizer (`#![no_std]` + `alloc`).
//!
//! Features:
//! - [`GrooveTemplate`]: extract cyclic per-step timing and velocity groove templates from
//!   reference MIDI clips, or instantiate built-in templates (`mpc_16th_swing`, `laid_back`,
//!   `push`), and apply them with `0..=100%` groove strength.
//! - [`HumanizeConfig`] & [`humanize_notes`]: bounded, deterministic micro-timing and velocity
//!   humanization using either [`JitterDistribution::Triangular`] or
//!   [`JitterDistribution::BoxMuller`] (pure `no_std` Gaussian clamped to `±3σ`).
//! - [`ScaleLock`]: musical pitch quantizer supporting [`MusicalScale::Major`],
//!   [`MusicalScale::Minor`], [`MusicalScale::Dorian`], [`MusicalScale::Phrygian`],
//!   [`MusicalScale::Pentatonic`], [`MusicalScale::Blues`], and [`MusicalScale::Chromatic`].

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::f64::consts::{FRAC_PI_2, LN_2, PI, TAU};

use crate::midi_ops::MidiNote;

// ---------------------------------------------------------------------------
// Pure `core` (`no_std`) math & deterministic PRNG helpers
// ---------------------------------------------------------------------------

#[inline]
fn round_i64(x: f64) -> i64 {
    if x >= 0.0 {
        (x + 0.5) as i64
    } else {
        (x - 0.5) as i64
    }
}

/// Pure `no_std` natural logarithm `ln(x)` for `x > 0.0` (accuracy < 1e-11).
#[inline]
fn ln_f64(x: f64) -> f64 {
    if x <= 0.0 {
        return -700.0;
    }
    let bits = x.to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    let u = (m - 1.0) / (m + 1.0);
    let u2 = u * u;
    let poly = 1.0
        + u2 * (1.0 / 3.0
            + u2 * (1.0 / 5.0
                + u2 * (1.0 / 7.0 + u2 * (1.0 / 9.0 + u2 * (1.0 / 11.0)))));
    (exp as f64) * LN_2 + 2.0 * u * poly
}

/// Pure `no_std` square root `sqrt(x)` for `x >= 0.0` (full `f64` precision).
#[inline]
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f64::from_bits((x.to_bits() >> 1) + (0x3ff0_0000_0000_0000 >> 1));
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y = 0.5 * (y + x / y);
    y
}

/// Pure `no_std` cosine `cos(x)` for `x` in `[0, TAU]` (accuracy < 1e-11).
#[inline]
fn cos_f64(mut x: f64) -> f64 {
    // Reduce to [-PI, PI]
    while x > PI {
        x -= TAU;
    }
    while x < -PI {
        x += TAU;
    }
    // Fold to [-PI/2, PI/2]
    let sign = if x > FRAC_PI_2 {
        x = PI - x;
        -1.0
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
        -1.0
    } else {
        1.0
    };
    let x2 = x * x;
    let poly = 1.0
        - x2 * (1.0 / 2.0
            - x2 * (1.0 / 24.0
                - x2 * (1.0 / 720.0
                    - x2 * (1.0 / 40_320.0
                        - x2 * (1.0 / 3_628_800.0 - x2 * (1.0 / 479_001_600.0))))));
    sign * poly
}

/// Deterministic xorshift64* PRNG for repeatable humanization.
#[derive(Clone, Copy, Debug)]
struct DeterministicRng {
    state: u64,
}

impl DeterministicRng {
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

    /// Uniform `f64` in `[0.0, 1.0)`.
    #[inline]
    fn next_unit(&mut self) -> f64 {
        let top53 = self.next_u64() >> 11;
        (top53 as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Bounded zero-mean sample in `[-1.0, 1.0]` according to `dist`.
    #[inline]
    fn next_bounded_signed(&mut self, dist: JitterDistribution) -> f64 {
        match dist {
            JitterDistribution::Triangular => {
                let u1 = self.next_unit();
                let u2 = self.next_unit();
                (u1 + u2) - 1.0
            }
            JitterDistribution::BoxMuller => {
                // Keep u1 strictly positive to avoid ln(0).
                let u1 = self.next_unit().max(1e-12);
                let u2 = self.next_unit();
                let z = sqrt_f64(-2.0 * ln_f64(u1)) * cos_f64(TAU * u2);
                // Scale 3-sigma to ±1.0 and clamp strictly to [-1.0, 1.0].
                (z / 3.0).clamp(-1.0, 1.0)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Groove Template Extraction & Application
// ---------------------------------------------------------------------------

/// Timing and velocity deviation for a single step in a [`GrooveTemplate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GrooveStep {
    /// Signed timing offset in MIDI ticks (`> 0` laid-back/late, `< 0` pushed/early).
    pub timing_offset_ticks: i64,
    /// Relative velocity multiplier around `1.0` (clamped to `0.25..=2.0`).
    pub velocity_scale: f32,
}

impl Default for GrooveStep {
    fn default() -> Self {
        Self {
            timing_offset_ticks: 0,
            velocity_scale: 1.0,
        }
    }
}

/// Cyclic per-step timing and velocity groove template extracted from a reference clip
/// or constructed from a classic groove preset.
#[derive(Clone, Debug, PartialEq)]
pub struct GrooveTemplate {
    /// Human-readable template name.
    pub name: String,
    /// Grid spacing in MIDI ticks per step (e.g., `120` for 16th notes at 480 PPQN).
    pub grid_ticks: u64,
    /// Per-step timing offsets and velocity multipliers (length >= 1).
    pub steps: Vec<GrooveStep>,
}

impl GrooveTemplate {
    /// Construct a neutral (straight) groove template with zero timing offset and unity velocity.
    pub fn straight(grid_ticks: u64, step_count: usize) -> Self {
        let count = step_count.max(1);
        Self {
            name: String::from("Straight"),
            grid_ticks: grid_ticks.max(1),
            steps: vec![GrooveStep::default(); count],
        }
    }

    /// Classic MPC 16th-note swing groove template (`swing_pct` clamped to `50..=75`).
    ///
    /// Odd 16th steps are delayed by `grid_ticks * (swing_pct - 50) / 50`, with subtle
    /// beat accents on quarter-note downbeats (`0, 4, 8, 12`) and softer ghost offbeats.
    pub fn mpc_16th_swing(grid_ticks: u64, swing_pct: u8) -> Self {
        let grid = grid_ticks.max(1);
        let swing = u64::from(swing_pct.clamp(50, 75));
        let odd_delay = ((grid * (swing - 50)) / 50) as i64;
        let mut steps = Vec::with_capacity(16);
        for i in 0..16 {
            let timing_offset_ticks = if i % 2 == 1 { odd_delay } else { 0 };
            let velocity_scale = if i % 4 == 0 {
                1.12
            } else if i % 2 == 1 {
                0.86
            } else {
                0.96
            };
            steps.push(GrooveStep {
                timing_offset_ticks,
                velocity_scale,
            });
        }
        Self {
            name: String::from("MPC 16th Swing"),
            grid_ticks: grid,
            steps,
        }
    }

    /// Laid-back / behind-the-beat pocket groove template (16 steps).
    ///
    /// Introduces positive (late) timing offsets strongest on backbeats and offbeats,
    /// paired with a relaxed dynamic contour.
    pub fn laid_back(grid_ticks: u64) -> Self {
        let grid = grid_ticks.max(1);
        let base_late = ((grid as f64) * 0.10) as i64;
        let backbeat_late = ((grid as f64) * 0.16) as i64;
        let mut steps = Vec::with_capacity(16);
        for i in 0..16 {
            let (timing_offset_ticks, velocity_scale) = match i {
                0 | 8 => (0, 1.08),
                4 | 12 => (backbeat_late.max(1), 1.04),
                _ if i % 2 == 1 => (base_late.max(1), 0.88),
                _ => ((base_late / 2).max(1), 0.94),
            };
            steps.push(GrooveStep {
                timing_offset_ticks,
                velocity_scale,
            });
        }
        Self {
            name: String::from("Laid-Back"),
            grid_ticks: grid,
            steps,
        }
    }

    /// Ahead-of-the-beat driving "push" groove template (16 steps).
    ///
    /// Pulls non-downbeat steps slightly early (negative tick offset) with energetic accents.
    pub fn push(grid_ticks: u64) -> Self {
        let grid = grid_ticks.max(1);
        let base_early = -(((grid as f64) * 0.08) as i64).max(1);
        let accent_early = -(((grid as f64) * 0.12) as i64).max(1);
        let mut steps = Vec::with_capacity(16);
        for i in 0..16 {
            let (timing_offset_ticks, velocity_scale) = match i {
                0 | 8 => (0, 1.14),
                4 | 12 => (accent_early, 1.10),
                _ if i % 2 == 1 => (base_early, 0.94),
                _ => (base_early / 2, 1.00),
            };
            steps.push(GrooveStep {
                timing_offset_ticks,
                velocity_scale,
            });
        }
        Self {
            name: String::from("Push"),
            grid_ticks: grid,
            steps,
        }
    }

    /// Extract a cyclic [`GrooveTemplate`] from a reference MIDI clip.
    ///
    /// Each note is matched to its nearest grid index on `grid_ticks`, and its signed
    /// timing deviation and relative velocity are averaged per step modulo `step_count`.
    pub fn extract_from_clip(
        name: &str,
        reference_notes: &[MidiNote],
        grid_ticks: u64,
        step_count: usize,
    ) -> Self {
        let count = step_count.max(1);
        let grid = grid_ticks.max(1);

        if reference_notes.is_empty() {
            return Self {
                name: String::from(name),
                grid_ticks: grid,
                steps: vec![GrooveStep::default(); count],
            };
        }

        let mut timing_sums = vec![0i128; count];
        let mut vel_sums = vec![0u64; count];
        let mut counts = vec![0u64; count];
        let mut total_vel: u64 = 0;

        for &note in reference_notes {
            let grid_idx = (note.start_tick + grid / 2) / grid;
            let ideal_tick = grid_idx * grid;
            let delta = (note.start_tick as i128) - (ideal_tick as i128);
            let step = (grid_idx as usize) % count;
            timing_sums[step] += delta;
            vel_sums[step] += u64::from(note.velocity);
            counts[step] += 1;
            total_vel += u64::from(note.velocity);
        }

        let mean_vel = if total_vel == 0 {
            100.0f64
        } else {
            (total_vel as f64) / (reference_notes.len() as f64)
        };

        let mut steps = Vec::with_capacity(count);
        for i in 0..count {
            if counts[i] == 0 {
                steps.push(GrooveStep::default());
            } else {
                let avg_timing = (timing_sums[i] as f64) / (counts[i] as f64);
                let avg_vel = (vel_sums[i] as f64) / (counts[i] as f64);
                let vel_scale = (avg_vel / mean_vel).clamp(0.25, 2.0) as f32;
                steps.push(GrooveStep {
                    timing_offset_ticks: round_i64(avg_timing),
                    velocity_scale: vel_scale,
                });
            }
        }

        Self {
            name: String::from(name),
            grid_ticks: grid,
            steps,
        }
    }

    /// Non-destructively apply this groove template to `notes` at `strength_pct` (`0..=100`).
    pub fn apply(&self, notes: &[MidiNote], strength_pct: u8) -> Vec<MidiNote> {
        let strength = f64::from(strength_pct.min(100)) / 100.0;
        if self.steps.is_empty() || self.grid_ticks == 0 || strength == 0.0 {
            return notes.to_vec();
        }

        let grid = self.grid_ticks;
        let step_count = self.steps.len();
        let mut out = Vec::with_capacity(notes.len());

        for &note in notes {
            let grid_idx = (note.start_tick + grid / 2) / grid;
            let step = self.steps[(grid_idx as usize) % step_count];

            let timing_shift = round_i64((step.timing_offset_ticks as f64) * strength);
            let shifted_tick = (note.start_tick as i128) + (timing_shift as i128);
            let start_tick = if shifted_tick < 0 {
                0
            } else if shifted_tick > i128::from(u64::MAX) {
                u64::MAX
            } else {
                shifted_tick as u64
            };

            let velocity = if note.velocity == 0 {
                0
            } else {
                let eff_scale = 1.0 + (f64::from(step.velocity_scale) - 1.0) * strength;
                let scaled = round_i64(f64::from(note.velocity) * eff_scale);
                scaled.clamp(1, 127) as u8
            };

            out.push(MidiNote {
                start_tick,
                duration_ticks: note.duration_ticks,
                pitch: note.pitch,
                velocity,
            });
        }

        out
    }
}

// ---------------------------------------------------------------------------
// Musical Scale-Lock Quantizer
// ---------------------------------------------------------------------------

/// Musical scale types supported by [`ScaleLock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicalScale {
    /// Ionian major scale: `[0, 2, 4, 5, 7, 9, 11]`.
    Major,
    /// Natural minor (Aeolian) scale: `[0, 2, 3, 5, 7, 8, 10]`.
    Minor,
    /// Dorian mode: `[0, 2, 3, 5, 7, 9, 10]`.
    Dorian,
    /// Phrygian mode: `[0, 1, 3, 5, 7, 8, 10]`.
    Phrygian,
    /// Major pentatonic scale: `[0, 2, 4, 7, 9]`.
    Pentatonic,
    /// Hexatonic blues scale: `[0, 3, 5, 6, 7, 10]`.
    Blues,
    /// All 12 chromatic semitones.
    Chromatic,
}

impl MusicalScale {
    /// Semitone intervals above the root pitch class (`0..12`).
    #[inline]
    pub const fn intervals(self) -> &'static [u8] {
        match self {
            MusicalScale::Major => &[0, 2, 4, 5, 7, 9, 11],
            MusicalScale::Minor => &[0, 2, 3, 5, 7, 8, 10],
            MusicalScale::Dorian => &[0, 2, 3, 5, 7, 9, 10],
            MusicalScale::Phrygian => &[0, 1, 3, 5, 7, 8, 10],
            MusicalScale::Pentatonic => &[0, 2, 4, 7, 9],
            MusicalScale::Blues => &[0, 3, 5, 6, 7, 10],
            MusicalScale::Chromatic => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        }
    }
}

/// Musical scale-lock quantizer snapping out-of-scale MIDI pitches to the nearest scale degree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScaleLock {
    /// Root pitch class (`0..12`, where `0 = C`, `2 = D`, `9 = A`).
    pub root_pitch_class: u8,
    /// Active musical scale.
    pub scale: MusicalScale,
}

impl ScaleLock {
    /// Create a [`ScaleLock`] from any root MIDI note (or pitch class) and [`MusicalScale`].
    #[inline]
    pub const fn new(root_midi: u8, scale: MusicalScale) -> Self {
        Self {
            root_pitch_class: root_midi % 12,
            scale,
        }
    }

    /// Returns `true` if `pitch` belongs to this scale.
    #[inline]
    pub fn contains(&self, pitch: u8) -> bool {
        let rel = (pitch % 12 + 12 - self.root_pitch_class) % 12;
        self.scale.intervals().contains(&rel)
    }

    /// Snap a MIDI pitch (`0..=127`) to the nearest scale degree.
    ///
    /// Equidistant ties deterministically prefer the lower pitch within `0..=127`.
    pub fn snap_pitch(&self, pitch: u8) -> u8 {
        let clamped = pitch.min(127);
        if matches!(self.scale, MusicalScale::Chromatic) || self.contains(clamped) {
            return clamped;
        }
        for dist in 1u8..=12 {
            if let Some(down) = clamped.checked_sub(dist) {
                if self.contains(down) {
                    return down;
                }
            }
            let up = clamped.saturating_add(dist);
            if up <= 127 && self.contains(up) {
                return up;
            }
        }
        clamped
    }

    /// Non-destructively quantize all note pitches in `notes` to this scale.
    pub fn quantize_notes(&self, notes: &[MidiNote]) -> Vec<MidiNote> {
        let mut out = Vec::with_capacity(notes.len());
        for &note in notes {
            out.push(MidiNote {
                start_tick: note.start_tick,
                duration_ticks: note.duration_ticks,
                pitch: self.snap_pitch(note.pitch),
                velocity: note.velocity,
            });
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Bounded Deterministic MIDI Humanizer
// ---------------------------------------------------------------------------

/// Statistical distribution for bounded micro-timing and velocity humanization jitter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitterDistribution {
    /// Symmetric triangular distribution `u1 + u2 - 1` strictly in `[-1.0, 1.0]`.
    Triangular,
    /// Box-Muller Gaussian scaled by `1/3` and strictly clamped to `[-1.0, 1.0]`.
    BoxMuller,
}

/// Configuration for [`humanize_notes`].
#[derive(Clone, Debug, PartialEq)]
pub struct HumanizeConfig {
    /// Optional groove template applied before random jitter.
    pub groove: Option<GrooveTemplate>,
    /// Groove template strength (`0..=100%`).
    pub groove_strength_pct: u8,
    /// Maximum absolute micro-timing jitter in MIDI ticks (`±timing_jitter_ticks`).
    pub timing_jitter_ticks: u64,
    /// Maximum absolute velocity jitter (`±velocity_jitter`).
    pub velocity_jitter: u8,
    /// Random jitter distribution (`Triangular` or `BoxMuller`).
    pub distribution: JitterDistribution,
    /// Deterministic PRNG seed.
    pub seed: u64,
    /// Optional musical scale-lock quantizer applied to note pitches.
    pub scale_lock: Option<ScaleLock>,
}

impl Default for HumanizeConfig {
    fn default() -> Self {
        Self {
            groove: None,
            groove_strength_pct: 100,
            timing_jitter_ticks: 0,
            velocity_jitter: 0,
            distribution: JitterDistribution::BoxMuller,
            seed: 0x1234_5678_9ABC_DEF0,
            scale_lock: None,
        }
    }
}

impl HumanizeConfig {
    /// Apply this humanizer configuration non-destructively to `notes`.
    pub fn apply(&self, notes: &[MidiNote]) -> Vec<MidiNote> {
        humanize_notes(notes, self)
    }
}

/// Non-destructively humanize `notes` using an optional [`GrooveTemplate`],
/// bounded deterministic micro-timing & velocity jitter, and optional [`ScaleLock`].
pub fn humanize_notes(notes: &[MidiNote], config: &HumanizeConfig) -> Vec<MidiNote> {
    let mut working = if let Some(ref groove) = config.groove {
        groove.apply(notes, config.groove_strength_pct)
    } else {
        notes.to_vec()
    };

    let mut rng = DeterministicRng::new(config.seed);

    for note in &mut working {
        if config.timing_jitter_ticks > 0 {
            let sample = rng.next_bounded_signed(config.distribution);
            let max_t = config.timing_jitter_ticks as i64;
            let delta = round_i64(sample * (config.timing_jitter_ticks as f64)).clamp(-max_t, max_t);
            let shifted = (note.start_tick as i128) + (delta as i128);
            note.start_tick = if shifted < 0 {
                0
            } else if shifted > i128::from(u64::MAX) {
                u64::MAX
            } else {
                shifted as u64
            };
        }

        if config.velocity_jitter > 0 && note.velocity > 0 {
            let sample = rng.next_bounded_signed(config.distribution);
            let max_v = i64::from(config.velocity_jitter);
            let delta = round_i64(sample * f64::from(config.velocity_jitter)).clamp(-max_v, max_v);
            let v = (i64::from(note.velocity) + delta).clamp(1, 127);
            note.velocity = v as u8;
        }

        if let Some(lock) = config.scale_lock {
            note.pitch = lock.snap_pitch(note.pitch);
        }
    }

    working
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Build a straight 16-step 16th-note clip (grid = 120 ticks at 480 PPQN).
    fn straight_16th_clip() -> Vec<MidiNote> {
        (0..16u64)
            .map(|i| MidiNote::new(i * 120, 100, 60, 100))
            .collect()
    }

    #[test]
    fn groove_template_extraction_and_application_round_trip() {
        let grid = 120u64;
        // Build a reference clip with MPC-style 66% swing (+38 ticks on odd steps)
        // and accented downbeats (vel 120 on even, vel 80 on odd).
        let reference: Vec<MidiNote> = (0..16u64)
            .map(|i| {
                let offset = if i % 2 == 1 { 38 } else { 0 };
                let vel = if i % 2 == 0 { 120 } else { 80 };
                MidiNote::new(i * grid + offset, 90, 36, vel)
            })
            .collect();

        let extracted = GrooveTemplate::extract_from_clip("Ref MPC", &reference, grid, 16);
        assert_eq!(extracted.steps.len(), 16);
        for i in 0..16 {
            if i % 2 == 1 {
                assert_eq!(extracted.steps[i].timing_offset_ticks, 38);
                assert!((extracted.steps[i].velocity_scale - 0.8).abs() < 0.01);
            } else {
                assert_eq!(extracted.steps[i].timing_offset_ticks, 0);
                assert!((extracted.steps[i].velocity_scale - 1.2).abs() < 0.01);
            }
        }

        let straight = straight_16th_clip();

        // 0% strength leaves clip unchanged.
        assert_eq!(extracted.apply(&straight, 0), straight);

        // 100% strength reproduces exact timing offsets and velocity accents.
        let full = extracted.apply(&straight, 100);
        for i in 0..16 {
            assert_eq!(full[i].start_tick, reference[i].start_tick);
            assert_eq!(full[i].velocity, reference[i].velocity);
        }

        // 50% strength applies half timing offset (+19 ticks) and half velocity deviation.
        let half = extracted.apply(&straight, 50);
        assert_eq!(half[0].start_tick, 0);
        assert_eq!(half[0].velocity, 110);
        assert_eq!(half[1].start_tick, 120 + 19);
        assert_eq!(half[1].velocity, 90);

        // Verify built-in presets: MPC 16th-swing, laid-back (positive offsets), push (negative offsets).
        let mpc = GrooveTemplate::mpc_16th_swing(grid, 67);
        assert_eq!(mpc.steps[0].timing_offset_ticks, 0);
        assert!(mpc.steps[1].timing_offset_ticks > 0);

        let laid = GrooveTemplate::laid_back(grid);
        assert!(laid.steps[4].timing_offset_ticks > 0);
        assert!(laid.steps[1].timing_offset_ticks > 0);

        let push = GrooveTemplate::push(grid);
        assert!(push.steps[4].timing_offset_ticks < 0);
        assert!(push.steps[1].timing_offset_ticks < 0);
    }

    #[test]
    fn humanize_jitter_is_bounded_and_deterministic_for_both_distributions() {
        let base: Vec<MidiNote> = (0..64u64)
            .map(|i| MidiNote::new(1000 + i * 120, 100, 60, 90))
            .collect();

        for dist in [JitterDistribution::Triangular, JitterDistribution::BoxMuller] {
            let cfg = HumanizeConfig {
                groove: None,
                groove_strength_pct: 100,
                timing_jitter_ticks: 15,
                velocity_jitter: 12,
                distribution: dist,
                seed: 0xCAFE_BABE_0000_0042,
                scale_lock: None,
            };

            let run1 = humanize_notes(&base, &cfg);
            let run2 = humanize_notes(&base, &cfg);
            assert_eq!(run1, run2, "humanize must be deterministic for {dist:?}");

            let mut any_timing_change = false;
            let mut any_vel_change = false;
            for (orig, hum) in base.iter().zip(run1.iter()) {
                let dt = (hum.start_tick as i64 - orig.start_tick as i64).abs();
                let dv = (i16::from(hum.velocity) - i16::from(orig.velocity)).abs();
                assert!(dt <= 15, "timing jitter {dt} exceeded bound 15 for {dist:?}");
                assert!(dv <= 12, "velocity jitter {dv} exceeded bound 12 for {dist:?}");
                assert!((1..=127).contains(&hum.velocity));
                if dt > 0 {
                    any_timing_change = true;
                }
                if dv > 0 {
                    any_vel_change = true;
                }
            }
            assert!(any_timing_change, "expected non-zero timing jitter for {dist:?}");
            assert!(any_vel_change, "expected non-zero velocity jitter for {dist:?}");
        }
    }

    #[test]
    fn scale_lock_snaps_all_seven_scales_accurately() {
        // C Major: [0, 2, 4, 5, 7, 9, 11] => C#4 (61) equidistant between C4 (60) & D4 (62) -> 60.
        let c_maj = ScaleLock::new(60, MusicalScale::Major);
        assert_eq!(c_maj.snap_pitch(60), 60);
        assert_eq!(c_maj.snap_pitch(61), 60);
        assert_eq!(c_maj.snap_pitch(66), 65); // F# -> F (tie prefers lower)
        assert_eq!(c_maj.snap_pitch(70), 69); // Bb -> A (tie prefers lower)

        // E Phrygian (root = 4): [E, F, G, A, B, C, D] -> MIDI [64, 65, 67, 69, 71, 72, 74]
        let e_phryg = ScaleLock::new(64, MusicalScale::Phrygian);
        assert!(e_phryg.contains(65)); // b2 (F) is in Phrygian
        assert!(!e_phryg.contains(66)); // F# is out of Phrygian
        assert_eq!(e_phryg.snap_pitch(66), 65); // snaps to F

        // A Blues (root = 9): [A, C, D, D#, E, G] -> intervals [0, 3, 5, 6, 7, 10]
        let a_blues = ScaleLock::new(69, MusicalScale::Blues);
        assert!(a_blues.contains(69)); // A
        assert!(a_blues.contains(75)); // D# (blue note)
        assert!(!a_blues.contains(70)); // Bb -> nearest is A (69, dist 1) vs C (72, dist 2)
        assert_eq!(a_blues.snap_pitch(70), 69);
        assert_eq!(a_blues.snap_pitch(71), 72); // B -> nearest is C (72, dist 1) vs A (69, dist 2)

        // C Pentatonic: [C, D, E, G, A] -> F (65) is dist 1 from E (64), dist 2 from G (67) -> E (64)
        let c_pent = ScaleLock::new(60, MusicalScale::Pentatonic);
        assert_eq!(c_pent.snap_pitch(65), 64);
        assert_eq!(c_pent.snap_pitch(71), 72); // B (71) -> dist 1 from C (72), dist 2 from A (69)

        // Exhaustive check: every snapped pitch across 0..=127 belongs to the scale.
        for scale in [
            MusicalScale::Major,
            MusicalScale::Minor,
            MusicalScale::Dorian,
            MusicalScale::Phrygian,
            MusicalScale::Pentatonic,
            MusicalScale::Blues,
            MusicalScale::Chromatic,
        ] {
            let lock = ScaleLock::new(62, scale); // D root
            for p in 0..=127u8 {
                let snapped = lock.snap_pitch(p);
                assert!(snapped <= 127);
                assert!(
                    lock.contains(snapped),
                    "snapped pitch {snapped} not in D {scale:?}"
                );
            }
        }

        // End-to-end pipeline: Groove + Jitter + ScaleLock
        let notes = vec![
            MidiNote::new(0, 100, 61, 100),   // C# -> snaps to C (60)
            MidiNote::new(120, 100, 66, 100), // F# -> snaps to F (65)
        ];
        let cfg = HumanizeConfig {
            groove: Some(GrooveTemplate::mpc_16th_swing(120, 66)),
            groove_strength_pct: 100,
            timing_jitter_ticks: 5,
            velocity_jitter: 5,
            distribution: JitterDistribution::Triangular,
            seed: 77,
            scale_lock: Some(ScaleLock::new(60, MusicalScale::Major)),
        };
        let out = cfg.apply(&notes);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].pitch, 60);
        assert_eq!(out[1].pitch, 65);
        assert!(out[1].start_tick > 120); // MPC swing delayed odd step
    }
}
