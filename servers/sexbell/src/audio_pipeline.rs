// SPDX-License-Identifier: GPL-3.0-only
//! Unified zero-copy, zero-heap, zero-float audio pipeline for SexBell.
//!
//! Wires together:
//! - Multi-stream lock-free zero-copy SPSC PCM ingress ring slots
//!   ([`ZcAudioStream`]) with 64-byte cache-line-aligned `head`/`tail` indices,
//!   per-stream smoothed Q15 gain/mute, and stream priority
//!   (`Voice` / `Notification` / `Media`).
//! - Automatic click-free sidechain ducking when `Voice` or `Notification`
//!   streams are active (smoothly attenuates `Media` streams without ducking
//!   the triggering voice/notification signal).
//! - Master bus DSP chain:
//!   `Mix -> optional Q15 FirConvolver -> 2-band MasterBusCompressor ->`
//!   `OutputSinkState (failover router + volume/fade) -> soft-clip ceiling limiter`.
//! - Real-time underrun/overrun and peak/RMS meter telemetry
//!   ([`AudioPipelineStats`]).
//!
//! Compiles both inside `servers/sexbell` (`#![no_std]`) and standalone on the
//! host via `rustc --edition=2021 --test`.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU16, AtomicU8, AtomicUsize, Ordering};

#[cfg(not(test))]
use crate::{compressor_bus, convolver, audio_dsp as dsp, routing};

#[cfg(test)]
#[allow(dead_code)]
#[path = "convolver.rs"]
mod convolver;

#[cfg(test)]
#[allow(dead_code)]
#[path = "compressor_bus.rs"]
mod compressor_bus;

#[cfg(test)]
#[allow(dead_code)]
#[path = "audio_dsp.rs"]
mod dsp;

#[cfg(test)]
#[allow(dead_code)]
#[path = "routing.rs"]
mod routing;

#[path = "webrtc_voice_bridge.rs"]
pub mod webrtc_voice_bridge;

#[path = "hotswap_state.rs"]
pub mod hotswap_state;

#[allow(unused_imports)]
pub use compressor_bus::{
    BandCompressorConfig, CrossoverMode, DetectorMode, MasterBusCompressor, MasterBusConfig,
    SidechainConfig,
};
#[allow(unused_imports)]
pub use convolver::{FirConvolver, IrNormalization};
#[allow(unused_imports)]
pub use routing::{AudioOutput, AudioRouter, RouteChange, RouteError, ROUTE_FADE_FRAMES};

/// Unity gain in Q15 fixed-point (`1 << 15 = 32768`).
pub const Q15_ONE: i32 = 32_768;
/// Fractional bit shift for Q15 arithmetic.
pub const Q15_SHIFT: u32 = 15;
/// Half-LSB rounding bias for Q15 arithmetic.
const Q15_HALF: i64 = (Q15_ONE as i64) / 2;

/// Default maximum number of concurrent zero-copy audio stream slots.
pub const DEFAULT_MAX_STREAMS: usize = 8;
/// Default power-of-two capacity (in stereo frames) per SPSC ingress ring.
pub const DEFAULT_RING_FRAMES: usize = 1024;
/// Default maximum FIR impulse response length (in taps).
pub const DEFAULT_IR_TAPS: usize = 128;
/// Default internal DSP processing block size (64 frames ≈ 1.33 ms at 48 kHz).
pub const DEFAULT_BLOCK_FRAMES: usize = 64;

/// Number of samples over which per-stream gain/mute changes ramp linearly.
pub const STREAM_GAIN_RAMP_SAMPLES: i32 = 64;

/// Safe pre-limiter `i32` mix headroom clamp (8x full-scale S16).
const MIX_CLAMP_LIMIT: i64 = 262_144;

/// Cache-line-aligned (64-byte) atomic index to eliminate false sharing
/// between SPSC producer (`tail`) and consumer (`head`).
#[repr(align(64))]
struct CacheAlignedAtomicUsize {
    value: AtomicUsize,
}

impl CacheAlignedAtomicUsize {
    const fn new(v: usize) -> Self {
        Self {
            value: AtomicUsize::new(v),
        }
    }

    #[inline]
    fn load(&self, order: Ordering) -> usize {
        self.value.load(order)
    }

    #[inline]
    fn store(&self, v: usize, order: Ordering) {
        self.value.store(v, order);
    }
}

/// Priority class of an ingress audio stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamPriority {
    /// Background music, video, or game audio (subject to sidechain ducking).
    Media = 0,
    /// System chimes and alerts (triggers automatic ducking of `Media`).
    Notification = 1,
    /// Voice calls, TTS, and assistant speech (triggers automatic ducking of `Media`).
    Voice = 2,
}

impl StreamPriority {
    /// Decode from raw `u8` (defaults to `Media` on unknown values).
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Notification,
            2 => Self::Voice,
            _ => Self::Media,
        }
    }

    /// Returns `true` if activity on this stream automatically triggers
    /// sidechain ducking of `Media` streams.
    #[inline]
    pub const fn triggers_ducking(self) -> bool {
        matches!(self, Self::Notification | Self::Voice)
    }
}

/// Lock-free zero-copy SPSC stereo S16 PCM ingress ring slot with 64-byte
/// aligned `head` and `tail` indices, per-stream Q15 gain/mute, and priority.
///
/// `N` MUST be a power of two `>= 2`.
#[repr(C)]
pub struct ZcAudioStream<const N: usize = DEFAULT_RING_FRAMES> {
    head: CacheAlignedAtomicUsize,
    tail: CacheAlignedAtomicUsize,
    overruns: AtomicUsize,
    underruns: AtomicUsize,
    active: AtomicBool,
    muted: AtomicBool,
    priority: AtomicU8,
    target_gain_q15: AtomicU16,
    // Consumer-only state (only mutated during mixer consumption):
    current_gain_q15: i32,
    last_sample: [i32; 2],
    buf: UnsafeCell<[[i16; 2]; N]>,
}

// SAFETY: every method that touches `buf` (`write_zero_copy`, `push_frames`,
// `consume_mix_into`, `reset`) takes `&mut self`, so no two of them can run at
// once and the slices they build never overlap. Through `&self` only the
// atomics (counters, flags, gain) are reachable.
unsafe impl<const N: usize> Sync for ZcAudioStream<N> {}

impl<const N: usize> ZcAudioStream<N> {
    /// Create a new inactive stream slot with unity gain and `Media` priority.
    pub const fn new() -> Self {
        assert!(
            N >= 2 && (N & (N - 1)) == 0,
            "ZcAudioStream ring capacity N must be a power of two >= 2"
        );
        Self {
            head: CacheAlignedAtomicUsize::new(0),
            tail: CacheAlignedAtomicUsize::new(0),
            overruns: AtomicUsize::new(0),
            underruns: AtomicUsize::new(0),
            active: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            priority: AtomicU8::new(StreamPriority::Media as u8),
            target_gain_q15: AtomicU16::new(Q15_ONE as u16),
            current_gain_q15: Q15_ONE,
            last_sample: [0, 0],
            buf: UnsafeCell::new([[0; 2]; N]),
        }
    }

    /// Ring capacity in stereo frames.
    #[inline]
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Number of buffered stereo frames currently available to consume.
    #[inline]
    pub fn len(&self) -> usize {
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Acquire);
        tail.wrapping_sub(head)
    }

    /// Returns `true` if the ring has no buffered frames.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Number of free stereo frame slots available for the producer.
    #[inline]
    pub fn room(&self) -> usize {
        N.saturating_sub(self.len())
    }

    /// Cumulative producer-side dropped frames due to ring full.
    #[inline]
    pub fn overruns(&self) -> usize {
        self.overruns.load(Ordering::Relaxed)
    }

    /// Cumulative consumer-side mid-period underrun events.
    #[inline]
    pub fn underruns(&self) -> usize {
        self.underruns.load(Ordering::Relaxed)
    }

    /// Whether this stream slot is open/active.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Open or close this stream slot.
    #[inline]
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    /// Return this stream's priority class.
    #[inline]
    pub fn priority(&self) -> StreamPriority {
        StreamPriority::from_u8(self.priority.load(Ordering::Relaxed))
    }

    /// Set this stream's priority class (`Voice` / `Notification` / `Media`).
    #[inline]
    pub fn set_priority(&self, priority: StreamPriority) {
        self.priority.store(priority as u8, Ordering::Release);
    }

    /// Return configured target gain in Q15 (`0..=32768`).
    #[inline]
    pub fn gain_q15(&self) -> u16 {
        self.target_gain_q15.load(Ordering::Relaxed)
    }

    /// Set target gain in Q15 (`0..=32768`, clamped to unity).
    /// Ramps smoothly without clicks during mixing.
    #[inline]
    pub fn set_gain_q15(&self, gain_q15: u16) {
        self.target_gain_q15
            .store(gain_q15.min(Q15_ONE as u16), Ordering::Release);
    }

    /// Return whether this stream is muted.
    #[inline]
    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    /// Mute or unmute this stream (smoothly ramps gain to/from 0).
    #[inline]
    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Release);
    }

    /// Reset ring indices, counters, and smoothing state (consumer-side only,
    /// when stream is idle/reopened).
    pub fn reset(&mut self) {
        self.head.store(0, Ordering::Release);
        self.tail.store(0, Ordering::Release);
        self.overruns.store(0, Ordering::Relaxed);
        self.underruns.store(0, Ordering::Relaxed);
        self.current_gain_q15 = if self.is_muted() {
            0
        } else {
            self.gain_q15() as i32
        };
        self.last_sample = [0, 0];
    }

    /// Producer side: zero-copy direct write into the two contiguous free
    /// segments `(first, second)` of the ring buffer.
    ///
    /// The closure receives mutable slices directly aliasing the free ring
    /// slots and returns the number of frames written (`<= first.len() + second.len()`).
    /// Returns the committed frame count.
    pub fn write_zero_copy<F>(&mut self, f: F) -> usize
    where
        F: FnOnce(&mut [[i16; 2]], &mut [[i16; 2]]) -> usize,
    {
        let head = self.head.load(Ordering::Acquire);
        let tail = self.tail.load(Ordering::Relaxed);
        let avail = N.saturating_sub(tail.wrapping_sub(head));
        if avail == 0 {
            return 0;
        }
        let mask = N - 1;
        let start = tail & mask;
        let first_len = avail.min(N - start);
        let second_len = avail - first_len;

        // SAFETY: Producer exclusively owns `[tail, tail + avail)` in `buf`,
        // which splits into two disjoint ranges `[start..start+first_len]` and
        // `[0..second_len]`.
        let buf_ptr = self.buf.get() as *mut [i16; 2];
        let written = unsafe {
            let first = core::slice::from_raw_parts_mut(buf_ptr.add(start), first_len);
            let second = core::slice::from_raw_parts_mut(buf_ptr, second_len);
            f(first, second).min(avail)
        };
        self.tail
            .store(tail.wrapping_add(written), Ordering::Release);
        written
    }

    /// Producer side: push stereo frames into the ring without blocking or
    /// allocating, copying directly into the two contiguous ring segments.
    ///
    /// Returns the number of frames written; increments `overruns` by any
    /// frames that could not fit.
    pub fn push_frames(&mut self, frames: &[[i16; 2]]) -> usize {
        if frames.is_empty() {
            return 0;
        }
        let written = self.write_zero_copy(|first, second| {
            let n1 = frames.len().min(first.len());
            first[..n1].copy_from_slice(&frames[..n1]);
            let rem = frames.len() - n1;
            let n2 = rem.min(second.len());
            if n2 > 0 {
                second[..n2].copy_from_slice(&frames[n1..n1 + n2]);
            }
            n1 + n2
        });
        if written < frames.len() {
            self.overruns
                .fetch_add(frames.len() - written, Ordering::Relaxed);
        }
        written
    }

    /// Consumer side: read up to `out.len()` frames directly from the ring
    /// (zero intermediate copy), apply smoothly ramped Q15 per-stream gain/mute,
    /// and accumulate into `out`.
    ///
    /// Returns the number of frames consumed from the ring. If the ring had
    /// fewer than `out.len()` frames (partial read), records an underrun and
    /// applies a short linear de-click fade-out from `last_sample`.
    fn consume_mix_into(&mut self, out: &mut [[i32; 2]]) -> usize {
        let want = out.len();
        if want == 0 {
            return 0;
        }
        let tail = self.tail.load(Ordering::Acquire);
        let head = self.head.load(Ordering::Relaxed);
        let have = tail.wrapping_sub(head);
        let take = have.min(want);

        let target_gain = if self.muted.load(Ordering::Relaxed) {
            0
        } else {
            self.target_gain_q15.load(Ordering::Relaxed) as i32
        };
        let ramp_step = (Q15_ONE / STREAM_GAIN_RAMP_SAMPLES).max(1);

        if take > 0 {
            let mask = N - 1;
            let start = head & mask;
            let first_len = take.min(N - start);
            let second_len = take - first_len;

            // SAFETY: Consumer exclusively reads `[head, head + take)` in `buf`.
            let buf_ptr = self.buf.get() as *const [i16; 2];
            unsafe {
                let first = core::slice::from_raw_parts(buf_ptr.add(start), first_len);
                let second = core::slice::from_raw_parts(buf_ptr, second_len);
                let mut idx = 0usize;
                for &[l, r] in first {
                    let g = step_toward(self.current_gain_q15, target_gain, ramp_step);
                    self.current_gain_q15 = g;
                    let sl = scale_q15(l as i32, g);
                    let sr = scale_q15(r as i32, g);
                    out[idx][0] = clamp_mix_i32(out[idx][0] as i64 + sl as i64);
                    out[idx][1] = clamp_mix_i32(out[idx][1] as i64 + sr as i64);
                    self.last_sample = [sl, sr];
                    idx += 1;
                }
                for &[l, r] in second {
                    let g = step_toward(self.current_gain_q15, target_gain, ramp_step);
                    self.current_gain_q15 = g;
                    let sl = scale_q15(l as i32, g);
                    let sr = scale_q15(r as i32, g);
                    out[idx][0] = clamp_mix_i32(out[idx][0] as i64 + sl as i64);
                    out[idx][1] = clamp_mix_i32(out[idx][1] as i64 + sr as i64);
                    self.last_sample = [sl, sr];
                    idx += 1;
                }
            }
            self.head
                .store(head.wrapping_add(take), Ordering::Release);
        }

        // Mid-period underrun: stream ran dry before completing the block.
        if take > 0 && take < want {
            self.underruns.fetch_add(1, Ordering::Relaxed);
            self.last_sample =
                dsp::fade_out_underrun(out, take, self.last_sample, dsp::DECLICK_FRAMES);
        } else if take == 0 && (self.last_sample[0] != 0 || self.last_sample[1] != 0) {
            // Finish any pending de-click fade tail across block boundary.
            self.last_sample =
                dsp::fade_out_underrun(out, 0, self.last_sample, dsp::DECLICK_FRAMES);
        }

        take
    }
}

/// Configuration for automatic sidechain ducking of `Media` streams when
/// `Voice` or `Notification` streams are active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuckingPolicy {
    /// Enable automatic ducking of `Media` streams.
    pub enabled: bool,
    /// Target `Media` gain in Q15 while ducked (e.g., `8192` = -12 dB).
    pub duck_gain_q15: u16,
    /// Trigger peak level on the `Voice`/`Notification` bus (linear S16 units).
    pub trigger_threshold: i32,
    /// Attack ramp duration in samples (`>= 1`, click-free linear/smooth slew).
    pub attack_samples: u16,
    /// Hold duration in samples after priority signal drops below threshold.
    pub hold_samples: u16,
    /// Release ramp duration in samples (`>= 1`, smooth recovery to unity).
    pub release_samples: u16,
}

impl DuckingPolicy {
    /// Default OS-wide ducking policy: -12 dB (`8192 / 32768`), 64-sample
    /// (~1.33 ms) click-free attack, 128-sample hold, 256-sample (~5.33 ms) release.
    pub const DEFAULT: Self = Self {
        enabled: true,
        duck_gain_q15: (Q15_ONE / 4) as u16,
        trigger_threshold: 64,
        attack_samples: 64,
        hold_samples: 128,
        release_samples: 256,
    };

    /// Sanitize parameters into safe operational bounds.
    pub const fn sanitized(self) -> Self {
        let g = if self.duck_gain_q15 > Q15_ONE as u16 {
            Q15_ONE as u16
        } else {
            self.duck_gain_q15
        };
        Self {
            enabled: self.enabled,
            duck_gain_q15: g,
            trigger_threshold: if self.trigger_threshold < 1 {
                1
            } else {
                self.trigger_threshold
            },
            attack_samples: if self.attack_samples == 0 {
                1
            } else {
                self.attack_samples
            },
            hold_samples: self.hold_samples,
            release_samples: if self.release_samples == 0 {
                1
            } else {
                self.release_samples
            },
        }
    }
}

/// Output device failover router state integrated into the SexBell pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputSinkState {
    router: AudioRouter,
    failover_count: u64,
    last_change: Option<RouteChange>,
}

impl OutputSinkState {
    /// Construct a new output sink router with no connected devices.
    pub const fn new() -> Self {
        Self {
            router: AudioRouter::new(),
            failover_count: 0,
            last_change: None,
        }
    }

    /// Construct an output sink router with `InternalSpeakers` connected by default.
    pub fn with_internal_speakers() -> Self {
        let mut s = Self::new();
        s.router.set_connected(AudioOutput::InternalSpeakers, true);
        // Initial boot connection does not count as a runtime failover switch,
        // and drains the initial fade ramp so the first block plays at unity.
        let mut dummy = [[0i32; 2]; ROUTE_FADE_FRAMES as usize];
        s.router.apply_fade_in(&mut dummy);
        s
    }

    /// Currently active output device, if any.
    #[inline]
    pub const fn active_output(&self) -> Option<AudioOutput> {
        self.router.active()
    }

    /// Remembered volume (`0..=100`) of the currently active output.
    #[inline]
    pub const fn active_volume(&self) -> u8 {
        self.router.active_volume()
    }

    /// Remembered mute state of the currently active output.
    #[inline]
    pub const fn active_muted(&self) -> bool {
        self.router.active_muted()
    }

    /// Number of runtime output route switches / failovers performed.
    #[inline]
    pub const fn failover_count(&self) -> u64 {
        self.failover_count
    }

    /// Most recent [`RouteChange`] event, if any.
    #[inline]
    pub const fn last_change(&self) -> Option<RouteChange> {
        self.last_change
    }

    /// True if a glitch-free failover fade-in ramp is currently active.
    #[inline]
    pub const fn is_fading(&self) -> bool {
        self.router.fade_frames_remaining() > 0
    }

    /// Direct read-only access to the underlying [`AudioRouter`].
    #[inline]
    pub const fn router(&self) -> &AudioRouter {
        &self.router
    }

    /// Connect or disconnect an output device, triggering automatic priority
    /// failover and glitch-free fade-in if the active route changes.
    pub fn set_device_connected(&mut self, dev: AudioOutput, connected: bool) -> RouteChange {
        let change = self.router.set_connected(dev, connected);
        if change.changed {
            self.failover_count = self.failover_count.saturating_add(1);
        }
        self.last_change = Some(change);
        change
    }

    /// Manually pin playback to a connected output device.
    pub fn pin_output(&mut self, dev: AudioOutput) -> Result<RouteChange, RouteError> {
        let change = self.router.pin_output(dev)?;
        if change.changed {
            self.failover_count = self.failover_count.saturating_add(1);
        }
        self.last_change = Some(change);
        Ok(change)
    }

    /// Clear any manual output pin and return to automatic failover priority.
    pub fn clear_pin(&mut self) -> RouteChange {
        let change = self.router.clear_pin();
        if change.changed {
            self.failover_count = self.failover_count.saturating_add(1);
        }
        self.last_change = Some(change);
        change
    }

    /// Set remembered volume (`0..=100`) for a specific output device.
    pub fn set_device_volume(&mut self, dev: AudioOutput, volume: u8) {
        self.router.set_volume(dev, volume);
    }

    /// Set remembered mute state for a specific output device.
    pub fn set_device_muted(&mut self, dev: AudioOutput, muted: bool) {
        self.router.set_muted(dev, muted);
    }

    /// Apply active device volume/mute and any pending glitch-free failover
    /// fade-in ramp to `frames` in-place.
    fn apply_sink_routing(&mut self, frames: &mut [[i32; 2]]) {
        if self.router.active().is_none() || self.router.active_muted() {
            for f in frames.iter_mut() {
                *f = [0, 0];
            }
            return;
        }
        let vol = self.router.active_volume();
        if vol < 100 {
            let gain_q15 = ((vol as i32) * Q15_ONE) / 100;
            for f in frames.iter_mut() {
                f[0] = scale_q15(f[0], gain_q15);
                f[1] = scale_q15(f[1], gain_q15);
            }
        }
        self.router.apply_fade_in(frames);
    }
}

/// Real-time telemetry snapshot for [`SexBellPipeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioPipelineStats {
    /// Total stereo frames processed by the pipeline.
    pub frames_processed: u64,
    /// Cumulative producer overruns summed across all stream slots.
    pub total_overruns: u64,
    /// Cumulative consumer underruns summed across all stream slots.
    pub total_underruns: u64,
    /// Number of currently active (open) stream slots.
    pub active_streams: u8,
    /// Left-channel output peak level (`0..=32768`) with exponential decay.
    pub peak_l: u16,
    /// Right-channel output peak level (`0..=32768`) with exponential decay.
    pub peak_r: u16,
    /// Left-channel output RMS level (`0..=32768`) with exponential decay.
    pub rms_l: u16,
    /// Right-channel output RMS level (`0..=32768`) with exponential decay.
    pub rms_r: u16,
    /// Current sidechain ducking gain applied to `Media` in Q15 (`32768` = 0 dB).
    pub duck_gain_q15: u16,
    /// True while sidechain ducking is actively attenuating `Media`.
    pub duck_active: bool,
    /// Latest low-band master bus compressor gain reduction in Q8 dB.
    pub low_gr_db_q8: i32,
    /// Latest high-band master bus compressor gain reduction in Q8 dB.
    pub high_gr_db_q8: i32,
    /// Currently active output device, if any.
    pub active_output: Option<AudioOutput>,
    /// Total runtime output failover/route switches.
    pub failover_count: u64,
    /// True while a glitch-free failover fade-in ramp is in progress.
    pub failover_fading: bool,
}

/// Unified zero-copy, zero-heap, zero-float SexBell audio pipeline.
///
/// Wires multi-stream SPSC rings -> priority-aware sidechain ducking ->
/// optional Q15 [`FirConvolver`] -> 2-band [`MasterBusCompressor`] ->
/// [`OutputSinkState`] failover router -> soft-clip ceiling limiter ->
/// real-time telemetry metering.
pub struct SexBellPipeline<
    const STREAMS: usize = DEFAULT_MAX_STREAMS,
    const RING_FRAMES: usize = DEFAULT_RING_FRAMES,
    const IR_TAPS: usize = DEFAULT_IR_TAPS,
    const BLOCK: usize = DEFAULT_BLOCK_FRAMES,
> {
    streams: [ZcAudioStream<RING_FRAMES>; STREAMS],
    duck_policy: DuckingPolicy,
    duck_gain_q15: i32,
    duck_hold_remaining: u16,
    convolver: FirConvolver<IR_TAPS, BLOCK>,
    compressor: MasterBusCompressor,
    sink: OutputSinkState,
    frames_processed: u64,
    peak_l: u16,
    peak_r: u16,
    rms_l: u16,
    rms_r: u16,
}

impl<const STREAMS: usize, const RING_FRAMES: usize, const IR_TAPS: usize, const BLOCK: usize>
    SexBellPipeline<STREAMS, RING_FRAMES, IR_TAPS, BLOCK>
{
    /// Construct a new unified pipeline with `InternalSpeakers` connected,
    /// convolver bypassed (identity IR) until loaded, and default master bus
    /// compressor + automatic `Voice`/`Notification` ducking enabled.
    pub fn new() -> Self {
        let mut convolver = FirConvolver::<IR_TAPS, BLOCK>::new();
        convolver.set_bypass_immediate(true);
        Self {
            streams: [const { ZcAudioStream::<RING_FRAMES>::new() }; STREAMS],
            duck_policy: DuckingPolicy::DEFAULT,
            duck_gain_q15: Q15_ONE,
            duck_hold_remaining: 0,
            convolver,
            compressor: MasterBusCompressor::new(),
            sink: OutputSinkState::with_internal_speakers(),
            frames_processed: 0,
            peak_l: 0,
            peak_r: 0,
            rms_l: 0,
            rms_r: 0,
        }
    }

    /// Open a stream slot with the given priority and initial Q15 gain.
    /// Returns `None` if all `STREAMS` slots are already active.
    pub fn open_stream(&mut self, priority: StreamPriority, gain_q15: u16) -> Option<usize> {
        for (idx, slot) in self.streams.iter_mut().enumerate() {
            if !slot.is_active() {
                slot.reset();
                slot.set_priority(priority);
                slot.set_gain_q15(gain_q15);
                slot.set_muted(false);
                slot.current_gain_q15 = gain_q15.min(Q15_ONE as u16) as i32;
                slot.set_active(true);
                return Some(idx);
            }
        }
        None
    }

    /// Close a stream slot by index.
    pub fn close_stream(&mut self, slot: usize) {
        if let Some(s) = self.streams.get_mut(slot) {
            s.set_active(false);
            s.reset();
        }
    }

    /// Access an ingress stream slot by index (e.g. for zero-copy producer
    /// writes or runtime gain/mute/priority updates).
    #[inline]
    pub fn stream(&self, slot: usize) -> Option<&ZcAudioStream<RING_FRAMES>> {
        self.streams.get(slot)
    }

    /// Mutable access to an ingress stream slot by index.
    #[inline]
    pub fn stream_mut(&mut self, slot: usize) -> Option<&mut ZcAudioStream<RING_FRAMES>> {
        self.streams.get_mut(slot)
    }

    /// Update automatic sidechain ducking policy.
    pub fn set_ducking_policy(&mut self, policy: DuckingPolicy) {
        self.duck_policy = policy.sanitized();
    }

    /// Read current sidechain ducking policy.
    #[inline]
    pub const fn ducking_policy(&self) -> DuckingPolicy {
        self.duck_policy
    }

    /// Access the Q15 FIR convolver (room/HRTF/speaker EQ).
    #[inline]
    pub fn convolver(&self) -> &FirConvolver<IR_TAPS, BLOCK> {
        &self.convolver
    }

    /// Mutable access to the Q15 FIR convolver.
    #[inline]
    pub fn convolver_mut(&mut self) -> &mut FirConvolver<IR_TAPS, BLOCK> {
        &mut self.convolver
    }

    /// Load a mono Q15 impulse response and enable the convolver.
    pub fn load_ir_mono_q15(&mut self, ir: &[i32], norm: IrNormalization) {
        self.convolver.load_mono_q15(ir, norm);
        self.convolver.set_bypass_immediate(false);
    }

    /// Enable or bypass the Q15 FIR convolver (click-free crossfade).
    pub fn set_convolver_enabled(&mut self, enabled: bool) {
        self.convolver.set_bypass(!enabled);
    }

    /// Access the 2-band master bus compressor.
    #[inline]
    pub fn compressor(&self) -> &MasterBusCompressor {
        &self.compressor
    }

    /// Mutable access to the 2-band master bus compressor.
    #[inline]
    pub fn compressor_mut(&mut self) -> &mut MasterBusCompressor {
        &mut self.compressor
    }

    /// Access the output device failover router state.
    #[inline]
    pub fn sink(&self) -> &OutputSinkState {
        &self.sink
    }

    /// Mutable access to the output device failover router state.
    #[inline]
    pub fn sink_mut(&mut self) -> &mut OutputSinkState {
        &mut self.sink
    }

    /// Process `out.len()` stereo output frames through the full pipeline:
    /// 1. Multi-stream zero-copy SPSC ring mix (split into `Media` and
    ///    `Voice`/`Notification` buses).
    /// 2. Automatic click-free sidechain ducking of `Media` when `Voice` or
    ///    `Notification` is active.
    /// 3. Optional Q15 `FirConvolver`.
    /// 4. 2-band `MasterBusCompressor`.
    /// 5. Output device failover router (`OutputSinkState` volume/mute/fade).
    /// 6. Soft-clip ceiling limiter (`dsp::soft_limit`) into `out`.
    /// 7. Real-time peak/RMS & overrun/underrun telemetry update.
    pub fn process_frames(&mut self, out: &mut [[i16; 2]]) {
        if out.is_empty() || BLOCK == 0 {
            return;
        }
        let mut offset = 0usize;
        while offset < out.len() {
            let chunk = (out.len() - offset).min(BLOCK);
            self.process_block(&mut out[offset..offset + chunk]);
            offset += chunk;
        }
    }

    /// Process and pack S16LE stereo bytes directly into `out_bytes`
    /// (4 bytes per stereo frame), with zero heap allocation.
    pub fn process_s16le_bytes(&mut self, out_bytes: &mut [u8]) -> usize {
        let total_frames = out_bytes.len() / 4;
        if total_frames == 0 || BLOCK == 0 {
            return 0;
        }
        let mut tmp = [[0i16; 2]; BLOCK];
        let mut done = 0usize;
        while done < total_frames {
            let chunk = (total_frames - done).min(BLOCK);
            self.process_block(&mut tmp[..chunk]);
            for i in 0..chunk {
                let ls = tmp[i][0].to_le_bytes();
                let rs = tmp[i][1].to_le_bytes();
                let at = (done + i) * 4;
                out_bytes[at] = ls[0];
                out_bytes[at + 1] = ls[1];
                out_bytes[at + 2] = rs[0];
                out_bytes[at + 3] = rs[1];
            }
            done += chunk;
        }
        done
    }

    /// Snapshot current real-time telemetry counters and peak/RMS meters.
    pub fn stats(&self) -> AudioPipelineStats {
        let mut total_overruns = 0u64;
        let mut total_underruns = 0u64;
        let mut active_streams = 0u8;
        for s in &self.streams {
            total_overruns = total_overruns.saturating_add(s.overruns() as u64);
            total_underruns = total_underruns.saturating_add(s.underruns() as u64);
            if s.is_active() {
                active_streams = active_streams.saturating_add(1);
            }
        }
        AudioPipelineStats {
            frames_processed: self.frames_processed,
            total_overruns,
            total_underruns,
            active_streams,
            peak_l: self.peak_l,
            peak_r: self.peak_r,
            rms_l: self.rms_l,
            rms_r: self.rms_r,
            duck_gain_q15: self.duck_gain_q15.clamp(0, Q15_ONE) as u16,
            duck_active: self.duck_gain_q15 < Q15_ONE,
            low_gr_db_q8: self.compressor.low_gain_reduction_db_q8(),
            high_gr_db_q8: self.compressor.high_gain_reduction_db_q8(),
            active_output: self.sink.active_output(),
            failover_count: self.sink.failover_count(),
            failover_fading: self.sink.is_fading(),
        }
    }

    fn process_block(&mut self, out: &mut [[i16; 2]]) {
        let n = out.len();
        debug_assert!(n <= BLOCK);

        let mut media_buf = [[0i32; 2]; BLOCK];
        let mut prio_buf = [[0i32; 2]; BLOCK];
        let mut master_buf = [[0i32; 2]; BLOCK];

        // 1. Mix active zero-copy SPSC streams into Media vs Voice/Notification buses.
        for stream in &mut self.streams {
            if !stream.is_active() {
                continue;
            }
            if stream.priority().triggers_ducking() {
                stream.consume_mix_into(&mut prio_buf[..n]);
            } else {
                stream.consume_mix_into(&mut media_buf[..n]);
            }
        }

        // 2. Smooth click-free sidechain ducking of Media when Voice/Notification is active.
        let policy = self.duck_policy;
        let duck_target = policy.duck_gain_q15 as i32;
        let duck_span = (Q15_ONE - duck_target).max(1);
        let attack_step = ((duck_span + (policy.attack_samples as i32) - 1)
            / (policy.attack_samples as i32))
            .max(1);
        let release_step = ((duck_span + (policy.release_samples as i32) - 1)
            / (policy.release_samples as i32))
            .max(1);

        for i in 0..n {
            let prio_peak = prio_buf[i][0]
                .unsigned_abs()
                .max(prio_buf[i][1].unsigned_abs()) as i32;

            if policy.enabled && prio_peak >= policy.trigger_threshold {
                self.duck_hold_remaining = policy.hold_samples;
                self.duck_gain_q15 = step_toward(self.duck_gain_q15, duck_target, attack_step);
            } else if policy.enabled && self.duck_hold_remaining > 0 {
                self.duck_hold_remaining -= 1;
                self.duck_gain_q15 = step_toward(self.duck_gain_q15, duck_target, attack_step);
            } else {
                self.duck_gain_q15 = step_toward(self.duck_gain_q15, Q15_ONE, release_step);
            }

            let ml = scale_q15(media_buf[i][0], self.duck_gain_q15);
            let mr = scale_q15(media_buf[i][1], self.duck_gain_q15);
            master_buf[i][0] = clamp_mix_i32(ml as i64 + prio_buf[i][0] as i64);
            master_buf[i][1] = clamp_mix_i32(mr as i64 + prio_buf[i][1] as i64);
        }

        // 3. Optional Q15 FIR Convolver (room/HRTF/speaker EQ).
        self.convolver.process_i32_stereo(&mut master_buf[..n]);

        // 4. 2-band MasterBusCompressor.
        self.compressor.process_i32_stereo(&mut master_buf[..n]);

        // 5. Output device failover router (volume, mute, glitch-free fade-in).
        self.sink.apply_sink_routing(&mut master_buf[..n]);

        // 6. Soft-clip ceiling limiter & output peak/RMS metering.
        let mut blk_peak_l = 0u32;
        let mut blk_peak_r = 0u32;
        let mut sum_sq_l = 0u64;
        let mut sum_sq_r = 0u64;

        for i in 0..n {
            let l = dsp::soft_limit(master_buf[i][0]);
            let r = dsp::soft_limit(master_buf[i][1]);
            out[i] = [l, r];

            let al = (l as i32).unsigned_abs();
            let ar = (r as i32).unsigned_abs();
            if al > blk_peak_l {
                blk_peak_l = al;
            }
            if ar > blk_peak_r {
                blk_peak_r = ar;
            }
            sum_sq_l = sum_sq_l.saturating_add((al as u64) * (al as u64));
            sum_sq_r = sum_sq_r.saturating_add((ar as u64) * (ar as u64));
        }

        let blk_rms_l = dsp::isqrt_u64(sum_sq_l / (n as u64)).min(32_768) as u16;
        let blk_rms_r = dsp::isqrt_u64(sum_sq_r / (n as u64)).min(32_768) as u16;
        let blk_peak_l_u16 = blk_peak_l.min(32_768) as u16;
        let blk_peak_r_u16 = blk_peak_r.min(32_768) as u16;

        self.peak_l = decay_meter(self.peak_l, blk_peak_l_u16);
        self.peak_r = decay_meter(self.peak_r, blk_peak_r_u16);
        self.rms_l = decay_meter(self.rms_l, blk_rms_l);
        self.rms_r = decay_meter(self.rms_r, blk_rms_r);
        self.frames_processed = self.frames_processed.saturating_add(n as u64);
    }
}

#[inline]
const fn step_toward(cur: i32, target: i32, max_step: i32) -> i32 {
    if cur < target {
        let next = cur + max_step;
        if next > target {
            target
        } else {
            next
        }
    } else if cur > target {
        let next = cur - max_step;
        if next < target {
            target
        } else {
            next
        }
    } else {
        cur
    }
}

#[inline]
const fn scale_q15(sample: i32, gain_q15: i32) -> i32 {
    let prod = (sample as i64) * (gain_q15 as i64);
    let rounded = if prod >= 0 {
        (prod + Q15_HALF) >> Q15_SHIFT
    } else {
        -((-prod + Q15_HALF) >> Q15_SHIFT)
    };
    clamp_mix_i32(rounded)
}

#[inline]
const fn clamp_mix_i32(v: i64) -> i32 {
    if v > MIX_CLAMP_LIMIT {
        MIX_CLAMP_LIMIT as i32
    } else if v < -MIX_CLAMP_LIMIT {
        -MIX_CLAMP_LIMIT as i32
    } else {
        v as i32
    }
}

#[inline]
const fn decay_meter(prev: u16, cur: u16) -> u16 {
    if cur >= prev {
        cur
    } else {
        (((prev as u32) * dsp::METER_DECAY_NUM) / dsp::METER_DECAY_DEN) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zc_stream_head_tail_are_64_byte_aligned_and_separated() {
        assert_eq!(core::mem::align_of::<CacheAlignedAtomicUsize>(), 64);
        assert!(core::mem::size_of::<CacheAlignedAtomicUsize>() >= 64);

        let stream = ZcAudioStream::<64>::new();
        let head_addr = &stream.head as *const _ as usize;
        let tail_addr = &stream.tail as *const _ as usize;
        assert_eq!(head_addr % 64, 0, "head must be 64-byte aligned");
        assert_eq!(tail_addr % 64, 0, "tail must be 64-byte aligned");
        assert!(
            tail_addr.abs_diff(head_addr) >= 64,
            "head and tail must occupy distinct 64-byte cache lines"
        );
    }

    #[test]
    fn multi_stream_zero_copy_mix_is_bit_exact_with_compressor_bypassed() {
        let mut pipe = SexBellPipeline::<4, 256, 32, 64>::new();
        // Bypass compressor so we verify exact integer summing of two zero-copy streams.
        let mut cfg = pipe.compressor().config();
        cfg.bypass = true;
        pipe.compressor_mut().set_config(cfg);

        let s0 = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();
        let s1 = pipe
            .open_stream(StreamPriority::Media, (Q15_ONE / 2) as u16)
            .unwrap();

        // Write directly into s0 via zero-copy slice closure.
        let w0 = pipe.stream_mut(s0).unwrap().write_zero_copy(|first, _second| {
            for i in 0..64 {
                first[i] = [4_000, -2_000];
            }
            64
        });
        assert_eq!(w0, 64);

        // Push into s1 at 0.5x Q15 gain.
        let src1 = [[6_000i16, 4_000i16]; 64];
        assert_eq!(pipe.stream_mut(s1).unwrap().push_frames(&src1), 64);

        let mut out = [[0i16; 2]; 64];
        pipe.process_frames(&mut out);

        // Expected: s0 (4000, -2000) + 0.5 * s1 (3000, 2000) = (7000, 0).
        for frame in &out {
            assert_eq!(*frame, [7_000, 0]);
        }

        let stats = pipe.stats();
        assert_eq!(stats.frames_processed, 64);
        assert_eq!(stats.total_overruns, 0);
        assert_eq!(stats.total_underruns, 0);
        assert_eq!(stats.active_streams, 2);
        assert_eq!(stats.peak_l, 7_000);
        assert_eq!(stats.rms_l, 7_000);
        assert_eq!(stats.peak_r, 0);
    }

    #[test]
    fn notification_sidechain_ducks_media_smoothly_and_recovers() {
        let mut pipe = SexBellPipeline::<4, 512, 32, 64>::new();
        let mut cfg = pipe.compressor().config();
        cfg.bypass = true;
        pipe.compressor_mut().set_config(cfg);

        pipe.set_ducking_policy(DuckingPolicy {
            enabled: true,
            duck_gain_q15: (Q15_ONE / 4) as u16, // -12 dB
            trigger_threshold: 64,
            attack_samples: 32,
            hold_samples: 32,
            release_samples: 64,
        });

        let media = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();
        let notif = pipe
            .open_stream(StreamPriority::Notification, Q15_ONE as u16)
            .unwrap();

        // Phase 1: Media alone -> un-ducked at 8000.
        let media_blk = [[8_000i16, 8_000i16]; 64];
        assert_eq!(pipe.stream_mut(media).unwrap().push_frames(&media_blk), 64);
        let mut out1 = [[0i16; 2]; 64];
        pipe.process_frames(&mut out1);
        assert_eq!(out1[63], [8_000, 8_000]);
        assert!(!pipe.stats().duck_active);

        // Phase 2: Notification triggers ducking (notif = 1000 on R only, media = 8000 on L only
        // so we can observe ducked L independently of notification R).
        let media_l = [[8_000i16, 0i16]; 64];
        let notif_r = [[0i16, 2_000i16]; 64];
        assert_eq!(pipe.stream_mut(media).unwrap().push_frames(&media_l), 64);
        assert_eq!(pipe.stream_mut(notif).unwrap().push_frames(&notif_r), 64);
        let mut out2 = [[0i16; 2]; 64];
        pipe.process_frames(&mut out2);

        // Verify smooth click-free monotonic ramp down on L (no sudden step jump).
        let max_step = out2
            .windows(2)
            .map(|w| (w[0][0] as i32 - w[1][0] as i32).abs())
            .max()
            .unwrap();
        assert!(
            max_step <= 400,
            "ducking attack should ramp smoothly without clicks, max_step={max_step}"
        );
        // After 32-sample attack, L should reach 8000 * 0.25 = 2000 while R stays un-ducked at 2000.
        assert_eq!(out2[63][0], 2_000);
        assert_eq!(out2[63][1], 2_000);
        assert!(pipe.stats().duck_active);
        assert_eq!(pipe.stats().duck_gain_q15, (Q15_ONE / 4) as u16);

        // Phase 3: Notification stops -> after de-click fade (~64) + 32-sample hold +
        // 64-sample release, Media recovers smoothly back to 8000.
        let mut out3 = [[0i16; 2]; 192];
        for _ in 0..3 {
            assert_eq!(pipe.stream_mut(media).unwrap().push_frames(&media_l), 64);
        }
        pipe.process_frames(&mut out3);
        assert_eq!(out3[191][0], 8_000);
        assert!(!pipe.stats().duck_active);
        assert_eq!(pipe.stats().duck_gain_q15, Q15_ONE as u16);
    }

    #[test]
    fn convolver_and_compressor_chain_saturation_safety() {
        let mut pipe = SexBellPipeline::<4, 512, 64, 64>::new();

        // Load a hot multi-tap FIR impulse (4 taps of +1.0 = +12 dB gain) without normalization
        // to stress-test saturation safety through Convolver -> MasterBusCompressor -> soft_limit.
        let hot_ir = [Q15_ONE, Q15_ONE, Q15_ONE, Q15_ONE];
        pipe.load_ir_mono_q15(&hot_ir, IrNormalization::None);

        // Enable aggressive master bus compressor with +12 dB makeup gain.
        let mut cfg = MasterBusConfig::DEFAULT;
        cfg.master_makeup_db_q8 = compressor_bus::db_q8(12);
        pipe.compressor_mut().set_config(cfg);

        // Drive two full-scale streams simultaneously.
        let s0 = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();
        let s1 = pipe.open_stream(StreamPriority::Voice, Q15_ONE as u16).unwrap();
        let hot_pos = [[30_000i16, -30_000i16]; 128];
        assert_eq!(pipe.stream_mut(s0).unwrap().push_frames(&hot_pos), 128);
        assert_eq!(pipe.stream_mut(s1).unwrap().push_frames(&hot_pos), 128);

        let mut out = [[0i16; 2]; 128];
        pipe.process_frames(&mut out);

        // Once the LR2 all-pass crossover step transient settles (frames 32..128),
        // every sample must preserve polarity (no integer wraparound!) and stay within S16 ceiling.
        for (i, &[l, r]) in out.iter().enumerate().skip(32) {
            assert!(
                l > 0 && l <= i16::MAX,
                "frame {i} L wrapped or exceeded ceiling: {l}"
            );
            assert!(
                r < 0 && r >= i16::MIN,
                "frame {i} R wrapped or exceeded ceiling: {r}"
            );
        }
        assert!(out[127][0] > 20_000, "expected strong saturated positive signal");
        assert!(out[127][1] < -20_000, "expected strong saturated negative signal");
        let stats = pipe.stats();
        assert!(
            stats.low_gr_db_q8 > 0 || stats.high_gr_db_q8 > 0,
            "expected compressor gain reduction on hot signal"
        );
    }

    #[test]
    fn output_failover_continuity_and_glitch_free_fade() {
        let mut pipe = SexBellPipeline::<2, 512, 32, 64>::new();
        let mut cfg = pipe.compressor().config();
        cfg.bypass = true;
        pipe.compressor_mut().set_config(cfg);

        // Configure per-device volumes and connect BluetoothHeadphones (highest priority).
        pipe.sink_mut()
            .set_device_volume(AudioOutput::InternalSpeakers, 50);
        pipe.sink_mut()
            .set_device_volume(AudioOutput::BluetoothHeadphones, 100);
        let c1 = pipe
            .sink_mut()
            .set_device_connected(AudioOutput::BluetoothHeadphones, true);
        assert!(c1.changed);
        assert_eq!(c1.current, Some(AudioOutput::BluetoothHeadphones));
        assert!(c1.fade_triggered);
        assert_eq!(pipe.stats().failover_count, 1);

        let s0 = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();
        let tone = [[10_000i16, 10_000i16]; 64];
        assert_eq!(pipe.stream_mut(s0).unwrap().push_frames(&tone), 64);

        // First block after BT connect fades smoothly from ~0 up to 10000 (100% volume).
        let mut out_bt = [[0i16; 2]; 64];
        pipe.process_frames(&mut out_bt);
        assert!(out_bt[0][0] < 500, "expected fade-in start near zero, got {}", out_bt[0][0]);
        assert!(out_bt[31][0] > out_bt[0][0] && out_bt[31][0] < out_bt[63][0]);
        assert_eq!(out_bt[63][0], 10_000);
        assert!(!pipe.stats().failover_fading);

        // Now unplug BluetoothHeadphones -> automatic failover to InternalSpeakers (50% volume)
        // with a fresh glitch-free fade-in ramp.
        let c2 = pipe
            .sink_mut()
            .set_device_connected(AudioOutput::BluetoothHeadphones, false);
        assert!(c2.changed);
        assert_eq!(c2.current, Some(AudioOutput::InternalSpeakers));
        assert!(c2.fade_triggered);
        assert_eq!(pipe.stats().failover_count, 2);
        assert_eq!(pipe.stats().active_output, Some(AudioOutput::InternalSpeakers));

        assert_eq!(pipe.stream_mut(s0).unwrap().push_frames(&tone), 64);
        let mut out_spk = [[0i16; 2]; 64];
        pipe.process_frames(&mut out_spk);
        assert!(out_spk[0][0] < 300, "expected fade-in start near zero on failover");
        assert!(
            (out_spk[63][0] - 5_000).abs() <= 2,
            "expected 50% speaker volume (~5000), got {}",
            out_spk[63][0]
        );
        assert_eq!(pipe.stats().total_underruns, 0);
    }

    #[test]
    fn zero_underrun_ring_wraparound_continuous_stream() {
        // Small ring (64 frames) exercised across 16 full wraparounds (1024 frames)
        // using non-power-of-two chunk sizes (37 frames push, 29 frames consume)
        // to stress every wrap boundary.
        let mut pipe = SexBellPipeline::<2, 64, 16, 64>::new();
        let mut cfg = pipe.compressor().config();
        cfg.bypass = true;
        pipe.compressor_mut().set_config(cfg);

        let s0 = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();

        let total_frames = 1024usize;
        let mut produced = 0usize;
        let mut consumed = 0usize;
        let mut out = [[0i16; 2]; 29];

        while consumed < total_frames {
            // Producer pushes up to 37 frames whenever there is room.
            let room = pipe.stream(s0).unwrap().room();
            let to_push = (total_frames - produced).min(37).min(room);
            if to_push > 0 {
                let mut src = [[0i16; 2]; 37];
                for i in 0..to_push {
                    let v = ((produced + i) as i16).wrapping_mul(7);
                    src[i] = [v, -v];
                }
                let pushed = pipe.stream_mut(s0).unwrap().push_frames(&src[..to_push]);
                assert_eq!(pushed, to_push);
                produced += pushed;
            }

            // Consumer drains up to 29 frames when available.
            let avail = pipe.stream(s0).unwrap().len();
            let to_consume = (total_frames - consumed).min(29).min(avail);
            if to_consume > 0 {
                pipe.process_frames(&mut out[..to_consume]);
                for i in 0..to_consume {
                    let expected = ((consumed + i) as i16).wrapping_mul(7);
                    assert_eq!(
                        out[i],
                        [expected, -expected],
                        "sample mismatch at frame {}",
                        consumed + i
                    );
                }
                consumed += to_consume;
            }
        }

        let stats = pipe.stats();
        assert_eq!(stats.frames_processed, total_frames as u64);
        assert_eq!(stats.total_overruns, 0);
        assert_eq!(stats.total_underruns, 0);
        assert!(pipe.stream(s0).unwrap().is_empty());
    }

    #[test]
    fn s16le_byte_packing_and_overrun_underrun_telemetry() {
        let mut pipe = SexBellPipeline::<2, 32, 16, 32>::new();
        let mut cfg = pipe.compressor().config();
        cfg.bypass = true;
        pipe.compressor_mut().set_config(cfg);

        let s0 = pipe.open_stream(StreamPriority::Media, Q15_ONE as u16).unwrap();

        // Push 40 frames into 32-frame ring -> 32 accepted, 8 overruns.
        let src = [[1_234i16, -5_678i16]; 40];
        assert_eq!(pipe.stream_mut(s0).unwrap().push_frames(&src), 32);
        assert_eq!(pipe.stats().total_overruns, 8);

        // Drain 32 frames as S16LE bytes (128 bytes).
        let mut bytes = [0u8; 128];
        assert_eq!(pipe.process_s16le_bytes(&mut bytes), 32);
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 1_234);
        assert_eq!(i16::from_le_bytes([bytes[2], bytes[3]]), -5_678);
        assert_eq!(pipe.stats().total_underruns, 0);

        // Push only 10 frames and ask for 32 -> 1 mid-period underrun with de-click fade.
        assert_eq!(pipe.stream_mut(s0).unwrap().push_frames(&src[..10]), 10);
        let mut out = [[0i16; 2]; 32];
        pipe.process_frames(&mut out);
        assert_eq!(pipe.stats().total_underruns, 1);
        assert_eq!(out[9], [1_234, -5_678]);
        // Frame 10 starts fading smoothly rather than hard-dropping to 0 immediately.
        assert!(out[10][0] > 0 && out[10][0] < 1_234);
    }
}
