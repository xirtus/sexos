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
use core::sync::atomic::{AtomicUsize, Ordering};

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

// SAFETY: Single-producer (push) and single-consumer (pop/mix) synchronize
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
    pub fn push(&self, frames: &[[i16; 2]]) -> usize {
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
    pub fn mix_into(&self, mix: &mut [[i32; 2]], want: usize, gain: i64) -> usize {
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
        let ring = PcmRing::<8>::new();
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
}
