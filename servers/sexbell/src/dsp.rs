// SPDX-License-Identifier: GPL-3.0-only
//! Real-time, allocation-free audio DSP primitives for SexBell.
//!
//! - `PcmRing<N>`: lock-free single-producer / single-consumer stereo PCM ring
//!   buffer using `Acquire`/`Release` atomics and power-of-two bitmask indexing.
//! - `soft_limit`: integer soft-knee headroom limiter that is bit-exact below
//!   -1.16 dBFS (`±28672`) and smoothly compresses multi-stream peaks instead
//!   of hard-clipping.
//! - `fade_out_underrun`: short linear de-click ramp applied when a stream runs
//!   dry mid-period so underruns do not produce audible clicks/crackles.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};

/// Unity gain in Q15 fixed-point (`32768 == 1.0`).
pub const Q15_UNITY: u16 = 32_768;

/// Number of samples over which per-stream gain changes ramp linearly to prevent
/// audible zipper noise (64 samples ≈ 1.33 ms at 48 kHz).
pub const GAIN_RAMP_SAMPLES: usize = 64;

/// Peak/RMS meter decay numerator per period (`224 / 256 == 0.875`).
pub const METER_DECAY_NUM: u32 = 224;
/// Peak/RMS meter decay denominator.
pub const METER_DECAY_DEN: u32 = 256;

/// Threshold (~-1.16 dBFS) below which `soft_limit` is a bit-exact pass-through.
pub const LIMITER_KNEE: i32 = 28_672;
/// Headroom above `LIMITER_KNEE` up to `i16::MAX` (32767 - 28672 = 4095).
const LIMITER_HEADROOM: i64 = 4_095;

/// Default de-click ramp length on stream underrun (64 frames ≈ 1.33 ms at 48 kHz).
pub const DECLICK_FRAMES: usize = 64;

/// Integer soft-knee headroom limiter (no heap, no floating point).
///
/// - For `|sample| <= 28672`: returns `sample as i16` unchanged.
/// - For `|sample| > 28672`: applies a smooth rational knee
///   `28672 + (excess * 4095) / (excess + 4095)` asymptotically approaching
///   `±32767`, eliminating hard-clipping crackle when multiple streams sum.
#[inline]
pub fn soft_limit(sample: i32) -> i16 {
    if sample >= -LIMITER_KNEE && sample <= LIMITER_KNEE {
        return sample as i16;
    }
    let neg = sample < 0;
    let abs = (sample as i64).unsigned_abs() as i64;
    let excess = abs - LIMITER_KNEE as i64;
    let compressed = LIMITER_KNEE as i64 + (excess * LIMITER_HEADROOM) / (excess + LIMITER_HEADROOM);
    let clamped = compressed.min(32_767) as i32;
    if neg {
        (-clamped).max(-32_768) as i16
    } else {
        clamped as i16
    }
}

/// Apply `soft_limit` to a stereo `i32` mix buffer and pack S16LE stereo bytes
/// into `out` without any heap allocation or intermediate stack copy.
#[inline]
pub fn pack_limited_s16le(mix: &[[i32; 2]], out: &mut [u8]) {
    let frames = mix.len().min(out.len() / 4);
    for (frame, &[l, r]) in mix.iter().take(frames).enumerate() {
        let ls = soft_limit(l).to_le_bytes();
        let rs = soft_limit(r).to_le_bytes();
        let at = frame * 4;
        out[at] = ls[0];
        out[at + 1] = ls[1];
        out[at + 2] = rs[0];
        out[at + 3] = rs[1];
    }
}

/// Apply a short linear de-click fade-out from `last_sample` down to zero into
/// `mix[start..]`, returning the remaining tail sample if the period ended
/// before the ramp finished.
#[inline]
pub fn fade_out_underrun(
    mix: &mut [[i32; 2]],
    start: usize,
    last_sample: [i32; 2],
    ramp_frames: usize,
) -> [i32; 2] {
    if (last_sample[0] == 0 && last_sample[1] == 0) || start >= mix.len() || ramp_frames == 0 {
        return [0, 0];
    }
    let avail = mix.len() - start;
    let n = avail.min(ramp_frames);
    let denom = ramp_frames as i64;
    let mut final_sample = [0i32; 2];
    for i in 0..n {
        let num = (ramp_frames - 1 - i) as i64;
        let l = ((last_sample[0] as i64 * num) / denom) as i32;
        let r = ((last_sample[1] as i64 * num) / denom) as i32;
        mix[start + i][0] = mix[start + i][0].saturating_add(l);
        mix[start + i][1] = mix[start + i][1].saturating_add(r);
        final_sample = [l, r];
    }
    if n < ramp_frames {
        final_sample
    } else {
        [0, 0]
    }
}

/// Lock-free single-producer / single-consumer stereo S16 PCM ring buffer.
///
/// `N` MUST be a power of two >= 2. Capacity is `N` frames (uses full `N`
/// slots via wrapping monotonic `head`/`tail` indices).
pub struct PcmRing<const N: usize> {
    head: AtomicUsize,
    tail: AtomicUsize,
    overruns: AtomicUsize,
    underruns: AtomicUsize,
    buf: UnsafeCell<[[i16; 2]; N]>,
}

// SAFETY: `push` and `mix_into` take `&mut self`, so only one caller at a time
// can build references into `buf`; through `&self` only the atomics are
// reachable. Producer and consumer still synchronize
// exclusively through Acquire/Release operations on `head` and `tail`.
unsafe impl<const N: usize> Sync for PcmRing<N> {}

impl<const N: usize> PcmRing<N> {
    pub const fn new() -> Self {
        assert!(N >= 2 && (N & (N - 1)) == 0, "PcmRing capacity must be a power of two");
        Self {
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            overruns: AtomicUsize::new(0),
            underruns: AtomicUsize::new(0),
            buf: UnsafeCell::new([[0; 2]; N]),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        tail.wrapping_sub(head)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn room(&self) -> usize {
        N.saturating_sub(self.len())
    }

    #[inline]
    pub fn overruns(&self) -> usize {
        self.overruns.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn underruns(&self) -> usize {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Producer side: push as many frames as fit without blocking or allocating.
    /// Returns the number of frames written; increments `overruns` if any dropped.
    pub fn push(&mut self, frames: &[[i16; 2]]) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Relaxed);
        let avail = N.saturating_sub(tail.wrapping_sub(head));
        let take = frames.len().min(avail);
        if take < frames.len() {
            self.overruns
                .fetch_add(frames.len() - take, Ordering::Relaxed);
        }
        let mask = N - 1;
        // SAFETY: Producer exclusively owns slots in `[tail, tail + take)`.
        let buf = unsafe { &mut *self.buf.get() };
        for (i, &frame) in frames.iter().take(take).enumerate() {
            buf[tail.wrapping_add(i) & mask] = frame;
        }
        self.tail
            .store(tail.wrapping_add(take), Ordering::Release);
        take
    }

    /// Consumer side: mix up to `want` frames into `mix` with `gain` (1/65536).
    /// Returns the number of frames consumed. If `len < want` and `len > 0`,
    /// records an underrun.
    pub fn mix_into(&mut self, mix: &mut [[i32; 2]], want: usize, gain: i64) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Relaxed);
        let have = tail.wrapping_sub(head);
        let n = have.min(want).min(mix.len());
        if n > 0 && n < want {
            self.underruns.fetch_add(1, Ordering::Relaxed);
        }
        let mask = N - 1;
        // SAFETY: Consumer exclusively reads slots in `[head, head + n)`.
        let buf = unsafe { &*self.buf.get() };
        for i in 0..n {
            let [l, r] = buf[head.wrapping_add(i) & mask];
            mix[i][0] += ((l as i64 * gain) >> 16) as i32;
            mix[i][1] += ((r as i64 * gain) >> 16) as i32;
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }
}

/// Integer square root (`floor(sqrt(v))`), `no_std`-friendly for RMS metering.
#[inline]
pub fn isqrt_u64(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + v / x) / 2;
    }
    x
}

/// Lock-free per-stream peak and RMS level meter with exponential decay.
///
/// Audio mixing writes updated levels each period; SilkBar's audio popover reads
/// `peak()` and `rms()` without locks or allocations.
pub struct StreamMeter {
    peak: AtomicU16,
    rms: AtomicU16,
}

impl StreamMeter {
    pub const fn new() -> Self {
        Self {
            peak: AtomicU16::new(0),
            rms: AtomicU16::new(0),
        }
    }

    #[inline]
    pub fn peak(&self) -> u16 {
        self.peak.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn rms(&self) -> u16 {
        self.rms.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn reset(&self) {
        self.peak.store(0, Ordering::Relaxed);
        self.rms.store(0, Ordering::Relaxed);
    }

    /// Update peak and RMS meters with a new period measurement, applying smooth
    /// exponential decay when the new level is lower than the held level.
    #[inline]
    pub fn observe_period(&self, period_peak: u16, period_rms: u16) {
        let prev_peak = self.peak.load(Ordering::Relaxed) as u32;
        let decayed_peak = ((prev_peak * METER_DECAY_NUM) / METER_DECAY_DEN) as u16;
        let next_peak = period_peak.min(32_767).max(decayed_peak);
        self.peak.store(next_peak, Ordering::Relaxed);

        let prev_rms = self.rms.load(Ordering::Relaxed) as u32;
        let decayed_rms = ((prev_rms * METER_DECAY_NUM) / METER_DECAY_DEN) as u16;
        let next_rms = period_rms.min(32_767).max(decayed_rms);
        self.rms.store(next_rms, Ordering::Relaxed);
    }

    /// Convenience helper: compute period peak & RMS from stereo `i32` samples
    /// and update the meter atomically.
    pub fn observe_stereo_i32(&self, samples: &[[i32; 2]]) {
        if samples.is_empty() {
            self.observe_period(0, 0);
            return;
        }
        let mut peak: u32 = 0;
        let mut sum_sq: u64 = 0;
        for &[l, r] in samples {
            let al = l.unsigned_abs().min(32_767);
            let ar = r.unsigned_abs().min(32_767);
            peak = peak.max(al).max(ar);
            sum_sq = sum_sq.saturating_add((al as u64) * (al as u64) + (ar as u64) * (ar as u64));
        }
        let mean_sq = sum_sq / (samples.len() as u64 * 2);
        let rms = isqrt_u64(mean_sq).min(32_767) as u16;
        self.observe_period(peak as u16, rms);
    }
}

/// Per-stream Q15 gain (`0..=32768`) with 64-sample linear ramp (no zipper noise),
/// per-stream mute, and lock-free peak/RMS level metering.
pub struct StreamMixerChannel {
    target_gain_q15: AtomicU16,
    muted: AtomicBool,
    current_gain_q15: u32,
    ramp_start_q15: u32,
    ramp_target_q15: u32,
    ramp_pos: usize,
    meter: StreamMeter,
}

impl StreamMixerChannel {
    pub const fn new() -> Self {
        Self {
            target_gain_q15: AtomicU16::new(Q15_UNITY),
            muted: AtomicBool::new(false),
            current_gain_q15: Q15_UNITY as u32,
            ramp_start_q15: Q15_UNITY as u32,
            ramp_target_q15: Q15_UNITY as u32,
            ramp_pos: GAIN_RAMP_SAMPLES,
            meter: StreamMeter::new(),
        }
    }

    /// Set target per-stream Q15 gain (`0..=32768`). Clamped to `Q15_UNITY`.
    #[inline]
    pub fn set_gain_q15(&self, gain_q15: u16) {
        self.target_gain_q15
            .store(gain_q15.min(Q15_UNITY), Ordering::Relaxed);
    }

    /// Set target per-stream volume from a 0..=100 percentage.
    #[inline]
    pub fn set_volume_percent(&self, percent: u8) {
        let p = percent.min(100) as u32;
        let q15 = ((p * Q15_UNITY as u32 + 50) / 100).min(Q15_UNITY as u32) as u16;
        self.set_gain_q15(q15);
    }

    #[inline]
    pub fn gain_q15(&self) -> u16 {
        self.target_gain_q15.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn meter(&self) -> &StreamMeter {
        &self.meter
    }

    #[inline]
    pub fn peak(&self) -> u16 {
        self.meter.peak()
    }

    #[inline]
    pub fn rms(&self) -> u16 {
        self.meter.rms()
    }

    /// Effective Q15 target gain accounting for mute (`0` when muted).
    #[inline]
    pub fn effective_target_q15(&self) -> u16 {
        if self.muted.load(Ordering::Relaxed) {
            0
        } else {
            self.target_gain_q15.load(Ordering::Relaxed).min(Q15_UNITY)
        }
    }

    /// Current smoothed Q15 gain value (audio-thread state).
    #[inline]
    pub fn current_gain_q15(&self) -> u16 {
        self.current_gain_q15 as u16
    }

    /// Advance the 64-sample linear gain ramp by one sample and return the
    /// smoothed Q15 gain (`0..=32768`).
    #[inline]
    pub fn next_gain_q15(&mut self) -> u32 {
        let target = self.effective_target_q15() as u32;
        if target != self.ramp_target_q15 {
            self.ramp_start_q15 = self.current_gain_q15;
            self.ramp_target_q15 = target;
            self.ramp_pos = 0;
        }
        if self.ramp_pos < GAIN_RAMP_SAMPLES {
            self.ramp_pos += 1;
            let start = self.ramp_start_q15 as i64;
            let end = self.ramp_target_q15 as i64;
            let num = (end - start) * self.ramp_pos as i64;
            self.current_gain_q15 = (start + num / GAIN_RAMP_SAMPLES as i64) as u32;
        } else {
            self.current_gain_q15 = target;
        }
        self.current_gain_q15
    }

    /// Mix `src` stereo S16 frames into `mix`, applying per-sample ramped Q15
    /// gain and `master_q16` (1/65536), while updating the lock-free peak/RMS meter.
    /// Returns `(frames_mixed, last_mixed_sample)`.
    pub fn mix_s16_into(
        &mut self,
        src: &[[i16; 2]],
        mix: &mut [[i32; 2]],
        master_q16: i64,
    ) -> (usize, [i32; 2]) {
        let n = src.len().min(mix.len());
        let mut peak: u32 = 0;
        let mut sum_sq: u64 = 0;
        let mut last = [0i32; 2];
        for i in 0..n {
            let g15 = self.next_gain_q15() as i64;
            let [l, r] = src[i];
            let sl = (((l as i64 * g15) >> 15) * master_q16 >> 16) as i32;
            let sr = (((r as i64 * g15) >> 15) * master_q16 >> 16) as i32;
            mix[i][0] += sl;
            mix[i][1] += sr;
            last = [sl, sr];
            let al = sl.unsigned_abs().min(32_767);
            let ar = sr.unsigned_abs().min(32_767);
            peak = peak.max(al).max(ar);
            sum_sq = sum_sq.saturating_add((al as u64) * (al as u64) + (ar as u64) * (ar as u64));
        }
        if n > 0 {
            let rms = isqrt_u64(sum_sq / (n as u64 * 2)).min(32_767) as u16;
            self.meter.observe_period(peak as u16, rms);
        } else {
            self.meter.observe_period(0, 0);
        }
        (n, last)
    }

    /// Reset ramp and meter state when a stream closes or retires.
    pub fn reset_stream_state(&mut self) {
        let target = self.effective_target_q15() as u32;
        self.current_gain_q15 = target;
        self.ramp_start_q15 = target;
        self.ramp_target_q15 = target;
        self.ramp_pos = GAIN_RAMP_SAMPLES;
        self.meter.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_is_bit_exact_below_knee_and_monotonic_above() {
        for s in [-28_672, -12_345, -1, 0, 1, 12_345, 28_672] {
            assert_eq!(soft_limit(s), s as i16);
        }
        let mut prev = soft_limit(LIMITER_KNEE);
        for s in [28_673, 30_000, 32_767, 45_000, 65_534, 120_000, i32::MAX] {
            let cur = soft_limit(s);
            assert!(cur >= prev, "non-monotonic at {s}: {cur} < {prev}");
            assert!(cur <= i16::MAX);
            prev = cur;
        }
        // Multi-stream 2x full-scale peak compresses smoothly instead of wrapping.
        assert!(soft_limit(65_534) > 31_000);
        assert!(soft_limit(-65_536) < -31_000);
    }

    #[test]
    fn fade_out_underrun_eliminates_step_discontinuity() {
        let mut mix = [[0i32; 2]; 128];
        let tail = fade_out_underrun(&mut mix, 10, [16_000, -16_000], DECLICK_FRAMES);
        assert_eq!(tail, [0, 0]);
        // First faded sample is just under 16_000, last faded sample reaches 0.
        assert!(mix[10][0] > 15_000 && mix[10][0] < 16_000);
        assert!(mix[10][1] < -15_000 && mix[10][1] > -16_000);
        assert_eq!(mix[10 + DECLICK_FRAMES - 1], [0, 0]);
        // Adjacent sample delta stays bounded (no harsh step jump).
        for w in mix[10..10 + DECLICK_FRAMES].windows(2) {
            assert!((w[0][0] - w[1][0]).abs() <= 300);
        }
    }

    #[test]
    fn pcm_ring_lock_free_wrap_and_overrun_underrun_counters() {
        let mut ring = PcmRing::<8>::new();
        assert!(ring.is_empty());
        assert_eq!(ring.room(), 8);

        let frames = [[1000i16, -1000]; 6];
        assert_eq!(ring.push(&frames), 6);
        assert_eq!(ring.len(), 6);
        assert_eq!(ring.room(), 2);

        // Push 5 more when only 2 fit -> 2 written, 3 overruns recorded.
        assert_eq!(ring.push(&[[2000i16, -2000]; 5]), 2);
        assert_eq!(ring.len(), 8);
        assert_eq!(ring.overruns(), 3);

        // Consume 4 frames at unity gain (65536).
        let mut mix = [[0i32; 2]; 6];
        assert_eq!(ring.mix_into(&mut mix, 4, 65_536), 4);
        assert_eq!(mix[0], [1000, -1000]);
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.underruns(), 0);

        // Wrap-around push of 4 more frames, then consume 8 -> full wrap verified.
        assert_eq!(ring.push(&[[3000i16, -3000]; 4]), 4);
        let mut mix2 = [[0i32; 2]; 10];
        assert_eq!(ring.mix_into(&mut mix2, 10, 65_536), 8);
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.underruns(), 1);
        assert_eq!(mix2[0], [1000, -1000]);
        assert_eq!(mix2[2], [2000, -2000]);
        assert_eq!(mix2[4], [3000, -3000]);
    }

    #[test]
    fn pack_limited_s16le_packs_stereo_little_endian() {
        let mix = [[1000, -1000], [65_534, -65_536]];
        let mut out = [0u8; 8];
        pack_limited_s16le(&mix, &mut out);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 1000);
        assert_eq!(i16::from_le_bytes([out[2], out[3]]), -1000);
        assert_eq!(i16::from_le_bytes([out[4], out[5]]), soft_limit(65_534));
        assert_eq!(i16::from_le_bytes([out[6], out[7]]), soft_limit(-65_536));
    }

    #[test]
    fn stream_gain_ramps_smoothly_over_64_samples_without_zipper_noise() {
        let mut ch = StreamMixerChannel::new();
        assert_eq!(ch.current_gain_q15(), Q15_UNITY);

        // Drop target gain from unity (32768) to 0 (silence).
        ch.set_gain_q15(0);
        let mut prev = Q15_UNITY as i32;
        for step in 1..=GAIN_RAMP_SAMPLES {
            let g = ch.next_gain_q15() as i32;
            let delta = prev - g;
            // Exact step per sample is 32768 / 64 = 512 (no abrupt jump).
            assert_eq!(delta, 512, "unexpected jump at step {step}: {prev} -> {g}");
            prev = g;
        }
        assert_eq!(ch.current_gain_q15(), 0);
        // Subsequent samples hold at 0.
        assert_eq!(ch.next_gain_q15(), 0);

        // Ramp back up to 50% (16384).
        ch.set_volume_percent(50);
        assert_eq!(ch.gain_q15(), 16_384);
        let mut prev = 0i32;
        for _ in 0..GAIN_RAMP_SAMPLES {
            let g = ch.next_gain_q15() as i32;
            assert!(g >= prev && g - prev <= 256);
            prev = g;
        }
        assert_eq!(ch.current_gain_q15(), 16_384);
    }

    #[test]
    fn stream_mute_ramps_to_zero_and_restores_previous_gain_on_unmute() {
        let mut ch = StreamMixerChannel::new();
        ch.set_gain_q15(24_576); // 0.75
        for _ in 0..GAIN_RAMP_SAMPLES {
            ch.next_gain_q15();
        }
        assert_eq!(ch.current_gain_q15(), 24_576);

        // Muting ramps smoothly to 0 while preserving stored target gain.
        ch.set_muted(true);
        assert!(ch.is_muted());
        assert_eq!(ch.gain_q15(), 24_576);
        assert_eq!(ch.effective_target_q15(), 0);

        let src = [[20_000i16, -20_000]; 96];
        let mut mix = [[0i32; 2]; 96];
        let (n, last) = ch.mix_s16_into(&src, &mut mix, 65_536);
        assert_eq!(n, 96);
        // First sample is near 0.75 * 20000, sample 63..95 are silent.
        assert!(mix[0][0] > 14_000);
        assert_eq!(mix[63], [0, 0]);
        assert_eq!(last, [0, 0]);

        // Unmuting restores smoothly back to 24_576.
        ch.set_muted(false);
        for _ in 0..GAIN_RAMP_SAMPLES {
            ch.next_gain_q15();
        }
        assert_eq!(ch.current_gain_q15(), 24_576);
    }

    #[test]
    fn stream_meter_tracks_peak_rms_and_decays_exponentially() {
        let mut ch = StreamMixerChannel::new();
        // Constant DC-like square wave at ±10000 -> peak == 10000, rms == 10000.
        let src = [[10_000i16, -10_000]; 64];
        let mut mix = [[0i32; 2]; 64];
        ch.mix_s16_into(&src, &mut mix, 65_536);
        assert_eq!(ch.peak(), 10_000);
        assert_eq!(ch.rms(), 10_000);

        // Feed silence periods -> peak & rms decay smoothly by 224/256 per period.
        let silence = [[0i16; 2]; 64];
        let mut prev_peak = ch.peak();
        let mut prev_rms = ch.rms();
        for _ in 0..10 {
            let mut m = [[0i32; 2]; 64];
            ch.mix_s16_into(&silence, &mut m, 65_536);
            assert!(ch.peak() < prev_peak);
            assert!(ch.rms() < prev_rms);
            prev_peak = ch.peak();
            prev_rms = ch.rms();
        }
        assert!(ch.peak() > 0 && ch.peak() < 3_500);
    }
}
