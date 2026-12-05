// SPDX-License-Identifier: GPL-3.0-only
//! Zero-alloc, zero-float fixed-block overlap-add FIR convolution engine for
//! SexBell (`48 kHz` stereo).
//!
//! Designed for deterministic room acoustics, binaural HRTF, and speaker
//! correction impulse responses on `x86_64-sex.json` (`+soft-float`):
//! - `FirConvolver<const TAPS: usize, const BLOCK: usize = 64>`: stereo
//!   overlap-add FIR convolver with independent L/R impulse responses.
//! - Q15 tap storage (`32768 == 1.0`, exact unity) and Q31-width `i64` MAC
//!   accumulation with rounding and saturation clamping (no wraparound).
//! - Impulse response normalization (`Peak`, `L1`, `Energy` via integer `isqrt`).
//! - Click-free bypass and wet/dry crossfade ramping.
//!
//! Compiles both inside `servers/sexbell` (`#![no_std]`) and standalone on the
//! host via `rustc --edition=2021 --test`.

/// Unity gain in Q15 fixed-point (`1 << 15 = 32768`).
pub const Q15_ONE: i32 = 32_768;
/// Fractional bit shift for Q15 arithmetic.
pub const Q15_SHIFT: u32 = 15;
/// Half-LSB rounding bias for Q15 arithmetic.
const Q15_HALF: i64 = (Q15_ONE as i64) / 2;

/// Unity gain in Q31 fixed-point (`1 << 31`).
pub const Q31_ONE: i64 = 1i64 << 31;
/// Fractional bit shift for Q31 arithmetic.
pub const Q31_SHIFT: u32 = 31;

/// Default overlap-add processing block size (64 frames ≈ 1.33 ms at 48 kHz).
pub const DEFAULT_BLOCK_SIZE: usize = 64;

/// Default wet/dry and bypass crossfade length in samples (64 frames ≈ 1.33 ms).
pub const DEFAULT_CROSSFADE_SAMPLES: u16 = 64;

/// Safe pre-limiter `i32` mix headroom clamp (8x full-scale S16), matching
/// `eq.rs` so downstream `dsp::soft_limit` or `MasterBusCompressor` never sees
/// `i32` wraparound.
const MIX_CLAMP_LIMIT: i64 = 262_144;

/// Normalization strategy applied to loaded impulse responses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IrNormalization {
    /// Leave impulse taps unmodified.
    None,
    /// Scale so the largest absolute tap equals `Q15_ONE` (`1.0`).
    Peak,
    /// Scale so the sum of absolute taps equals `Q15_ONE` (guarantees BIBO gain <= 1.0).
    L1,
    /// Scale so the RMS energy `sqrt(sum(h[i]^2))` equals `Q15_ONE` (unity white-noise power).
    Energy,
}

/// Stereo zero-alloc fixed-block overlap-add FIR convolver.
///
/// - `TAPS`: maximum impulse response length in samples (`>= 1`).
/// - `BLOCK`: internal fixed block size for overlap-add (`>= 1`, default `64`).
///
/// Supports independent left and right impulse responses (for HRTF and
/// asymmetric room/speaker correction) or shared mono IRs.
pub struct FirConvolver<const TAPS: usize, const BLOCK: usize = DEFAULT_BLOCK_SIZE> {
    /// Left-channel impulse response taps in Q15 (`32768 == 1.0`).
    ir_l: [i32; TAPS],
    /// Right-channel impulse response taps in Q15 (`32768 == 1.0`).
    ir_r: [i32; TAPS],
    /// Active impulse length (`1..=TAPS`).
    active_taps: usize,
    /// Overlap-add tail accumulator for left channel (Q15-scaled `i64`).
    overlap_l: [i64; TAPS],
    /// Overlap-add tail accumulator for right channel (Q15-scaled `i64`).
    overlap_r: [i64; TAPS],
    /// Configured wet mix in Q15 (`0` = 100% dry, `32768` = 100% wet).
    wet_q15: u16,
    /// Whether bypass is requested.
    bypass: bool,
    /// Current ramped effective wet mix in Q15 (`0..=32768`).
    current_wet_q15: i32,
    /// Crossfade duration in samples for bypass / wet-dry transitions.
    crossfade_samples: u16,
    /// The overlap tail holds audio from an earlier block (cleared on settled bypass).
    tail_dirty: bool,
}

impl<const TAPS: usize, const BLOCK: usize> FirConvolver<TAPS, BLOCK> {
    /// Create a new convolver initialized with a unity identity impulse
    /// (`h[0] = 1.0`), 100% wet, and bypass disabled.
    pub const fn new() -> Self {
        let mut ir_l = [0i32; TAPS];
        let mut ir_r = [0i32; TAPS];
        if TAPS > 0 {
            ir_l[0] = Q15_ONE;
            ir_r[0] = Q15_ONE;
        }
        Self {
            ir_l,
            ir_r,
            active_taps: if TAPS > 0 { 1 } else { 0 },
            overlap_l: [0i64; TAPS],
            overlap_r: [0i64; TAPS],
            wet_q15: Q15_ONE as u16,
            bypass: false,
            current_wet_q15: Q15_ONE,
            crossfade_samples: DEFAULT_CROSSFADE_SAMPLES,
            tail_dirty: false,
        }
    }

    /// Clear overlap-add tail buffers without altering the loaded impulse response.
    pub fn reset_state(&mut self) {
        for slot in &mut self.overlap_l {
            *slot = 0;
        }
        for slot in &mut self.overlap_r {
            *slot = 0;
        }
        self.tail_dirty = false;
    }

    /// Return the currently active impulse length in samples.
    #[inline]
    pub const fn active_taps(&self) -> usize {
        self.active_taps
    }

    /// Return the configured wet mix in Q15 (`0..=32768`).
    #[inline]
    pub const fn wet_q15(&self) -> u16 {
        self.wet_q15
    }

    /// Return whether bypass is enabled.
    #[inline]
    pub const fn is_bypassed(&self) -> bool {
        self.bypass
    }

    /// Return read-only slices of the active left and right Q15 impulse taps.
    #[inline]
    pub fn impulse_q15(&self) -> (&[i32], &[i32]) {
        (&self.ir_l[..self.active_taps], &self.ir_r[..self.active_taps])
    }

    /// Set the crossfade ramp length in samples (minimum 1).
    pub fn set_crossfade_samples(&mut self, samples: u16) {
        self.crossfade_samples = if samples == 0 { 1 } else { samples };
    }

    /// Set wet/dry mix in Q15 (`0` = 100% dry, `32768` = 100% wet).
    /// Smoothly crossfades over `crossfade_samples`.
    pub fn set_wet_q15(&mut self, wet_q15: u16) {
        self.wet_q15 = wet_q15.min(Q15_ONE as u16);
    }

    /// Set wet/dry mix immediately without ramping.
    pub fn set_wet_q15_immediate(&mut self, wet_q15: u16) {
        let clamped = wet_q15.min(Q15_ONE as u16);
        self.wet_q15 = clamped;
        if !self.bypass {
            self.current_wet_q15 = clamped as i32;
        }
    }

    /// Enable or disable bypass. Smoothly crossfades to/from dry signal.
    pub fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
    }

    /// Enable or disable bypass immediately without ramping.
    pub fn set_bypass_immediate(&mut self, bypass: bool) {
        self.bypass = bypass;
        self.current_wet_q15 = if bypass { 0 } else { self.wet_q15 as i32 };
        if bypass {
            self.reset_state();
        }
    }

    /// Load a unity identity impulse (`h[0] = Q15_ONE`) into both channels.
    pub fn load_identity(&mut self) {
        self.clear_ir();
        if TAPS > 0 {
            self.ir_l[0] = Q15_ONE;
            self.ir_r[0] = Q15_ONE;
            self.active_taps = 1;
        }
        self.reset_state();
    }

    /// Load a pure integer-sample delay impulse (`h[delay] = Q15_ONE`).
    /// Clamps `delay` to `TAPS - 1`.
    pub fn load_delay(&mut self, delay_samples: usize) {
        self.clear_ir();
        if TAPS == 0 {
            return;
        }
        let d = delay_samples.min(TAPS - 1);
        self.ir_l[d] = Q15_ONE;
        self.ir_r[d] = Q15_ONE;
        self.active_taps = d + 1;
        self.reset_state();
    }

    /// Load a mono Q15 (`i32`, where `32768 == 1.0`) impulse into both channels.
    pub fn load_mono_q15(&mut self, ir: &[i32], norm: IrNormalization) {
        self.load_stereo_q15(ir, ir, norm);
    }

    /// Load independent left and right Q15 (`i32`, `32768 == 1.0`) impulse
    /// responses, optionally normalizing each channel.
    pub fn load_stereo_q15(&mut self, left: &[i32], right: &[i32], norm: IrNormalization) {
        self.clear_ir();
        if TAPS == 0 {
            return;
        }
        let n_l = left.len().min(TAPS);
        let n_r = right.len().min(TAPS);
        let mut i = 0;
        while i < n_l {
            self.ir_l[i] = left[i];
            i += 1;
        }
        let mut j = 0;
        while j < n_r {
            self.ir_r[j] = right[j];
            j += 1;
        }
        let max_len = if n_l > n_r { n_l } else { n_r };
        self.active_taps = if max_len == 0 { 1 } else { max_len };
        self.normalize_ir(norm);
        self.trim_trailing_zeros();
        self.reset_state();
    }

    /// Load a mono Q15 `i16` impulse response (where `32767 ≈ 1.0`) into both
    /// channels, optionally normalizing.
    pub fn load_mono_i16(&mut self, ir: &[i16], norm: IrNormalization) {
        self.load_stereo_i16(ir, ir, norm);
    }

    /// Load independent left and right Q15 `i16` impulse responses.
    pub fn load_stereo_i16(&mut self, left: &[i16], right: &[i16], norm: IrNormalization) {
        self.clear_ir();
        if TAPS == 0 {
            return;
        }
        let n_l = left.len().min(TAPS);
        let n_r = right.len().min(TAPS);
        let mut i = 0;
        while i < n_l {
            self.ir_l[i] = left[i] as i32;
            i += 1;
        }
        let mut j = 0;
        while j < n_r {
            self.ir_r[j] = right[j] as i32;
            j += 1;
        }
        let max_len = if n_l > n_r { n_l } else { n_r };
        self.active_taps = if max_len == 0 { 1 } else { max_len };
        self.normalize_ir(norm);
        self.trim_trailing_zeros();
        self.reset_state();
    }

    /// Load independent left and right Q31 (`i32`, where `2^31 - 1 ≈ 1.0`)
    /// impulse responses, rounding down to Q15 taps before optional normalization.
    pub fn load_stereo_q31(&mut self, left: &[i32], right: &[i32], norm: IrNormalization) {
        self.clear_ir();
        if TAPS == 0 {
            return;
        }
        let n_l = left.len().min(TAPS);
        let n_r = right.len().min(TAPS);
        let mut i = 0;
        while i < n_l {
            self.ir_l[i] = q31_to_q15(left[i]);
            i += 1;
        }
        let mut j = 0;
        while j < n_r {
            self.ir_r[j] = q31_to_q15(right[j]);
            j += 1;
        }
        let max_len = if n_l > n_r { n_l } else { n_r };
        self.active_taps = if max_len == 0 { 1 } else { max_len };
        self.normalize_ir(norm);
        self.trim_trailing_zeros();
        self.reset_state();
    }

    /// Normalize currently loaded left and right impulses according to `norm`.
    pub fn normalize_ir(&mut self, norm: IrNormalization) {
        if norm == IrNormalization::None || self.active_taps == 0 {
            return;
        }
        normalize_slice_q15(&mut self.ir_l[..self.active_taps], norm);
        normalize_slice_q15(&mut self.ir_r[..self.active_taps], norm);
    }

    /// Process a stereo `i32` mix buffer in-place using fixed-block overlap-add.
    ///
    /// Samples are saturated to `[-MIX_CLAMP_LIMIT, MIX_CLAMP_LIMIT]` to
    /// prevent `i32` wraparound while preserving headroom for downstream
    /// dynamics/limiting.
    pub fn process_i32_stereo(&mut self, frames: &mut [[i32; 2]]) {
        if frames.is_empty() || TAPS == 0 || BLOCK == 0 {
            return;
        }
        let target_wet = if self.bypass { 0 } else { self.wet_q15 as i32 };
        // Bypass fast-path once crossfade has settled at 0. The overlap tail is
        // dropped so re-enabling does not replay audio from before the bypass.
        if target_wet == 0 && self.current_wet_q15 == 0 {
            if self.tail_dirty {
                self.reset_state();
            }
            return;
        }

        let mut offset = 0;
        while offset < frames.len() {
            let chunk_len = (frames.len() - offset).min(BLOCK);
            self.process_block_i32(&mut frames[offset..offset + chunk_len], target_wet);
            offset += chunk_len;
        }
    }

    /// Process a stereo `i16` PCM buffer in-place with saturation to `i16::MIN..=i16::MAX`.
    pub fn process_i16_stereo(&mut self, frames: &mut [[i16; 2]]) {
        if frames.is_empty() || TAPS == 0 || BLOCK == 0 {
            return;
        }
        let target_wet = if self.bypass { 0 } else { self.wet_q15 as i32 };
        if target_wet == 0 && self.current_wet_q15 == 0 {
            if self.tail_dirty {
                self.reset_state();
            }
            return;
        }

        let mut tmp = [[0i32; 2]; BLOCK];
        let mut offset = 0;
        while offset < frames.len() {
            let chunk_len = (frames.len() - offset).min(BLOCK);
            for i in 0..chunk_len {
                tmp[i] = [frames[offset + i][0] as i32, frames[offset + i][1] as i32];
            }
            self.process_block_i32(&mut tmp[..chunk_len], target_wet);
            for i in 0..chunk_len {
                frames[offset + i] = [
                    clamp_i64_to_i16(tmp[i][0] as i64),
                    clamp_i64_to_i16(tmp[i][1] as i64),
                ];
            }
            offset += chunk_len;
        }
    }

    /// Core fixed-block overlap-add step for `n <= BLOCK` stereo frames.
    fn process_block_i32(&mut self, block: &mut [[i32; 2]], target_wet: i32) {
        let n = block.len();
        self.tail_dirty = true;
        debug_assert!(n <= BLOCK);

        let mut acc_l = [0i64; BLOCK];
        let mut acc_r = [0i64; BLOCK];

        // 1. Seed current block accumulators from the saved overlap tail.
        let copy_n = n.min(TAPS);
        for k in 0..copy_n {
            acc_l[k] = self.overlap_l[k];
            acc_r[k] = self.overlap_r[k];
        }

        // 2. Shift remaining overlap tail left by `n` samples.
        if n < TAPS {
            let rem = TAPS - n;
            for k in 0..rem {
                self.overlap_l[k] = self.overlap_l[k + n];
                self.overlap_r[k] = self.overlap_r[k + n];
            }
            for k in rem..TAPS {
                self.overlap_l[k] = 0;
                self.overlap_r[k] = 0;
            }
        } else {
            for k in 0..TAPS {
                self.overlap_l[k] = 0;
                self.overlap_r[k] = 0;
            }
        }

        // 3. Convolve input block with active IR taps into `acc` and `overlap`.
        //    Since `i < n` and `j < active_taps <= TAPS`, `i + j - n < TAPS`
        //    holds unconditionally whenever `i + j >= n`.
        let taps = self.active_taps;
        for i in 0..n {
            let xl = block[i][0] as i64;
            let xr = block[i][1] as i64;
            if xl != 0 {
                for j in 0..taps {
                    let h = self.ir_l[j] as i64;
                    if h == 0 {
                        continue;
                    }
                    let prod = xl.saturating_mul(h);
                    let idx = i + j;
                    if idx < n {
                        acc_l[idx] = acc_l[idx].saturating_add(prod);
                    } else {
                        self.overlap_l[idx - n] = self.overlap_l[idx - n].saturating_add(prod);
                    }
                }
            }
            if xr != 0 {
                for j in 0..taps {
                    let h = self.ir_r[j] as i64;
                    if h == 0 {
                        continue;
                    }
                    let prod = xr.saturating_mul(h);
                    let idx = i + j;
                    if idx < n {
                        acc_r[idx] = acc_r[idx].saturating_add(prod);
                    } else {
                        self.overlap_r[idx - n] = self.overlap_r[idx - n].saturating_add(prod);
                    }
                }
            }
        }

        // 4. Finalize Q15 rounding, wet/dry crossfade, and saturation clamp.
        let step = ((Q15_ONE + (self.crossfade_samples as i32) - 1)
            / (self.crossfade_samples as i32))
            .max(1);

        for i in 0..n {
            if self.current_wet_q15 < target_wet {
                self.current_wet_q15 = (self.current_wet_q15 + step).min(target_wet);
            } else if self.current_wet_q15 > target_wet {
                self.current_wet_q15 = (self.current_wet_q15 - step).max(target_wet);
            }

            let wet_l = round_shift_q15(acc_l[i]);
            let wet_r = round_shift_q15(acc_r[i]);

            let wet_gain = self.current_wet_q15 as i64;
            let dry_gain = (Q15_ONE as i64) - wet_gain;

            let out_l = if wet_gain == Q15_ONE as i64 {
                wet_l
            } else if wet_gain == 0 {
                block[i][0] as i64
            } else {
                let mix = (block[i][0] as i64)
                    .saturating_mul(dry_gain)
                    .saturating_add(wet_l.saturating_mul(wet_gain));
                round_shift_q15(mix)
            };

            let out_r = if wet_gain == Q15_ONE as i64 {
                wet_r
            } else if wet_gain == 0 {
                block[i][1] as i64
            } else {
                let mix = (block[i][1] as i64)
                    .saturating_mul(dry_gain)
                    .saturating_add(wet_r.saturating_mul(wet_gain));
                round_shift_q15(mix)
            };

            block[i][0] = clamp_mix_i32(out_l);
            block[i][1] = clamp_mix_i32(out_r);
        }
    }

    fn clear_ir(&mut self) {
        for slot in &mut self.ir_l {
            *slot = 0;
        }
        for slot in &mut self.ir_r {
            *slot = 0;
        }
        self.active_taps = 0;
    }

    fn trim_trailing_zeros(&mut self) {
        let mut last = self.active_taps;
        while last > 1 && self.ir_l[last - 1] == 0 && self.ir_r[last - 1] == 0 {
            last -= 1;
        }
        self.active_taps = last;
    }
}

impl<const TAPS: usize, const BLOCK: usize> Default for FirConvolver<TAPS, BLOCK> {
    fn default() -> Self {
        Self::new()
    }
}

/// Convert a Q31 signed tap (`2^31 == 1.0`) to Q15 (`32768 == 1.0`) with
/// symmetric rounding.
#[inline]
pub const fn q31_to_q15(v: i32) -> i32 {
    let shift = Q31_SHIFT - Q15_SHIFT; // 16
    let half = 1i64 << (shift - 1);
    let x = v as i64;
    if x >= 0 {
        ((x + half) >> shift) as i32
    } else {
        -((-x + half) >> shift) as i32
    }
}

/// Signed symmetric rounding shift right by `Q15_SHIFT` (15 bits).
#[inline]
const fn round_shift_q15(acc: i64) -> i64 {
    if acc >= 0 {
        acc.saturating_add(Q15_HALF) >> Q15_SHIFT
    } else {
        let mag = acc.unsigned_abs();
        let rounded = mag.saturating_add(Q15_HALF as u64) >> Q15_SHIFT;
        -(rounded as i64)
    }
}

/// Clamp an `i64` sample to the safe pre-limiter `i32` mix range.
#[inline]
const fn clamp_mix_i32(v: i64) -> i32 {
    if v > MIX_CLAMP_LIMIT {
        MIX_CLAMP_LIMIT as i32
    } else if v < -MIX_CLAMP_LIMIT {
        (-MIX_CLAMP_LIMIT) as i32
    } else {
        v as i32
    }
}

/// Clamp an `i64` sample to `i16::MIN..=i16::MAX`.
#[inline]
const fn clamp_i64_to_i16(v: i64) -> i16 {
    if v > i16::MAX as i64 {
        i16::MAX
    } else if v < i16::MIN as i64 {
        i16::MIN
    } else {
        v as i16
    }
}

/// Integer square root for `u128` (exact floor `sqrt(n)`), zero-float.
#[inline]
const fn isqrt_u128(n: u128) -> u128 {
    if n < 2 {
        return n;
    }
    let shift = (128 - n.leading_zeros() + 1) / 2;
    let mut x = 1u128 << shift;
    loop {
        let next = (x + n / x) >> 1;
        if next >= x {
            return x;
        }
        x = next;
    }
}

/// Normalize a Q15 impulse slice in-place according to `norm`.
fn normalize_slice_q15(taps: &mut [i32], norm: IrNormalization) {
    let denom: u128 = match norm {
        IrNormalization::None => return,
        IrNormalization::Peak => {
            let mut max_abs: u128 = 0;
            for &t in taps.iter() {
                let a = (t as i64).unsigned_abs() as u128;
                if a > max_abs {
                    max_abs = a;
                }
            }
            max_abs
        }
        IrNormalization::L1 => {
            let mut sum: u128 = 0;
            for &t in taps.iter() {
                sum = sum.saturating_add((t as i64).unsigned_abs() as u128);
            }
            sum
        }
        IrNormalization::Energy => {
            let mut sum_sq: u128 = 0;
            for &t in taps.iter() {
                let a = (t as i64).unsigned_abs() as u128;
                sum_sq = sum_sq.saturating_add(a.saturating_mul(a));
            }
            isqrt_u128(sum_sq)
        }
    };

    if denom == 0 {
        return;
    }

    let target = Q15_ONE as u128;
    let half = denom / 2;
    for t in taps.iter_mut() {
        let neg = *t < 0;
        let mag = (*t as i64).unsigned_abs() as u128;
        let scaled = (mag.saturating_mul(target).saturating_add(half)) / denom;
        let clamped = if scaled > (MIX_CLAMP_LIMIT as u128) {
            MIX_CLAMP_LIMIT as i32
        } else {
            scaled as i32
        };
        *t = if neg { -clamped } else { clamped };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impulse_identity_is_bit_exact() {
        let mut conv: FirConvolver<32, 16> = FirConvolver::new();
        conv.load_identity();
        assert_eq!(conv.active_taps(), 1);

        let mut buf = [[0i32; 2]; 40];
        for (i, frame) in buf.iter_mut().enumerate() {
            frame[0] = (i as i32) * 500 - 10_000;
            frame[1] = 15_000 - (i as i32) * 350;
        }
        let expected = buf;

        conv.process_i32_stereo(&mut buf);
        assert_eq!(buf, expected, "identity impulse must be bit-exact");
    }

    #[test]
    fn impulse_delay_spans_multiple_overlap_add_blocks() {
        // Delay of 20 samples across block size 8 exercises multi-block overlap-add.
        let mut conv: FirConvolver<32, 8> = FirConvolver::new();
        conv.load_delay(20);
        assert_eq!(conv.active_taps(), 21);

        let mut buf = [[0i32; 2]; 64];
        buf[3] = [12_345, -23_456];
        buf[10] = [-7_777, 8_888];

        // Process in irregular chunk sizes to verify block-boundary invariance.
        conv.process_i32_stereo(&mut buf[0..5]);
        conv.process_i32_stereo(&mut buf[5..19]);
        conv.process_i32_stereo(&mut buf[19..64]);

        for (i, &frame) in buf.iter().enumerate() {
            if i == 23 {
                assert_eq!(frame, [12_345, -23_456]);
            } else if i == 30 {
                assert_eq!(frame, [-7_777, 8_888]);
            } else {
                assert_eq!(frame, [0, 0], "unexpected energy at sample {i}: {frame:?}");
            }
        }
    }

    #[test]
    fn multi_tap_hrtf_stereo_convolution_matches_direct_sum() {
        let ir_l = [Q15_ONE / 2, Q15_ONE / 4, -Q15_ONE / 8];
        let ir_r = [0, Q15_ONE / 2, Q15_ONE / 2];

        let mut conv: FirConvolver<16, 4> = FirConvolver::new();
        conv.load_stereo_q15(&ir_l, &ir_r, IrNormalization::None);

        let mut buf = [[0i32; 2]; 12];
        buf[0] = [8_000, 4_000];
        buf[1] = [4_000, -2_000];

        conv.process_i32_stereo(&mut buf);

        // Left: [8000, 4000] * [0.5, 0.25, -0.125]
        // y[0] = 4000
        // y[1] = 2000 + 2000 = 4000
        // y[2] = -1000 + 1000 = 0
        // y[3] = -500
        assert_eq!(buf[0][0], 4_000);
        assert_eq!(buf[1][0], 4_000);
        assert_eq!(buf[2][0], 0);
        assert_eq!(buf[3][0], -500);
        assert_eq!(buf[4][0], 0);

        // Right: [4000, -2000] * [0, 0.5, 0.5]
        // y[0] = 0
        // y[1] = 2000
        // y[2] = 2000 - 1000 = 1000
        // y[3] = -1000
        assert_eq!(buf[0][1], 0);
        assert_eq!(buf[1][1], 2_000);
        assert_eq!(buf[2][1], 1_000);
        assert_eq!(buf[3][1], -1_000);
        assert_eq!(buf[4][1], 0);
    }

    #[test]
    fn wet_dry_mix_and_bypass_crossfade() {
        let mut conv: FirConvolver<16, 8> = FirConvolver::new();
        conv.load_delay(4);
        // 50% wet / 50% dry immediately.
        conv.set_wet_q15_immediate((Q15_ONE / 2) as u16);

        let mut buf = [[0i32; 2]; 12];
        buf[0] = [10_000, -10_000];
        conv.process_i32_stereo(&mut buf);

        assert_eq!(buf[0], [5_000, -5_000], "dry half at t=0");
        assert_eq!(buf[4], [5_000, -5_000], "wet delayed half at t=4");

        // Smooth bypass crossfade over 8 samples: DC input with inverted IR
        // transitions monotonically from inverted (-10000) to dry (+10000).
        let mut inv: FirConvolver<8, 8> = FirConvolver::new();
        inv.load_mono_q15(&[-Q15_ONE], IrNormalization::None);
        inv.set_wet_q15_immediate(Q15_ONE as u16);
        inv.set_crossfade_samples(8);
        inv.set_bypass(true);

        let mut ramp = [[10_000i32, 10_000]; 16];
        inv.process_i32_stereo(&mut ramp);

        for i in 1..16 {
            assert!(
                ramp[i][0] >= ramp[i - 1][0],
                "bypass crossfade must be monotonic at {i}: {} < {}",
                ramp[i][0],
                ramp[i - 1][0]
            );
        }
        assert_eq!(ramp[15], [10_000, 10_000], "bypass must settle to 100% dry");
    }

    #[test]
    fn impulse_normalization_modes() {
        // L1 normalization guarantees sum(|h|) == Q15_ONE.
        let mut conv: FirConvolver<8, 8> = FirConvolver::new();
        conv.load_mono_q15(&[Q15_ONE, Q15_ONE, -Q15_ONE, Q15_ONE], IrNormalization::L1);
        let (l, _) = conv.impulse_q15();
        let l1: i32 = l.iter().map(|v| v.abs()).sum();
        assert_eq!(l1, Q15_ONE);

        // Energy (L2) normalization: [3, 4] has norm 5 -> [3/5, 4/5] * 32768.
        conv.load_mono_q15(&[3_000, 4_000], IrNormalization::Energy);
        let (l2, _) = conv.impulse_q15();
        let expected_0 = (3 * Q15_ONE + 2) / 5;
        let expected_1 = (4 * Q15_ONE + 2) / 5;
        assert!((l2[0] - expected_0).abs() <= 1);
        assert!((l2[1] - expected_1).abs() <= 1);

        // Peak normalization scales max(|h|) to Q15_ONE.
        conv.load_mono_q15(&[1_000, -4_000, 2_000], IrNormalization::Peak);
        let (pk, _) = conv.impulse_q15();
        assert_eq!(pk[1], -Q15_ONE);
        assert_eq!(pk[0], Q15_ONE / 4);
    }

    #[test]
    fn overflow_saturation_never_wraps_around() {
        let mut conv: FirConvolver<32, 16> = FirConvolver::new();
        // Deliberately unnormalized +32x DC-gain impulse.
        let hot_ir = [Q15_ONE; 32];
        conv.load_mono_q15(&hot_ir, IrNormalization::None);

        let mut pos_i16 = [[i16::MAX, i16::MAX]; 64];
        conv.process_i16_stereo(&mut pos_i16);
        for &[l, r] in &pos_i16 {
            assert_eq!(l, i16::MAX, "positive saturation must clamp to i16::MAX");
            assert_eq!(r, i16::MAX, "positive saturation must clamp to i16::MAX");
        }

        conv.reset_state();
        let mut neg_i16 = [[i16::MIN, i16::MIN]; 64];
        conv.process_i16_stereo(&mut neg_i16);
        for &[l, r] in &neg_i16 {
            assert_eq!(l, i16::MIN, "negative saturation must clamp to i16::MIN");
            assert_eq!(r, i16::MIN, "negative saturation must clamp to i16::MIN");
        }

        // Also test extreme i32 mix samples.
        conv.reset_state();
        let mut extreme = [[i32::MAX / 2, i32::MIN / 2]; 48];
        conv.process_i32_stereo(&mut extreme);
        for &[l, r] in &extreme {
            assert!(l > 0, "positive i32 mix must never wrap negative: {l}");
            assert!(r < 0, "negative i32 mix must never wrap positive: {r}");
        }
    }

    #[test]
    fn settled_bypass_drops_overlap_tail_before_reenable() {
        // A 40-sample delay leaves the impulse in the overlap tail after block 0;
        // a 1-sample crossfade lets bypass settle before the tail drains.
        let mut conv: FirConvolver<64, 8> = FirConvolver::new();
        conv.set_crossfade_samples(1);
        conv.load_delay(40);
        let mut buf = [[0i32; 2]; 8];
        buf[0] = [12_345, -12_345];
        conv.process_i32_stereo(&mut buf);

        // Bypass and let the crossfade settle, then one settled-bypass call.
        conv.set_bypass(true);
        for _ in 0..64 {
            let mut silence = [[0i32; 2]; 8];
            conv.process_i32_stereo(&mut silence);
        }
        let mut i16_silence = [[0i16; 2]; 8];
        conv.process_i16_stereo(&mut i16_silence);

        // Re-enable: silence in must give silence out (no stale tail replayed).
        conv.set_bypass(false);
        for _ in 0..64 {
            let mut silence = [[0i32; 2]; 8];
            conv.process_i32_stereo(&mut silence);
            assert_eq!(silence, [[0i32; 2]; 8]);
        }
    }
}
