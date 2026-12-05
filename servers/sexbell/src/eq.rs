// SPDX-License-Identifier: GPL-3.0-only
//! Zero-heap, zero-float Q14 fixed-point 3-band system audio EQ & stereo
//! balance processor for SexBell (`48 kHz` stereo).
//!
//! Architecture:
//! - Band 1 (Bass): 1st-order low-shelf at `150 Hz` (`±12 dB`, 1 dB steps)
//! - Band 2 (Mid): 2nd-order RBJ peaking EQ at `1000 Hz`, `Q = 1.0` (`±12 dB`, 1 dB steps)
//! - Band 3 (Treble): 2nd-order RBJ high-shelf at `6000 Hz`, `S = 0.7071` (`±12 dB`, 1 dB steps)
//! - Stereo balance: `-100..=+100` linear attenuation (never boosts above unity)
//! - Bypass fast-path when all bands are `0 dB` and balance is `0`
//! - `i64` biquad accumulators with saturation clamping (no wraparound)
//!
//! Designed to run both inside `servers/sexbell` on `x86_64-sex.json` and
//! standalone under `rustc --edition=2021 --test` on the host.

/// Fixed-point 1.0 in Q14 (`1 << 14 = 16384`).
pub const Q14_ONE: i32 = 16_384;
/// Fractional bit shift for Q14 arithmetic.
pub const Q14_SHIFT: u32 = 14;
/// Half-LSB rounding bias for Q14 arithmetic.
const Q14_HALF: i64 = (Q14_ONE as i64) / 2;

/// Minimum allowed EQ band gain in dB.
pub const MIN_GAIN_DB: i8 = -12;
/// Maximum allowed EQ band gain in dB.
pub const MAX_GAIN_DB: i8 = 12;
/// Minimum stereo balance (full left).
pub const MIN_BALANCE: i8 = -100;
/// Maximum stereo balance (full right).
pub const MAX_BALANCE: i8 = 100;

/// Safe `i32` headroom clamp for pre-limiter mix samples (8x full-scale S16).
/// Prevents any `i32` overflow/wraparound while preserving full headroom for
/// `dsp::soft_limit`.
const MIX_CLAMP_LIMIT: i64 = 262_144;
/// Headroom clamp in Q14 fractional units (`MIX_CLAMP_LIMIT << Q14_SHIFT`).
const MIX_CLAMP_Q14: i64 = MIX_CLAMP_LIMIT << Q14_SHIFT;

/// User-facing 3-band EQ & stereo balance configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EqSettings {
    /// Low-shelf gain in dB (`-12..=+12`).
    pub bass_db: i8,
    /// Mid peaking gain in dB (`-12..=+12`).
    pub mid_db: i8,
    /// High-shelf gain in dB (`-12..=+12`).
    pub treble_db: i8,
    /// Stereo balance (`-100` = full left, `0` = center, `+100` = full right).
    pub balance: i8,
}

impl EqSettings {
    /// Completely flat unity pass-through.
    pub const FLAT: Self = Self {
        bass_db: 0,
        mid_db: 0,
        treble_db: 0,
        balance: 0,
    };

    /// Clamp all fields into valid ranges (`±12 dB`, `-100..=+100` balance).
    pub const fn sanitized(self) -> Self {
        Self {
            bass_db: clamp_i8(self.bass_db, MIN_GAIN_DB, MAX_GAIN_DB),
            mid_db: clamp_i8(self.mid_db, MIN_GAIN_DB, MAX_GAIN_DB),
            treble_db: clamp_i8(self.treble_db, MIN_GAIN_DB, MAX_GAIN_DB),
            balance: clamp_i8(self.balance, MIN_BALANCE, MAX_BALANCE),
        }
    }

    /// True when all three EQ bands are `0 dB` and stereo balance is centered.
    #[inline]
    pub const fn is_flat(&self) -> bool {
        self.bass_db == 0 && self.mid_db == 0 && self.treble_db == 0 && self.balance == 0
    }
}

impl Default for EqSettings {
    fn default() -> Self {
        Self::FLAT
    }
}

/// Built-in system audio EQ presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqPreset {
    Flat,
    LaptopWarm,
    VocalClarity,
    BassBoost,
    LateNight,
}

impl EqPreset {
    /// Return the `EqSettings` for this preset.
    pub const fn settings(self) -> EqSettings {
        match self {
            EqPreset::Flat => EqSettings::FLAT,
            EqPreset::LaptopWarm => EqSettings {
                bass_db: 4,
                mid_db: 1,
                treble_db: -2,
                balance: 0,
            },
            EqPreset::VocalClarity => EqSettings {
                bass_db: -2,
                mid_db: 4,
                treble_db: 2,
                balance: 0,
            },
            EqPreset::BassBoost => EqSettings {
                bass_db: 6,
                mid_db: 0,
                treble_db: 1,
                balance: 0,
            },
            EqPreset::LateNight => EqSettings {
                bass_db: -4,
                mid_db: 2,
                treble_db: -3,
                balance: 0,
            },
        }
    }
}

#[inline]
const fn clamp_i8(v: i8, lo: i8, hi: i8) -> i8 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Direct Form I biquad coefficients in Q14 fixed-point (`a0 = 1.0 = 16384`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BiquadCoeffs {
    pub b0: i32,
    pub b1: i32,
    pub b2: i32,
    pub a1: i32,
    pub a2: i32,
}

impl BiquadCoeffs {
    pub const IDENTITY: Self = Self {
        b0: Q14_ONE,
        b1: 0,
        b2: 0,
        a1: 0,
        a2: 0,
    };
}

/// Per-channel Direct Form I biquad delay state (`x[n-1], x[n-2]` in integer
/// samples and `y[n-1], y[n-2]` in Q14 fractional units to eliminate fixed-point
/// zero-input limit cycles and quantization deadbands).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BiquadState {
    x1: i64,
    x2: i64,
    y1_q14: i64,
    y2_q14: i64,
}

impl BiquadState {
    const fn new() -> Self {
        Self {
            x1: 0,
            x2: 0,
            y1_q14: 0,
            y2_q14: 0,
        }
    }

    #[inline]
    fn reset(&mut self) {
        self.x1 = 0;
        self.x2 = 0;
        self.y1_q14 = 0;
        self.y2_q14 = 0;
    }

    #[inline]
    fn process(&mut self, x0: i64, c: &BiquadCoeffs) -> i64 {
        let ff_q14 = (c.b0 as i64) * x0 + (c.b1 as i64) * self.x1 + (c.b2 as i64) * self.x2;
        let fb_q28 = (c.a1 as i64) * self.y1_q14 + (c.a2 as i64) * self.y2_q14;
        // Truncation toward zero on feedback prevents limit-cycle oscillation.
        let y0_q14 = (ff_q14 - (fb_q28 / (Q14_ONE as i64))).clamp(-MIX_CLAMP_Q14, MIX_CLAMP_Q14);
        let y0 = if y0_q14 >= 0 {
            (y0_q14 + Q14_HALF) >> Q14_SHIFT
        } else {
            -((-y0_q14 + Q14_HALF) >> Q14_SHIFT)
        };
        self.x2 = self.x1;
        self.x1 = x0;
        self.y2_q14 = self.y1_q14;
        self.y1_q14 = y0_q14;
        y0
    }
}

/// Stereo pair of biquad filter states for one EQ band.
#[derive(Clone, Copy, Debug)]
struct StereoBiquad {
    coeffs: BiquadCoeffs,
    left: BiquadState,
    right: BiquadState,
    active: bool,
}

impl StereoBiquad {
    const fn new() -> Self {
        Self {
            coeffs: BiquadCoeffs::IDENTITY,
            left: BiquadState::new(),
            right: BiquadState::new(),
            active: false,
        }
    }

    fn set_coeffs(&mut self, coeffs: BiquadCoeffs, active: bool) {
        self.coeffs = coeffs;
        if !active && self.active {
            self.left.reset();
            self.right.reset();
        }
        self.active = active;
    }

    fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    #[inline]
    fn process(&mut self, l: i64, r: i64) -> (i64, i64) {
        if !self.active {
            return (l, r);
        }
        (
            self.left.process(l, &self.coeffs),
            self.right.process(r, &self.coeffs),
        )
    }
}

/// Q14 1st-order low-shelf coefficients at `f0 = 150 Hz`, `fs = 48000 Hz`, `-12..=+12 dB`.
/// Max magnitude error vs double-precision float across the entire range: < 0.03 dB.
const BASS_TABLE: [BiquadCoeffs; 25] = [
    BiquadCoeffs { b0:  16148, b1:  -15990, b2:      0, a1:  -15754, a2:      0 }, // -12 dB
    BiquadCoeffs { b0:  16170, b1:  -16003, b2:      0, a1:  -15789, a2:      0 }, // -11 dB
    BiquadCoeffs { b0:  16192, b1:  -16014, b2:      0, a1:  -15822, a2:      0 }, // -10 dB
    BiquadCoeffs { b0:  16213, b1:  -16024, b2:      0, a1:  -15853, a2:      0 }, //  -9 dB
    BiquadCoeffs { b0:  16233, b1:  -16033, b2:      0, a1:  -15882, a2:      0 }, //  -8 dB
    BiquadCoeffs { b0:  16253, b1:  -16041, b2:      0, a1:  -15910, a2:      0 }, //  -7 dB
    BiquadCoeffs { b0:  16272, b1:  -16048, b2:      0, a1:  -15936, a2:      0 }, //  -6 dB
    BiquadCoeffs { b0:  16291, b1:  -16053, b2:      0, a1:  -15961, a2:      0 }, //  -5 dB
    BiquadCoeffs { b0:  16310, b1:  -16058, b2:      0, a1:  -15984, a2:      0 }, //  -4 dB
    BiquadCoeffs { b0:  16329, b1:  -16061, b2:      0, a1:  -16006, a2:      0 }, //  -3 dB
    BiquadCoeffs { b0:  16347, b1:  -16064, b2:      0, a1:  -16027, a2:      0 }, //  -2 dB
    BiquadCoeffs { b0:  16366, b1:  -16065, b2:      0, a1:  -16047, a2:      0 }, //  -1 dB
    BiquadCoeffs { b0:  16384, b1:       0, b2:      0, a1:       0, a2:      0 }, //  +0 dB
    BiquadCoeffs { b0:  16402, b1:  -16065, b2:      0, a1:  -16083, a2:      0 }, //  +1 dB
    BiquadCoeffs { b0:  16421, b1:  -16063, b2:      0, a1:  -16100, a2:      0 }, //  +2 dB
    BiquadCoeffs { b0:  16439, b1:  -16060, b2:      0, a1:  -16116, a2:      0 }, //  +3 dB
    BiquadCoeffs { b0:  16458, b1:  -16056, b2:      0, a1:  -16130, a2:      0 }, //  +4 dB
    BiquadCoeffs { b0:  16477, b1:  -16051, b2:      0, a1:  -16145, a2:      0 }, //  +5 dB
    BiquadCoeffs { b0:  16497, b1:  -16045, b2:      0, a1:  -16158, a2:      0 }, //  +6 dB
    BiquadCoeffs { b0:  16516, b1:  -16038, b2:      0, a1:  -16170, a2:      0 }, //  +7 dB
    BiquadCoeffs { b0:  16537, b1:  -16030, b2:      0, a1:  -16182, a2:      0 }, //  +8 dB
    BiquadCoeffs { b0:  16557, b1:  -16020, b2:      0, a1:  -16193, a2:      0 }, //  +9 dB
    BiquadCoeffs { b0:  16579, b1:  -16010, b2:      0, a1:  -16204, a2:      0 }, // +10 dB
    BiquadCoeffs { b0:  16600, b1:  -15998, b2:      0, a1:  -16214, a2:      0 }, // +11 dB
    BiquadCoeffs { b0:  16623, b1:  -15984, b2:      0, a1:  -16224, a2:      0 }, // +12 dB
];

/// Q14 2nd-order RBJ peaking EQ coefficients at `f0 = 1000 Hz`, `Q = 1.0`, `fs = 48000 Hz`.
/// Max magnitude error vs double-precision float across the entire range: < 0.01 dB.
const MID_TABLE: [BiquadCoeffs; 25] = [
    BiquadCoeffs { b0:  14970, b1:  -28745, b2:  14022, a1:  -28745, a2:  12609 }, // -12 dB
    BiquadCoeffs { b0:  15096, b1:  -28931, b2:  14085, a1:  -28931, a2:  12797 }, // -11 dB
    BiquadCoeffs { b0:  15219, b1:  -29109, b2:  14141, a1:  -29109, a2:  12977 }, // -10 dB
    BiquadCoeffs { b0:  15340, b1:  -29280, b2:  14192, a1:  -29280, a2:  13148 }, //  -9 dB
    BiquadCoeffs { b0:  15460, b1:  -29442, b2:  14237, a1:  -29442, a2:  13312 }, //  -8 dB
    BiquadCoeffs { b0:  15578, b1:  -29597, b2:  14275, a1:  -29597, a2:  13469 }, //  -7 dB
    BiquadCoeffs { b0:  15694, b1:  -29746, b2:  14308, a1:  -29746, a2:  13618 }, //  -6 dB
    BiquadCoeffs { b0:  15810, b1:  -29887, b2:  14335, a1:  -29887, a2:  13761 }, //  -5 dB
    BiquadCoeffs { b0:  15925, b1:  -30021, b2:  14355, a1:  -30021, a2:  13896 }, //  -4 dB
    BiquadCoeffs { b0:  16040, b1:  -30149, b2:  14370, a1:  -30149, a2:  14025 }, //  -3 dB
    BiquadCoeffs { b0:  16154, b1:  -30271, b2:  14378, a1:  -30271, a2:  14148 }, //  -2 dB
    BiquadCoeffs { b0:  16269, b1:  -30387, b2:  14380, a1:  -30387, a2:  14265 }, //  -1 dB
    BiquadCoeffs { b0:  16384, b1:       0, b2:      0, a1:       0, a2:      0 }, //  +0 dB
    BiquadCoeffs { b0:  16500, b1:  -30602, b2:  14366, a1:  -30602, a2:  14482 }, //  +1 dB
    BiquadCoeffs { b0:  16617, b1:  -30702, b2:  14350, a1:  -30702, a2:  14583 }, //  +2 dB
    BiquadCoeffs { b0:  16736, b1:  -30797, b2:  14326, a1:  -30797, a2:  14678 }, //  +3 dB
    BiquadCoeffs { b0:  16856, b1:  -30886, b2:  14297, a1:  -30886, a2:  14769 }, //  +4 dB
    BiquadCoeffs { b0:  16979, b1:  -30972, b2:  14260, a1:  -30972, a2:  14855 }, //  +5 dB
    BiquadCoeffs { b0:  17104, b1:  -31053, b2:  14217, a1:  -31053, a2:  14937 }, //  +6 dB
    BiquadCoeffs { b0:  17232, b1:  -31130, b2:  14166, a1:  -31130, a2:  15014 }, //  +7 dB
    BiquadCoeffs { b0:  17364, b1:  -31203, b2:  14108, a1:  -31203, a2:  15088 }, //  +8 dB
    BiquadCoeffs { b0:  17499, b1:  -31272, b2:  14043, a1:  -31272, a2:  15158 }, //  +9 dB
    BiquadCoeffs { b0:  17638, b1:  -31338, b2:  13970, a1:  -31338, a2:  15224 }, // +10 dB
    BiquadCoeffs { b0:  17782, b1:  -31400, b2:  13889, a1:  -31400, a2:  15287 }, // +11 dB
    BiquadCoeffs { b0:  17931, b1:  -31459, b2:  13799, a1:  -31459, a2:  15346 }, // +12 dB
];

/// Q14 2nd-order RBJ high-shelf coefficients at `f0 = 6000 Hz`, `S = 0.7071`, `fs = 48000 Hz`.
/// Max magnitude error vs double-precision float across the entire range: < 0.002 dB.
const TREBLE_TABLE: [BiquadCoeffs; 25] = [
    BiquadCoeffs { b0:   6086, b1:   -3390, b2:    833, a1:  -18757, a2:   5902 }, // -12 dB
    BiquadCoeffs { b0:   6603, b1:   -3873, b2:    969, a1:  -18455, a2:   5770 }, // -11 dB
    BiquadCoeffs { b0:   7166, b1:   -4413, b2:   1122, a1:  -18144, a2:   5635 }, // -10 dB
    BiquadCoeffs { b0:   7779, b1:   -5015, b2:   1294, a1:  -17824, a2:   5498 }, //  -9 dB
    BiquadCoeffs { b0:   8445, b1:   -5686, b2:   1489, a1:  -17494, a2:   5358 }, //  -8 dB
    BiquadCoeffs { b0:   9171, b1:   -6434, b2:   1707, a1:  -17156, a2:   5216 }, //  -7 dB
    BiquadCoeffs { b0:   9960, b1:   -7265, b2:   1952, a1:  -16808, a2:   5072 }, //  -6 dB
    BiquadCoeffs { b0:  10820, b1:   -8188, b2:   2227, a1:  -16451, a2:   4925 }, //  -5 dB
    BiquadCoeffs { b0:  11754, b1:   -9212, b2:   2534, a1:  -16085, a2:   4777 }, //  -4 dB
    BiquadCoeffs { b0:  12771, b1:  -10347, b2:   2878, a1:  -15710, a2:   4626 }, //  -3 dB
    BiquadCoeffs { b0:  13876, b1:  -11604, b2:   3261, a1:  -15325, a2:   4474 }, //  -2 dB
    BiquadCoeffs { b0:  15078, b1:  -12995, b2:   3689, a1:  -14932, a2:   4321 }, //  -1 dB
    BiquadCoeffs { b0:  16384, b1:       0, b2:      0, a1:       0, a2:      0 }, //  +0 dB
    BiquadCoeffs { b0:  17803, b1:  -16226, b2:   4695, a1:  -14120, a2:   4009 }, //  +1 dB
    BiquadCoeffs { b0:  19345, b1:  -18095, b2:   5283, a1:  -13702, a2:   3851 }, //  +2 dB
    BiquadCoeffs { b0:  21020, b1:  -20155, b2:   5935, a1:  -13275, a2:   3692 }, //  +3 dB
    BiquadCoeffs { b0:  22838, b1:  -22421, b2:   6658, a1:  -12841, a2:   3532 }, //  +4 dB
    BiquadCoeffs { b0:  24810, b1:  -24912, b2:   7458, a1:  -12399, a2:   3372 }, //  +5 dB
    BiquadCoeffs { b0:  26950, b1:  -27647, b2:   8342, a1:  -11950, a2:   3211 }, //  +6 dB
    BiquadCoeffs { b0:  29270, b1:  -30649, b2:   9318, a1:  -11494, a2:   3049 }, //  +7 dB
    BiquadCoeffs { b0:  31785, b1:  -33939, b2:  10395, a1:  -11032, a2:   2888 }, //  +8 dB
    BiquadCoeffs { b0:  34509, b1:  -37542, b2:  11580, a1:  -10563, a2:   2726 }, //  +9 dB
    BiquadCoeffs { b0:  37458, b1:  -41482, b2:  12883, a1:  -10089, a2:   2564 }, // +10 dB
    BiquadCoeffs { b0:  40651, b1:  -45789, b2:  14316, a1:   -9610, a2:   2403 }, // +11 dB
    BiquadCoeffs { b0:  44104, b1:  -50491, b2:  15888, a1:   -9126, a2:   2242 }, // +12 dB
];

#[inline]
const fn db_to_index(db: i8) -> usize {
    (clamp_i8(db, MIN_GAIN_DB, MAX_GAIN_DB) - MIN_GAIN_DB) as usize
}

/// Compute `(left_gain_q14, right_gain_q14)` for stereo balance `-100..=+100`.
#[inline]
pub const fn balance_gains_q14(balance: i8) -> (i32, i32) {
    let b = clamp_i8(balance, MIN_BALANCE, MAX_BALANCE) as i32;
    if b < 0 {
        let right = ((100 + b) * Q14_ONE + 50) / 100;
        (Q14_ONE, right)
    } else if b > 0 {
        let left = ((100 - b) * Q14_ONE + 50) / 100;
        (left, Q14_ONE)
    } else {
        (Q14_ONE, Q14_ONE)
    }
}

/// Zero-heap, zero-float Q14 fixed-point 3-band EQ & stereo balance processor.
pub struct ThreeBandEq {
    settings: EqSettings,
    bass: StereoBiquad,
    mid: StereoBiquad,
    treble: StereoBiquad,
    bal_left_q14: i32,
    bal_right_q14: i32,
}

impl ThreeBandEq {
    /// Construct a flat (bypassed) 3-band EQ.
    pub const fn new() -> Self {
        Self {
            settings: EqSettings::FLAT,
            bass: StereoBiquad::new(),
            mid: StereoBiquad::new(),
            treble: StereoBiquad::new(),
            bal_left_q14: Q14_ONE,
            bal_right_q14: Q14_ONE,
        }
    }

    /// Return the active (sanitized) EQ settings.
    #[inline]
    pub const fn settings(&self) -> EqSettings {
        self.settings
    }

    /// True when the EQ is on the zero-cost bypass fast-path.
    #[inline]
    pub const fn is_bypassed(&self) -> bool {
        self.settings.is_flat()
    }

    /// Update EQ band gains and stereo balance (clamps out-of-range inputs).
    pub fn set_settings(&mut self, settings: EqSettings) {
        let s = settings.sanitized();
        self.settings = s;
        self.bass
            .set_coeffs(BASS_TABLE[db_to_index(s.bass_db)], s.bass_db != 0);
        self.mid
            .set_coeffs(MID_TABLE[db_to_index(s.mid_db)], s.mid_db != 0);
        self.treble
            .set_coeffs(TREBLE_TABLE[db_to_index(s.treble_db)], s.treble_db != 0);
        let (gl, gr) = balance_gains_q14(s.balance);
        self.bal_left_q14 = gl;
        self.bal_right_q14 = gr;
    }

    /// Apply a named EQ preset.
    pub fn apply_preset(&mut self, preset: EqPreset) {
        self.set_settings(preset.settings());
    }

    /// Reset all biquad delay lines to zero (e.g. on output route switch).
    pub fn reset_state(&mut self) {
        self.bass.reset();
        self.mid.reset();
        self.treble.reset();
    }

    /// Process a single stereo `i32` mix frame with headroom clamping (no wraparound).
    #[inline]
    pub fn process_frame_i32(&mut self, frame: [i32; 2]) -> [i32; 2] {
        if self.settings.is_flat() {
            return frame;
        }
        let (l, r) = self.process_inner(frame[0] as i64, frame[1] as i64);
        [
            l.clamp(-MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT) as i32,
            r.clamp(-MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT) as i32,
        ]
    }

    /// Process a stereo `i32` mix buffer in-place (SexBell's pre-limiter mix format).
    /// Hits an immediate zero-cost bypass when flat.
    #[inline]
    pub fn process_i32_stereo(&mut self, mix: &mut [[i32; 2]]) {
        if self.settings.is_flat() {
            return;
        }
        for frame in mix.iter_mut() {
            let (l, r) = self.process_inner(frame[0] as i64, frame[1] as i64);
            frame[0] = l.clamp(-MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT) as i32;
            frame[1] = r.clamp(-MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT) as i32;
        }
    }

    /// Process a stereo `i16` PCM buffer in-place with strict S16 saturation clamping
    /// (`-32768..=32767`, never wrapping around). Hits an immediate bypass when flat.
    #[inline]
    pub fn process_i16_stereo(&mut self, frames: &mut [[i16; 2]]) {
        if self.settings.is_flat() {
            return;
        }
        for frame in frames.iter_mut() {
            let (l, r) = self.process_inner(frame[0] as i64, frame[1] as i64);
            frame[0] = l.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
            frame[1] = r.clamp(i16::MIN as i64, i16::MAX as i64) as i16;
        }
    }

    #[inline]
    fn process_inner(&mut self, mut l: i64, mut r: i64) -> (i64, i64) {
        if self.bass.active {
            (l, r) = self.bass.process(l, r);
        }
        if self.mid.active {
            (l, r) = self.mid.process(l, r);
        }
        if self.treble.active {
            (l, r) = self.treble.process(l, r);
        }
        if self.settings.balance != 0 {
            l = mul_q14(l, self.bal_left_q14);
            r = mul_q14(r, self.bal_right_q14);
        }
        (l, r)
    }
}

#[inline]
fn mul_q14(sample: i64, gain_q14: i32) -> i64 {
    let prod = sample * (gain_q14 as i64);
    if prod >= 0 {
        (prod + Q14_HALF) >> Q14_SHIFT
    } else {
        -((-prod + Q14_HALF) >> Q14_SHIFT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generate a pure sine tone at `freq_hz` (48 kHz sample rate), run it through
    /// `eq`, discard the first `warmup` frames, and return the steady-state RMS
    /// amplitude of the left channel.
    fn measure_tone_rms(eq: &mut ThreeBandEq, freq_hz: f64, amp: f64) -> f64 {
        eq.reset_state();
        let total = 4800usize; // 100 ms
        let warmup = 2400usize; // 50 ms settle
        let mut sum_sq = 0.0f64;
        for n in 0..total {
            let x = (amp * (2.0 * core::f64::consts::PI * freq_hz * (n as f64) / 48_000.0).sin())
                .round() as i32;
            let y = eq.process_frame_i32([x, x]);
            if n >= warmup {
                let yf = y[0] as f64;
                sum_sq += yf * yf;
            }
        }
        (sum_sq / ((total - warmup) as f64)).sqrt()
    }

    #[test]
    fn flat_bypass_is_bit_exact_and_fast_path() {
        let mut eq = ThreeBandEq::new();
        assert!(eq.is_bypassed());
        let orig = [
            [0i32, 0],
            [12345, -23456],
            [32767, -32768],
            [100_000, -100_000],
        ];
        let mut buf = orig;
        eq.process_i32_stereo(&mut buf);
        assert_eq!(buf, orig);

        let orig16 = [[0i16, 0], [32767, -32768], [-1234, 5678]];
        let mut buf16 = orig16;
        eq.process_i16_stereo(&mut buf16);
        assert_eq!(buf16, orig16);
    }

    #[test]
    fn settings_sanitize_clamps_out_of_range_values() {
        let mut eq = ThreeBandEq::new();
        eq.set_settings(EqSettings {
            bass_db: 50,
            mid_db: -40,
            treble_db: 127,
            balance: -120,
        });
        assert_eq!(
            eq.settings(),
            EqSettings {
                bass_db: 12,
                mid_db: -12,
                treble_db: 12,
                balance: -100,
            }
        );
    }

    #[test]
    fn bass_boost_and_cut_affect_low_frequency_more_than_high() {
        let mut flat = ThreeBandEq::new();
        let ref_low = measure_tone_rms(&mut flat, 50.0, 4000.0);
        let ref_high = measure_tone_rms(&mut flat, 10_000.0, 4000.0);

        let mut boost = ThreeBandEq::new();
        boost.set_settings(EqSettings {
            bass_db: 6,
            mid_db: 0,
            treble_db: 0,
            balance: 0,
        });
        let low_boost = measure_tone_rms(&mut boost, 50.0, 4000.0);
        let high_boost = measure_tone_rms(&mut boost, 10_000.0, 4000.0);

        let low_db = 20.0 * (low_boost / ref_low).log10();
        let high_db = 20.0 * (high_boost / ref_high).log10();
        assert!(
            (low_db - 5.5).abs() < 1.0,
            "expected ~+5.5..+6 dB at 50 Hz, got {low_db:.2} dB"
        );
        assert!(
            high_db.abs() < 0.3,
            "expected ~0 dB at 10 kHz for bass shelf, got {high_db:.2} dB"
        );

        let mut cut = ThreeBandEq::new();
        cut.set_settings(EqSettings {
            bass_db: -6,
            mid_db: 0,
            treble_db: 0,
            balance: 0,
        });
        let low_cut = measure_tone_rms(&mut cut, 50.0, 4000.0);
        let cut_db = 20.0 * (low_cut / ref_low).log10();
        assert!(
            (cut_db + 5.5).abs() < 1.0,
            "expected ~-5.5..-6 dB at 50 Hz, got {cut_db:.2} dB"
        );
    }

    #[test]
    fn mid_peaking_boosts_1khz_and_leaves_extremes_near_unity() {
        let mut flat = ThreeBandEq::new();
        let ref_mid = measure_tone_rms(&mut flat, 1000.0, 4000.0);
        let ref_low = measure_tone_rms(&mut flat, 60.0, 4000.0);
        let ref_high = measure_tone_rms(&mut flat, 14_000.0, 4000.0);

        let mut eq = ThreeBandEq::new();
        eq.set_settings(EqSettings {
            bass_db: 0,
            mid_db: 6,
            treble_db: 0,
            balance: 0,
        });
        let mid_db = 20.0 * (measure_tone_rms(&mut eq, 1000.0, 4000.0) / ref_mid).log10();
        let low_db = 20.0 * (measure_tone_rms(&mut eq, 60.0, 4000.0) / ref_low).log10();
        let high_db = 20.0 * (measure_tone_rms(&mut eq, 14_000.0, 4000.0) / ref_high).log10();

        assert!(
            (mid_db - 6.0).abs() < 0.25,
            "expected +6 dB at 1 kHz, got {mid_db:.2} dB"
        );
        assert!(low_db.abs() < 0.5, "60 Hz should stay near 0 dB, got {low_db:.2}");
        assert!(high_db.abs() < 0.5, "14 kHz should stay near 0 dB, got {high_db:.2}");
    }

    #[test]
    fn treble_shelf_boosts_and_cuts_high_frequencies() {
        let mut flat = ThreeBandEq::new();
        let ref_low = measure_tone_rms(&mut flat, 200.0, 4000.0);
        let ref_high = measure_tone_rms(&mut flat, 12_000.0, 4000.0);

        let mut boost = ThreeBandEq::new();
        boost.set_settings(EqSettings {
            bass_db: 0,
            mid_db: 0,
            treble_db: 6,
            balance: 0,
        });
        let high_db = 20.0 * (measure_tone_rms(&mut boost, 12_000.0, 4000.0) / ref_high).log10();
        let low_db = 20.0 * (measure_tone_rms(&mut boost, 200.0, 4000.0) / ref_low).log10();
        assert!(
            (high_db - 5.5).abs() < 1.0,
            "expected ~+5.5..+6 dB at 12 kHz, got {high_db:.2} dB"
        );
        assert!(low_db.abs() < 0.3, "200 Hz should stay near 0 dB, got {low_db:.2}");
    }

    #[test]
    fn stereo_balance_left_center_right() {
        let mut eq = ThreeBandEq::new();

        // Full left (-100): left unchanged, right silenced.
        eq.set_settings(EqSettings {
            balance: -100,
            ..EqSettings::FLAT
        });
        assert!(!eq.is_bypassed());
        let mut buf = [[10_000i16, 10_000], [-12_000, -12_000]];
        eq.process_i16_stereo(&mut buf);
        assert_eq!(buf, [[10_000, 0], [-12_000, 0]]);

        // Full right (+100): left silenced, right unchanged.
        eq.set_settings(EqSettings {
            balance: 100,
            ..EqSettings::FLAT
        });
        let mut buf2 = [[10_000i16, 10_000], [-12_000, -12_000]];
        eq.process_i16_stereo(&mut buf2);
        assert_eq!(buf2, [[0, 10_000], [0, -12_000]]);

        // Half right (+50): left attenuated to 50%, right unchanged.
        eq.set_settings(EqSettings {
            balance: 50,
            ..EqSettings::FLAT
        });
        let mut buf3 = [[10_000i16, 10_000]];
        eq.process_i16_stereo(&mut buf3);
        assert_eq!(buf3[0][1], 10_000);
        assert!((buf3[0][0] - 5_000).abs() <= 2);
    }

    #[test]
    fn extreme_boost_clamps_without_wraparound() {
        let mut eq = ThreeBandEq::new();
        eq.set_settings(EqSettings {
            bass_db: 12,
            mid_db: 12,
            treble_db: 12,
            balance: 0,
        });

        // Drive full-scale positive and negative DC/step bursts into i16 path:
        // must clamp at +32767 / -32768 and NEVER wrap around to opposite sign.
        let mut pos = [[32_767i16, 32_767]; 256];
        eq.process_i16_stereo(&mut pos);
        for &[l, r] in &pos {
            assert!(l > 0 && r > 0, "positive signal wrapped around: ({l}, {r})");
        }

        eq.reset_state();
        let mut neg = [[-32_768i16, -32_768]; 256];
        eq.process_i16_stereo(&mut neg);
        for &[l, r] in &neg {
            assert!(l < 0 && r < 0, "negative signal wrapped around: ({l}, {r})");
        }
    }

    #[test]
    fn all_presets_are_valid_and_stable() {
        let presets = [
            EqPreset::Flat,
            EqPreset::LaptopWarm,
            EqPreset::VocalClarity,
            EqPreset::BassBoost,
            EqPreset::LateNight,
        ];
        for preset in presets {
            let mut eq = ThreeBandEq::new();
            eq.apply_preset(preset);
            assert_eq!(eq.settings(), preset.settings().sanitized());
            // Impulse response decays cleanly and never diverges.
            let mut impulse = [[0i32; 2]; 2048];
            impulse[0] = [16_384, -16_384];
            eq.process_i32_stereo(&mut impulse);
            let tail = impulse[2047];
            assert!(
                tail[0].abs() < 16 && tail[1].abs() < 16,
                "preset {preset:?} did not settle: tail={tail:?}"
            );
        }
    }
}
