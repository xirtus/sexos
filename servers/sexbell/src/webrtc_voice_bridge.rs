// SPDX-License-Identifier: GPL-3.0-only
//! Live SexBell Low-Latency Browser AudioWorklet & WebRTC Duplex Voice Bridge.
//!
//! Pure integer / Q15 fixed-point, `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`.
//!
//! Routes 48 kHz 128-sample (`2.67 ms`) Q15 audio quanta between Kaleidoscope
//! `AudioWorklet`/WebRTC tabs and `SexBell`'s master mixer with:
//! - Lock-free-style SPSC ring buffers ([`Q15DuplexRing`]) with overrun and
//!   underrun telemetry counters.
//! - Per-tab [`VoiceStreamSlot`] volume scaling (Q15), render/capture mute,
//!   and soft-clipping saturating Q15 multi-tab mixing.
//! - **Hardware Collar Mic Shutter enforcement** ([`HardwareMicShutter`]): when
//!   closed, unconditionally overwrites the microphone capture buffer with
//!   bit-exact `0` silence before it can ever leave `SexBell` (and purges any
//!   queued pre-shutter capture frames).
//! - **Acoustic Echo Cancellation (AEC) far-end reference tap**
//!   (`far_end_ref_q15`) sequence-aligned with near-end mic capture for WebRTC
//!   AEC feedback.
//!
//! Compiles both inside `servers/sexbell` (`#![no_std]` + `alloc`) and
//! standalone on the host via `rustc --edition=2021 --test -D warnings`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Nominal WebRTC / AudioWorklet voice bridge sample rate (48 kHz).
pub const SAMPLE_RATE_HZ: u32 = 48_000;

/// Web Audio `AudioWorklet` / WebRTC render quantum length in samples.
/// At 48 kHz, `128 / 48_000 s = 2.666... ms` (`2.67 ms`).
pub const WEBRTC_QUANTUM_SAMPLES: usize = 128;

/// Rounded duration of one 128-sample quantum at 48 kHz in microseconds (`2.67 ms`).
pub const QUANTUM_DURATION_US: u32 = 2_667;

/// Unity gain in Q15 fixed-point (`1 << 15 = 32_768`).
pub const Q15_ONE: i32 = 32_768;

/// Fractional bit shift for Q15 fixed-point arithmetic.
pub const Q15_SHIFT: u32 = 15;

/// Half-LSB rounding bias for Q15 arithmetic.
const Q15_HALF: i64 = (Q15_ONE as i64) / 2;

/// Soft-clipping knee (~-1.16 dBFS), matching `sexbell::dsp::LIMITER_KNEE`.
/// Samples within `[-28672, +28672]` pass through bit-exact.
pub const SOFT_CLIP_KNEE_Q15: i32 = 28_672;

/// Headroom above `SOFT_CLIP_KNEE_Q15` up to `i16::MAX` (`32767 - 28672 = 4095`).
const SOFT_CLIP_HEADROOM: i64 = 4_095;

/// Pre-limiter `i32` accumulation clamp (8x full-scale S16) preventing overflow.
const MIX_ACCUM_LIMIT: i64 = 262_144;

/// Default ring capacity in quanta per direction (8 quanta = 1024 samples ≈ 21.3 ms).
pub const DEFAULT_RING_QUANTA: usize = 8;

/// Default maximum concurrent Kaleidoscope WebRTC / AudioWorklet voice tab slots.
pub const DEFAULT_MAX_VOICE_TABS: usize = 8;

/// One 48 kHz 128-sample (`2.67 ms`) Q15 mono audio quantum.
pub type Q15Quantum = [i16; WEBRTC_QUANTUM_SAMPLES];

/// Bit-exact silent 128-sample Q15 quantum.
pub const SILENT_QUANTUM: Q15Quantum = [0i16; WEBRTC_QUANTUM_SAMPLES];

/// Scale a signed sample by a Q15 gain (`0..=32768`) with symmetric half-LSB
/// rounding and safe `i32` headroom clamping.
#[inline]
pub const fn scale_q15(sample: i32, gain_q15: i32) -> i32 {
    let prod = (sample as i64) * (gain_q15 as i64);
    let rounded = if prod >= 0 {
        (prod + Q15_HALF) >> Q15_SHIFT
    } else {
        -((-prod + Q15_HALF) >> Q15_SHIFT)
    };
    clamp_mix_i32(rounded)
}

/// Clamp an `i64` mix accumulator into safe `i32` pre-limiter headroom.
#[inline]
pub const fn clamp_mix_i32(v: i64) -> i32 {
    if v > MIX_ACCUM_LIMIT {
        MIX_ACCUM_LIMIT as i32
    } else if v < -MIX_ACCUM_LIMIT {
        -MIX_ACCUM_LIMIT as i32
    } else {
        v as i32
    }
}

/// Integer soft-clipping saturating Q15 limiter (zero float, zero wraparound).
///
/// - For `|sample| <= 28672`: bit-exact pass-through (`sample as i16`).
/// - For `|sample| > 28672`: smooth rational knee
///   `28672 + (excess * 4095) / (excess + 4095)` asymptotically saturating
///   toward `±32767` without wrap-around overflow or polarity inversion.
#[inline]
pub const fn soft_clip_q15(sample: i32) -> i16 {
    if sample >= -SOFT_CLIP_KNEE_Q15 && sample <= SOFT_CLIP_KNEE_Q15 {
        return sample as i16;
    }
    let neg = sample < 0;
    let abs = (sample as i64).unsigned_abs() as i64;
    let excess = abs - (SOFT_CLIP_KNEE_Q15 as i64);
    let compressed =
        (SOFT_CLIP_KNEE_Q15 as i64) + (excess * SOFT_CLIP_HEADROOM) / (excess + SOFT_CLIP_HEADROOM);
    let clamped = if compressed > 32_767 {
        32_767i32
    } else {
        compressed as i32
    };
    if neg {
        let neg_val = -clamped;
        if neg_val < -32_768 {
            -32_768i16
        } else {
            neg_val as i16
        }
    } else {
        clamped as i16
    }
}

/// Errors returned by [`WebRtcVoiceBridge`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceBridgeError {
    /// All voice stream slots are occupied.
    NoFreeSlot,
    /// A slot for the given `tab_id` is already open.
    TabAlreadyOpen,
    /// No open slot matches the given `tab_id`.
    TabNotFound,
    /// Hardware Collar shutter is physically locked closed and cannot be opened
    /// by software.
    HardwareShutterLocked,
}

/// Physical / Collar-enforced state of the hardware microphone shutter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutterState {
    /// Microphone audio is permitted to flow from hardware capture into `SexBell`.
    Open,
    /// Microphone shutter is closed: all capture buffers are overwritten with
    /// bit-exact `0` silence before leaving `SexBell`.
    Closed,
}

/// Hardware Collar Microphone Shutter controller & audit gate.
///
/// When closed, [`HardwareMicShutter::enforce_on_capture`] overwrites every
/// sample of the 128-sample capture buffer with exact `0` silence so no
/// microphone audio can ever leave `SexBell` toward a WebRTC/AudioWorklet tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HardwareMicShutter {
    state: ShutterState,
    collar_locked: bool,
    transitions: u64,
    zeroed_quanta: u64,
}

impl HardwareMicShutter {
    /// Create a new shutter in the given initial state (unlocked by default).
    pub const fn new(initial: ShutterState) -> Self {
        Self {
            state: initial,
            collar_locked: false,
            transitions: 0,
            zeroed_quanta: 0,
        }
    }

    /// Create a shutter initially open.
    pub const fn open() -> Self {
        Self::new(ShutterState::Open)
    }

    /// Create a shutter initially closed (privacy-first default).
    pub const fn closed() -> Self {
        Self::new(ShutterState::Closed)
    }

    /// Current shutter state.
    #[inline]
    pub const fn state(&self) -> ShutterState {
        self.state
    }

    /// Returns `true` when the microphone shutter is closed.
    #[inline]
    pub const fn is_closed(&self) -> bool {
        matches!(self.state, ShutterState::Closed)
    }

    /// Returns `true` when the Hardware Collar switch has locked the shutter closed.
    #[inline]
    pub const fn is_collar_locked(&self) -> bool {
        self.collar_locked
    }

    /// Total number of open/close state transitions observed.
    #[inline]
    pub const fn transitions(&self) -> u64 {
        self.transitions
    }

    /// Total number of capture quanta overwritten with bit-exact `0` silence.
    #[inline]
    pub const fn zeroed_quanta(&self) -> u64 {
        self.zeroed_quanta
    }

    /// Hardware Collar latch event: engaging the physical Collar shutter closes
    /// and locks the mic shutter so software cannot reopen it until released.
    pub fn set_collar_hardware_lock(&mut self, engaged: bool) {
        self.collar_locked = engaged;
        if engaged && !self.is_closed() {
            self.state = ShutterState::Closed;
            self.transitions = self.transitions.saturating_add(1);
        }
    }

    /// Software request to set shutter state.
    ///
    /// Fails with [`VoiceBridgeError::HardwareShutterLocked`] if attempting to
    /// open while the physical Collar shutter lock is engaged.
    pub fn set_state(&mut self, next: ShutterState) -> Result<(), VoiceBridgeError> {
        if matches!(next, ShutterState::Open) && self.collar_locked {
            return Err(VoiceBridgeError::HardwareShutterLocked);
        }
        if self.state != next {
            self.state = next;
            self.transitions = self.transitions.saturating_add(1);
        }
        Ok(())
    }

    /// Enforce hardware shutter policy on a 128-sample Q15 mic capture buffer.
    ///
    /// When closed, overwrites every sample with bit-exact `0i16`, increments
    /// `zeroed_quanta`, and returns `true`. When open, leaves `capture_q15`
    /// untouched and returns `false`.
    #[inline]
    pub fn enforce_on_capture(&mut self, capture_q15: &mut Q15Quantum) -> bool {
        if self.is_closed() {
            capture_q15.fill(0);
            self.zeroed_quanta = self.zeroed_quanta.saturating_add(1);
            true
        } else {
            false
        }
    }
}

/// Safe lock-free-style single-direction ring buffer for 128-sample Q15 quanta
/// with wrapping monotonic `head`/`tail` indices and overrun/underrun counters.
#[derive(Clone, Debug)]
struct Q15QuantumRing {
    buf: Vec<Q15Quantum>,
    mask: usize,
    head: usize,
    tail: usize,
    overruns: u64,
    underruns: u64,
}

impl Q15QuantumRing {
    /// Allocate a ring with power-of-two capacity (`>= 2`) in 128-sample quanta.
    fn new(capacity_quanta: usize) -> Self {
        let cap = capacity_quanta.max(2).next_power_of_two();
        Self {
            buf: vec![SILENT_QUANTUM; cap],
            mask: cap - 1,
            head: 0,
            tail: 0,
            overruns: 0,
            underruns: 0,
        }
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    fn len(&self) -> usize {
        self.tail.wrapping_sub(self.head)
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn room(&self) -> usize {
        self.capacity().saturating_sub(self.len())
    }

    #[inline]
    fn overruns(&self) -> u64 {
        self.overruns
    }

    #[inline]
    fn underruns(&self) -> u64 {
        self.underruns
    }

    /// Push one 128-sample quantum. Returns `true` if queued, or `false` on
    /// ring full (incrementing `overruns` and preserving existing queued quanta).
    fn push(&mut self, quantum: &Q15Quantum) -> bool {
        if self.room() == 0 {
            self.overruns = self.overruns.saturating_add(1);
            return false;
        }
        let idx = self.tail & self.mask;
        self.buf[idx] = *quantum;
        self.tail = self.tail.wrapping_add(1);
        true
    }

    /// Pop one 128-sample quantum.
    ///
    /// Returns `(quantum, false)` on normal read, or `(SILENT_QUANTUM, true)`
    /// on underrun (incrementing `underruns` and concealing with exact silence).
    fn pop_or_silence(&mut self) -> (Q15Quantum, bool) {
        if self.is_empty() {
            self.underruns = self.underruns.saturating_add(1);
            return (SILENT_QUANTUM, true);
        }
        let idx = self.head & self.mask;
        let q = self.buf[idx];
        self.head = self.head.wrapping_add(1);
        (q, false)
    }

    /// Zero all backing slots and reset `head`/`tail` to empty (preserving counters).
    fn purge_zero(&mut self) {
        for slot in &mut self.buf {
            slot.fill(0);
        }
        self.head = 0;
        self.tail = 0;
    }

    /// Reset indices, buffers, and overrun/underrun counters.
    fn reset(&mut self) {
        self.purge_zero();
        self.overruns = 0;
        self.underruns = 0;
    }
}

/// Telemetry counters for a [`Q15DuplexRing`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuplexRingStats {
    pub render_queued_quanta: usize,
    pub capture_queued_quanta: usize,
    pub render_overruns: u64,
    pub render_underruns: u64,
    pub capture_overruns: u64,
    pub capture_underruns: u64,
}

/// Full-duplex 48 kHz 128-sample (`2.67 ms`) Q15 ring pair connecting a
/// Kaleidoscope `AudioWorklet`/WebRTC tab with `SexBell`.
///
/// - **Render ring** (`tab -> SexBell`): browser AudioWorklet pushes outgoing
///   playback quanta; `SexBell` pops and mixes them into the master bus.
/// - **Capture ring** (`SexBell -> tab`): `SexBell` pushes shutter-enforced mic
///   capture quanta; browser WebRTC / AudioWorklet pops them for encoding/AEC.
#[derive(Clone, Debug)]
pub struct Q15DuplexRing {
    render: Q15QuantumRing,
    capture: Q15QuantumRing,
}

impl Q15DuplexRing {
    /// Create a duplex ring with `capacity_quanta` (rounded up to power of two `>= 2`)
    /// per direction.
    pub fn new(capacity_quanta: usize) -> Self {
        Self {
            render: Q15QuantumRing::new(capacity_quanta),
            capture: Q15QuantumRing::new(capacity_quanta),
        }
    }

    /// Capacity per direction in 128-sample quanta.
    #[inline]
    pub fn capacity_quanta(&self) -> usize {
        self.render.capacity()
    }

    /// Push a 128-sample Q15 render quantum from a browser tab into `SexBell`.
    /// Returns `false` and increments `render_overruns` if the ring is full.
    #[inline]
    pub fn push_render_quantum(&mut self, quantum: &Q15Quantum) -> bool {
        self.render.push(quantum)
    }

    /// Pop a 128-sample Q15 render quantum into `SexBell`'s mixer.
    /// On underrun, increments `render_underruns` and returns `(SILENT_QUANTUM, true)`.
    #[inline]
    pub fn pop_render_quantum(&mut self) -> (Q15Quantum, bool) {
        self.render.pop_or_silence()
    }

    /// Push a 128-sample Q15 mic capture quantum from `SexBell` toward a browser tab.
    /// Returns `false` and increments `capture_overruns` if the ring is full.
    #[inline]
    pub fn push_capture_quantum(&mut self, quantum: &Q15Quantum) -> bool {
        self.capture.push(quantum)
    }

    /// Pop a 128-sample Q15 mic capture quantum for a browser WebRTC/AudioWorklet tab.
    /// On underrun, increments `capture_underruns` and returns `(SILENT_QUANTUM, true)`.
    #[inline]
    pub fn pop_capture_quantum(&mut self) -> (Q15Quantum, bool) {
        self.capture.pop_or_silence()
    }

    /// Immediately zero and drain the capture ring (used when hardware mic
    /// shutter closes so no pre-shutter mic audio remains buffered).
    #[inline]
    pub fn purge_capture_zero(&mut self) {
        self.capture.purge_zero();
    }

    /// Reset both render and capture rings and clear all counters.
    pub fn reset(&mut self) {
        self.render.reset();
        self.capture.reset();
    }

    /// Snapshot current queue depths and overrun/underrun counters.
    pub fn stats(&self) -> DuplexRingStats {
        DuplexRingStats {
            render_queued_quanta: self.render.len(),
            capture_queued_quanta: self.capture.len(),
            render_overruns: self.render.overruns(),
            render_underruns: self.render.underruns(),
            capture_overruns: self.capture.overruns(),
            capture_underruns: self.capture.underruns(),
        }
    }
}

/// Time-aligned near-end capture and far-end AEC reference quantum delivered
/// to a Kaleidoscope WebRTC tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AecDuplexQuantum {
    /// Monotonic `SexBell` duplex quantum sequence index (`2.67 ms` tick).
    pub seq: u64,
    /// Shutter-enforced near-end microphone capture (`[0; 128]` when shuttered).
    pub near_end_mic_q15: Q15Quantum,
    /// Aligned far-end playback reference tapped from `SexBell`'s master mix.
    pub far_end_ref_q15: Q15Quantum,
    /// True if the Hardware Collar Mic Shutter was closed during this quantum.
    pub shutter_closed: bool,
    /// True if the tab's capture ring underran and returned concealed silence.
    pub capture_underrun: bool,
}

/// Per-tab Kaleidoscope `AudioWorklet` / WebRTC duplex voice stream slot.
#[derive(Clone, Debug)]
pub struct VoiceStreamSlot {
    tab_id: u64,
    active: bool,
    render_muted: bool,
    capture_muted: bool,
    volume_q15: u16,
    capture_gain_q15: u16,
    duplex: Q15DuplexRing,
    aec_ref_ring: Q15QuantumRing,
    aec_seq_ring: Vec<u64>,
    aec_seq_head: usize,
    aec_seq_tail: usize,
    aec_seq_mask: usize,
}

impl VoiceStreamSlot {
    /// Create an inactive voice stream slot with the given per-direction ring capacity.
    pub fn new(capacity_quanta: usize) -> Self {
        let cap = capacity_quanta.max(2).next_power_of_two();
        Self {
            tab_id: 0,
            active: false,
            render_muted: false,
            capture_muted: false,
            volume_q15: Q15_ONE as u16,
            capture_gain_q15: Q15_ONE as u16,
            duplex: Q15DuplexRing::new(cap),
            aec_ref_ring: Q15QuantumRing::new(cap),
            aec_seq_ring: vec![0u64; cap],
            aec_seq_head: 0,
            aec_seq_tail: 0,
            aec_seq_mask: cap - 1,
        }
    }

    /// Activate this slot for `tab_id` with unity render/capture gains.
    pub fn activate(&mut self, tab_id: u64) {
        self.tab_id = tab_id;
        self.active = true;
        self.render_muted = false;
        self.capture_muted = false;
        self.volume_q15 = Q15_ONE as u16;
        self.capture_gain_q15 = Q15_ONE as u16;
        self.duplex.reset();
        self.aec_ref_ring.reset();
        self.aec_seq_ring.fill(0);
        self.aec_seq_head = 0;
        self.aec_seq_tail = 0;
    }

    /// Deactivate and securely zero all audio buffers in this slot.
    pub fn deactivate(&mut self) {
        self.active = false;
        self.tab_id = 0;
        self.duplex.reset();
        self.aec_ref_ring.reset();
        self.aec_seq_ring.fill(0);
        self.aec_seq_head = 0;
        self.aec_seq_tail = 0;
    }

    #[inline]
    pub const fn tab_id(&self) -> u64 {
        self.tab_id
    }

    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    #[inline]
    pub const fn is_render_muted(&self) -> bool {
        self.render_muted
    }

    #[inline]
    pub fn set_render_muted(&mut self, muted: bool) {
        self.render_muted = muted;
    }

    #[inline]
    pub const fn is_capture_muted(&self) -> bool {
        self.capture_muted
    }

    #[inline]
    pub fn set_capture_muted(&mut self, muted: bool) {
        self.capture_muted = muted;
    }

    #[inline]
    pub const fn volume_q15(&self) -> u16 {
        self.volume_q15
    }

    /// Set per-tab render playback volume in Q15 (`0..=32768`, clamped to unity).
    #[inline]
    pub fn set_volume_q15(&mut self, gain_q15: u16) {
        self.volume_q15 = if gain_q15 > Q15_ONE as u16 {
            Q15_ONE as u16
        } else {
            gain_q15
        };
    }

    #[inline]
    pub const fn capture_gain_q15(&self) -> u16 {
        self.capture_gain_q15
    }

    /// Set per-tab capture gain in Q15 (`0..=32768`, clamped to unity).
    #[inline]
    pub fn set_capture_gain_q15(&mut self, gain_q15: u16) {
        self.capture_gain_q15 = if gain_q15 > Q15_ONE as u16 {
            Q15_ONE as u16
        } else {
            gain_q15
        };
    }

    #[inline]
    pub fn duplex(&self) -> &Q15DuplexRing {
        &self.duplex
    }

    #[inline]
    pub fn duplex_mut(&mut self) -> &mut Q15DuplexRing {
        &mut self.duplex
    }

    /// Push a shutter-gated capture quantum together with its sequence-aligned
    /// `far_end_ref_q15` AEC reference quantum.
    fn push_capture_with_aec_ref(
        &mut self,
        gated_mic: &Q15Quantum,
        far_end_ref: &Q15Quantum,
        seq: u64,
    ) -> bool {
        let mut scaled = SILENT_QUANTUM;
        if !self.capture_muted && self.capture_gain_q15 > 0 {
            let gain = self.capture_gain_q15 as i32;
            for i in 0..WEBRTC_QUANTUM_SAMPLES {
                let s = scale_q15(gated_mic[i] as i32, gain);
                scaled[i] = soft_clip_q15(s);
            }
        }
        if !self.duplex.push_capture_quantum(&scaled) {
            return false;
        }
        let _ = self.aec_ref_ring.push(far_end_ref);
        let idx = self.aec_seq_tail & self.aec_seq_mask;
        self.aec_seq_ring[idx] = seq;
        self.aec_seq_tail = self.aec_seq_tail.wrapping_add(1);
        true
    }

    /// Pop the next sequence-aligned `(near_end_mic_q15, far_end_ref_q15)` pair.
    fn pop_capture_with_aec_ref(
        &mut self,
        shutter_closed: bool,
        fallback_ref: &Q15Quantum,
        fallback_seq: u64,
    ) -> AecDuplexQuantum {
        let (mut near_end, underrun) = self.duplex.pop_capture_quantum();
        if shutter_closed {
            // Defense-in-depth: never allow any non-zero mic sample to exit
            // when the hardware shutter is closed.
            near_end.fill(0);
        }
        let (far_end, seq) = if underrun {
            (*fallback_ref, fallback_seq)
        } else {
            let (ref_q, _) = self.aec_ref_ring.pop_or_silence();
            let s = if self.aec_seq_tail != self.aec_seq_head {
                let idx = self.aec_seq_head & self.aec_seq_mask;
                let v = self.aec_seq_ring[idx];
                self.aec_seq_head = self.aec_seq_head.wrapping_add(1);
                v
            } else {
                fallback_seq
            };
            (ref_q, s)
        };
        AecDuplexQuantum {
            seq,
            near_end_mic_q15: near_end,
            far_end_ref_q15: far_end,
            shutter_closed,
            capture_underrun: underrun,
        }
    }

    /// Purge queued capture samples when the hardware shutter closes.
    fn purge_capture_zero(&mut self) {
        self.duplex.purge_capture_zero();
        self.aec_ref_ring.purge_zero();
        self.aec_seq_head = 0;
        self.aec_seq_tail = 0;
    }
}

/// Output of one `2.67 ms` (`128`-sample @ 48 kHz) full-duplex `SexBell` tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DuplexMixResult {
    /// Monotonic quantum sequence number for this tick.
    pub seq: u64,
    /// Soft-clipped Q15 master render quantum produced by active WebRTC tabs
    /// (plus any optional external `SexBell` far-end mix).
    pub master_render_q15: Q15Quantum,
    /// Exact far-end AEC reference quantum latched for WebRTC echo cancellation.
    pub far_end_ref_q15: Q15Quantum,
    /// Shutter-enforced microphone capture quantum (`[0; 128]` when shutter closed).
    pub gated_mic_q15: Q15Quantum,
    /// Number of active voice tab slots processed during this tick.
    pub active_tabs: usize,
    /// True if the Hardware Collar Mic Shutter was closed during this tick.
    pub shutter_closed: bool,
}

/// Aggregate bridge telemetry snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VoiceBridgeStats {
    pub quanta_processed: u64,
    pub active_tabs: usize,
    pub total_render_overruns: u64,
    pub total_render_underruns: u64,
    pub total_capture_overruns: u64,
    pub total_capture_underruns: u64,
    pub shutter_closed: bool,
    pub shutter_zeroed_quanta: u64,
}

/// Live `SexBell` Low-Latency Browser AudioWorklet & WebRTC Duplex Voice Bridge.
///
/// Manages multiple Kaleidoscope tab [`VoiceStreamSlot`]s, mixes their 48 kHz
/// 128-sample (`2.67 ms`) Q15 render quanta with per-tab volume & soft-clipping
/// saturation, latches `far_end_ref_q15` for WebRTC AEC, and enforces the
/// [`HardwareMicShutter`] before any microphone capture audio can leave `SexBell`.
pub struct WebRtcVoiceBridge {
    slots: Vec<VoiceStreamSlot>,
    mic_shutter: HardwareMicShutter,
    far_end_ref_q15: Q15Quantum,
    far_end_ref_seq: u64,
    quantum_seq: u64,
}

impl WebRtcVoiceBridge {
    /// Create a new voice bridge with `max_tabs` slots, `ring_quanta` depth per
    /// direction, and the given initial [`HardwareMicShutter`] state.
    pub fn new(max_tabs: usize, ring_quanta: usize, shutter_initial: ShutterState) -> Self {
        let count = max_tabs.max(1);
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(VoiceStreamSlot::new(ring_quanta));
        }
        Self {
            slots,
            mic_shutter: HardwareMicShutter::new(shutter_initial),
            far_end_ref_q15: SILENT_QUANTUM,
            far_end_ref_seq: 0,
            quantum_seq: 0,
        }
    }

    /// Create a bridge with default sizing (`8` tabs, `8`-quantum rings) and
    /// microphone shutter initially open.
    pub fn with_defaults() -> Self {
        Self::new(
            DEFAULT_MAX_VOICE_TABS,
            DEFAULT_RING_QUANTA,
            ShutterState::Open,
        )
    }

    /// Access the hardware microphone shutter state.
    #[inline]
    pub const fn mic_shutter(&self) -> &HardwareMicShutter {
        &self.mic_shutter
    }

    /// Set hardware Collar physical shutter lock. Engaging the lock closes the
    /// shutter immediately and zeroes all queued capture buffers across all tabs.
    pub fn set_collar_hardware_lock(&mut self, engaged: bool) {
        self.mic_shutter.set_collar_hardware_lock(engaged);
        if self.mic_shutter.is_closed() {
            self.purge_all_capture_rings();
        }
    }

    /// Software request to open or close the microphone shutter.
    /// Closing immediately zeroes all queued capture buffers across all tabs.
    pub fn set_shutter_state(&mut self, next: ShutterState) -> Result<(), VoiceBridgeError> {
        self.mic_shutter.set_state(next)?;
        if self.mic_shutter.is_closed() {
            self.purge_all_capture_rings();
        }
        Ok(())
    }

    /// Latest aligned far-end acoustic echo reference quantum (`far_end_ref_q15`).
    #[inline]
    pub const fn far_end_ref_q15(&self) -> &Q15Quantum {
        &self.far_end_ref_q15
    }

    /// Sequence index of the latest latched `far_end_ref_q15`.
    #[inline]
    pub const fn far_end_ref_seq(&self) -> u64 {
        self.far_end_ref_seq
    }

    /// Open a voice stream slot for a Kaleidoscope tab.
    pub fn open_tab(&mut self, tab_id: u64) -> Result<usize, VoiceBridgeError> {
        if self.slots.iter().any(|s| s.is_active() && s.tab_id() == tab_id) {
            return Err(VoiceBridgeError::TabAlreadyOpen);
        }
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if !slot.is_active() {
                slot.activate(tab_id);
                return Ok(idx);
            }
        }
        Err(VoiceBridgeError::NoFreeSlot)
    }

    /// Close and securely zero a tab's voice stream slot.
    pub fn close_tab(&mut self, tab_id: u64) -> Result<(), VoiceBridgeError> {
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        slot.deactivate();
        Ok(())
    }

    /// Look up an active slot by `tab_id`.
    pub fn slot_by_tab(&self, tab_id: u64) -> Option<&VoiceStreamSlot> {
        self.slots
            .iter()
            .find(|s| s.is_active() && s.tab_id() == tab_id)
    }

    /// Mutable lookup of an active slot by `tab_id`.
    pub fn slot_by_tab_mut(&mut self, tab_id: u64) -> Option<&mut VoiceStreamSlot> {
        self.slots
            .iter_mut()
            .find(|s| s.is_active() && s.tab_id() == tab_id)
    }

    /// Set a tab's render playback volume in Q15 (`0..=32768`).
    pub fn set_tab_volume_q15(
        &mut self,
        tab_id: u64,
        volume_q15: u16,
    ) -> Result<(), VoiceBridgeError> {
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        slot.set_volume_q15(volume_q15);
        Ok(())
    }

    /// Mute or unmute a tab's render playback contribution.
    pub fn set_tab_render_muted(
        &mut self,
        tab_id: u64,
        muted: bool,
    ) -> Result<(), VoiceBridgeError> {
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        slot.set_render_muted(muted);
        Ok(())
    }

    /// Mute or unmute a tab's software capture feed.
    pub fn set_tab_capture_muted(
        &mut self,
        tab_id: u64,
        muted: bool,
    ) -> Result<(), VoiceBridgeError> {
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        slot.set_capture_muted(muted);
        Ok(())
    }

    /// Push a 128-sample Q15 render quantum from a Kaleidoscope AudioWorklet/WebRTC tab.
    pub fn push_tab_render(
        &mut self,
        tab_id: u64,
        quantum: &Q15Quantum,
    ) -> Result<bool, VoiceBridgeError> {
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        Ok(slot.duplex_mut().push_render_quantum(quantum))
    }

    /// Pop the next sequence-aligned `(near_end_mic_q15, far_end_ref_q15)` quantum
    /// for a Kaleidoscope WebRTC tab.
    pub fn pop_tab_capture_aec(
        &mut self,
        tab_id: u64,
    ) -> Result<AecDuplexQuantum, VoiceBridgeError> {
        let shutter_closed = self.mic_shutter.is_closed();
        let fallback_ref = self.far_end_ref_q15;
        let fallback_seq = self.far_end_ref_seq;
        let slot = self
            .slot_by_tab_mut(tab_id)
            .ok_or(VoiceBridgeError::TabNotFound)?;
        Ok(slot.pop_capture_with_aec_ref(shutter_closed, &fallback_ref, fallback_seq))
    }

    /// Execute one full `2.67 ms` (`128`-sample @ 48 kHz) duplex audio quantum tick:
    ///
    /// 1. Consumes one render quantum from each active tab (concealing underruns
    ///    with exact silence), applies per-tab mute and Q15 volume scaling, sums
    ///    into an overflow-safe `i32` accumulator (plus optional `external_far_end`
    ///    from `SexBell`'s non-browser mixer), and applies [`soft_clip_q15`].
    /// 2. Latches the resulting master output as `far_end_ref_q15` for WebRTC AEC.
    /// 3. Enforces [`HardwareMicShutter`] on `raw_mic_q15` (overwriting with
    ///    bit-exact `0` silence when closed before it can ever leave `SexBell`).
    /// 4. Fans out the shutter-gated mic quantum and sequence-aligned
    ///    `far_end_ref_q15` into every active tab's capture & AEC reference rings.
    pub fn process_duplex_quantum(
        &mut self,
        raw_mic_q15: &Q15Quantum,
        external_far_end_q15: Option<&Q15Quantum>,
    ) -> DuplexMixResult {
        let seq = self.quantum_seq;
        self.quantum_seq = self.quantum_seq.saturating_add(1);

        let mut accum = [0i32; WEBRTC_QUANTUM_SAMPLES];
        let mut active_tabs = 0usize;

        for slot in &mut self.slots {
            if !slot.is_active() {
                continue;
            }
            active_tabs += 1;
            let (q, _underrun) = slot.duplex_mut().pop_render_quantum();
            if slot.is_render_muted() || slot.volume_q15() == 0 {
                continue;
            }
            let gain = slot.volume_q15() as i32;
            for i in 0..WEBRTC_QUANTUM_SAMPLES {
                let scaled = scale_q15(q[i] as i32, gain);
                accum[i] = clamp_mix_i32((accum[i] as i64) + (scaled as i64));
            }
        }

        if let Some(ext) = external_far_end_q15 {
            for i in 0..WEBRTC_QUANTUM_SAMPLES {
                accum[i] = clamp_mix_i32((accum[i] as i64) + (ext[i] as i64));
            }
        }

        let mut master_render_q15 = SILENT_QUANTUM;
        for i in 0..WEBRTC_QUANTUM_SAMPLES {
            master_render_q15[i] = soft_clip_q15(accum[i]);
        }

        // Latch far-end acoustic echo reference tap for WebRTC AEC.
        self.far_end_ref_q15 = master_render_q15;
        self.far_end_ref_seq = seq;

        // Enforce Hardware Collar Mic Shutter BEFORE capture can leave SexBell.
        let mut gated_mic_q15 = *raw_mic_q15;
        let shutter_closed = self.mic_shutter.enforce_on_capture(&mut gated_mic_q15);

        for slot in &mut self.slots {
            if !slot.is_active() {
                continue;
            }
            let _ = slot.push_capture_with_aec_ref(&gated_mic_q15, &self.far_end_ref_q15, seq);
        }

        DuplexMixResult {
            seq,
            master_render_q15,
            far_end_ref_q15: self.far_end_ref_q15,
            gated_mic_q15,
            active_tabs,
            shutter_closed,
        }
    }

    /// Convenience helper to feed the bridge's `master_render_q15` directly into
    /// `SexBell`'s stereo `[[i16; 2]; 128]` master mixer buffer (dual-mono).
    pub fn process_duplex_into_stereo(
        &mut self,
        raw_mic_q15: &Q15Quantum,
        external_far_end_q15: Option<&Q15Quantum>,
        out_stereo: &mut [[i16; 2]; WEBRTC_QUANTUM_SAMPLES],
    ) -> DuplexMixResult {
        let res = self.process_duplex_quantum(raw_mic_q15, external_far_end_q15);
        for i in 0..WEBRTC_QUANTUM_SAMPLES {
            let s = res.master_render_q15[i];
            out_stereo[i] = [s, s];
        }
        res
    }

    /// Snapshot aggregate telemetry across all slots and the hardware shutter.
    pub fn stats(&self) -> VoiceBridgeStats {
        let mut active_tabs = 0usize;
        let mut total_render_overruns = 0u64;
        let mut total_render_underruns = 0u64;
        let mut total_capture_overruns = 0u64;
        let mut total_capture_underruns = 0u64;

        for slot in &self.slots {
            let st = slot.duplex().stats();
            if slot.is_active() {
                active_tabs += 1;
            }
            total_render_overruns = total_render_overruns.saturating_add(st.render_overruns);
            total_render_underruns = total_render_underruns.saturating_add(st.render_underruns);
            total_capture_overruns = total_capture_overruns.saturating_add(st.capture_overruns);
            total_capture_underruns = total_capture_underruns.saturating_add(st.capture_underruns);
        }

        VoiceBridgeStats {
            quanta_processed: self.quantum_seq,
            active_tabs,
            total_render_overruns,
            total_render_underruns,
            total_capture_overruns,
            total_capture_underruns,
            shutter_closed: self.mic_shutter.is_closed(),
            shutter_zeroed_quanta: self.mic_shutter.zeroed_quanta(),
        }
    }

    fn purge_all_capture_rings(&mut self) {
        for slot in &mut self.slots {
            slot.purge_capture_zero();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp_quantum(base: i16, step: i16) -> Q15Quantum {
        let mut q = SILENT_QUANTUM;
        for (i, sample) in q.iter_mut().enumerate() {
            *sample = base.saturating_add(step.saturating_mul(i as i16));
        }
        q
    }

    #[test]
    fn duplex_ring_128_sample_push_pop_and_wraparound() {
        assert_eq!(SAMPLE_RATE_HZ, 48_000);
        assert_eq!(WEBRTC_QUANTUM_SAMPLES, 128);
        assert_eq!(QUANTUM_DURATION_US, 2_667);

        let mut ring = Q15DuplexRing::new(4);
        assert_eq!(ring.capacity_quanta(), 4);

        // Exercise 12 full quanta across 3 ring wraparounds in both directions.
        for round in 0..12i16 {
            let render_in = ramp_quantum(round * 100, 3);
            let capture_in = ramp_quantum(-round * 80, -2);
            assert!(ring.push_render_quantum(&render_in));
            assert!(ring.push_capture_quantum(&capture_in));

            let (render_out, r_under) = ring.pop_render_quantum();
            let (capture_out, c_under) = ring.pop_capture_quantum();
            assert!(!r_under);
            assert!(!c_under);
            assert_eq!(render_out, render_in);
            assert_eq!(capture_out, capture_in);
        }

        let st = ring.stats();
        assert_eq!(st.render_queued_quanta, 0);
        assert_eq!(st.capture_queued_quanta, 0);
        assert_eq!(st.render_overruns, 0);
        assert_eq!(st.render_underruns, 0);
        assert_eq!(st.capture_overruns, 0);
        assert_eq!(st.capture_underruns, 0);
    }

    #[test]
    fn multi_tab_saturating_q15_mix_never_wraps_around() {
        let mut bridge = WebRtcVoiceBridge::new(4, 4, ShutterState::Open);
        let t1 = 101;
        let t2 = 102;
        let t3 = 103;
        bridge.open_tab(t1).unwrap();
        bridge.open_tab(t2).unwrap();
        bridge.open_tab(t3).unwrap();

        // Three full-scale positive tabs (+30_000 each -> +90_000 raw sum).
        let hot_pos = [30_000i16; WEBRTC_QUANTUM_SAMPLES];
        bridge.push_tab_render(t1, &hot_pos).unwrap();
        bridge.push_tab_render(t2, &hot_pos).unwrap();
        bridge.push_tab_render(t3, &hot_pos).unwrap();

        let res_pos = bridge.process_duplex_quantum(&SILENT_QUANTUM, None);
        for &s in &res_pos.master_render_q15 {
            assert!(
                s > SOFT_CLIP_KNEE_Q15 as i16 && s <= i16::MAX,
                "expected soft-clipped positive saturation without wraparound, got {s}"
            );
        }

        // Three full-scale negative tabs (-32_000 each -> -96_000 raw sum).
        let hot_neg = [-32_000i16; WEBRTC_QUANTUM_SAMPLES];
        bridge.push_tab_render(t1, &hot_neg).unwrap();
        bridge.push_tab_render(t2, &hot_neg).unwrap();
        bridge.push_tab_render(t3, &hot_neg).unwrap();

        let res_neg = bridge.process_duplex_quantum(&SILENT_QUANTUM, None);
        for &s in &res_neg.master_render_q15 {
            assert!(
                s < -(SOFT_CLIP_KNEE_Q15 as i16) && s >= i16::MIN,
                "expected soft-clipped negative saturation without wraparound, got {s}"
            );
        }
    }

    #[test]
    fn hardware_collar_mic_shutter_enforces_bit_exact_zero_silence() {
        let mut bridge = WebRtcVoiceBridge::new(2, 4, ShutterState::Open);
        let tab = 7;
        bridge.open_tab(tab).unwrap();

        let live_mic = ramp_quantum(1_000, 17);

        // Shutter open: mic passes through untouched.
        let r1 = bridge.process_duplex_quantum(&live_mic, None);
        assert!(!r1.shutter_closed);
        assert_eq!(r1.gated_mic_q15, live_mic);

        // Now engage Hardware Collar shutter lock BEFORE the tab pops r1:
        // queued capture buffers must be purged and software open must be rejected.
        bridge.set_collar_hardware_lock(true);
        assert!(bridge.mic_shutter().is_closed());
        assert!(bridge.mic_shutter().is_collar_locked());
        assert_eq!(
            bridge.set_shutter_state(ShutterState::Open),
            Err(VoiceBridgeError::HardwareShutterLocked)
        );

        // Process a new tick with loud live mic input while shutter is closed.
        let loud_mic = [24_576i16; WEBRTC_QUANTUM_SAMPLES];
        let r2 = bridge.process_duplex_quantum(&loud_mic, None);
        assert!(r2.shutter_closed);
        assert_eq!(r2.gated_mic_q15, SILENT_QUANTUM);
        assert_eq!(bridge.mic_shutter().zeroed_quanta(), 1);

        // Tab pops capture: must receive bit-exact zero silence, never live_mic or loud_mic.
        let popped = bridge.pop_tab_capture_aec(tab).unwrap();
        assert!(popped.shutter_closed);
        assert_eq!(popped.near_end_mic_q15, SILENT_QUANTUM);
        assert!(popped.near_end_mic_q15.iter().all(|&s| s == 0));

        // Release hardware Collar lock and explicitly reopen shutter -> audio flows again.
        bridge.set_collar_hardware_lock(false);
        bridge.set_shutter_state(ShutterState::Open).unwrap();
        let r3 = bridge.process_duplex_quantum(&loud_mic, None);
        assert!(!r3.shutter_closed);
        assert_eq!(r3.gated_mic_q15, loud_mic);
    }

    #[test]
    fn far_end_aec_reference_tap_is_sequence_aligned_with_capture() {
        let mut bridge = WebRtcVoiceBridge::new(2, 4, ShutterState::Open);
        let tab = 42;
        bridge.open_tab(tab).unwrap();

        let tab_render_0 = [4_000i16; WEBRTC_QUANTUM_SAMPLES];
        let ext_mix_0 = [1_500i16; WEBRTC_QUANTUM_SAMPLES];
        let mic_0 = [900i16; WEBRTC_QUANTUM_SAMPLES];

        bridge.push_tab_render(tab, &tab_render_0).unwrap();
        let res0 = bridge.process_duplex_quantum(&mic_0, Some(&ext_mix_0));
        assert_eq!(res0.seq, 0);
        // 4000 + 1500 = 5500 (well below soft-clip knee -> bit-exact).
        assert_eq!(res0.master_render_q15, [5_500i16; WEBRTC_QUANTUM_SAMPLES]);
        assert_eq!(res0.far_end_ref_q15, [5_500i16; WEBRTC_QUANTUM_SAMPLES]);
        assert_eq!(*bridge.far_end_ref_q15(), [5_500i16; WEBRTC_QUANTUM_SAMPLES]);
        assert_eq!(bridge.far_end_ref_seq(), 0);

        let tab_render_1 = [-3_000i16; WEBRTC_QUANTUM_SAMPLES];
        let mic_1 = [-450i16; WEBRTC_QUANTUM_SAMPLES];
        bridge.push_tab_render(tab, &tab_render_1).unwrap();
        let res1 = bridge.process_duplex_quantum(&mic_1, None);
        assert_eq!(res1.seq, 1);
        assert_eq!(res1.far_end_ref_q15, [-3_000i16; WEBRTC_QUANTUM_SAMPLES]);

        // Pop both AEC duplex frames and verify exact sequence & reference alignment.
        let aec0 = bridge.pop_tab_capture_aec(tab).unwrap();
        assert_eq!(aec0.seq, 0);
        assert_eq!(aec0.near_end_mic_q15, mic_0);
        assert_eq!(aec0.far_end_ref_q15, [5_500i16; WEBRTC_QUANTUM_SAMPLES]);
        assert!(!aec0.capture_underrun);

        let aec1 = bridge.pop_tab_capture_aec(tab).unwrap();
        assert_eq!(aec1.seq, 1);
        assert_eq!(aec1.near_end_mic_q15, mic_1);
        assert_eq!(aec1.far_end_ref_q15, [-3_000i16; WEBRTC_QUANTUM_SAMPLES]);
        assert!(!aec1.capture_underrun);
    }

    #[test]
    fn underrun_silence_concealment_on_render_and_capture() {
        let mut bridge = WebRtcVoiceBridge::new(2, 4, ShutterState::Open);
        let tab = 11;
        bridge.open_tab(tab).unwrap();

        // No render quantum pushed -> render underrun concealed with exact silence.
        let res = bridge.process_duplex_quantum(&SILENT_QUANTUM, None);
        assert_eq!(res.master_render_q15, SILENT_QUANTUM);
        assert_eq!(bridge.stats().total_render_underruns, 1);

        // Drain the 1 queued capture quantum, then pop again -> capture underrun silence.
        let first = bridge.pop_tab_capture_aec(tab).unwrap();
        assert!(!first.capture_underrun);

        let second = bridge.pop_tab_capture_aec(tab).unwrap();
        assert!(second.capture_underrun);
        assert_eq!(second.near_end_mic_q15, SILENT_QUANTUM);
        assert_eq!(bridge.stats().total_capture_underruns, 1);
    }

    #[test]
    fn per_tab_volume_q15_scaling_and_mute_controls() {
        let mut bridge = WebRtcVoiceBridge::new(4, 4, ShutterState::Open);
        let t_a = 1;
        let t_b = 2;
        bridge.open_tab(t_a).unwrap();
        bridge.open_tab(t_b).unwrap();

        // Tab A at 0.5x Q15 (16384), Tab B at 0.25x Q15 (8192).
        bridge.set_tab_volume_q15(t_a, (Q15_ONE / 2) as u16).unwrap();
        bridge.set_tab_volume_q15(t_b, (Q15_ONE / 4) as u16).unwrap();

        bridge
            .push_tab_render(t_a, &[8_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();
        bridge
            .push_tab_render(t_b, &[4_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();

        // Expected: 8000 * 0.5 + 4000 * 0.25 = 4000 + 1000 = 5000.
        let r1 = bridge.process_duplex_quantum(&[2_000i16; WEBRTC_QUANTUM_SAMPLES], None);
        assert_eq!(r1.master_render_q15, [5_000i16; WEBRTC_QUANTUM_SAMPLES]);

        // Mute Tab A render and Tab B capture.
        bridge.set_tab_render_muted(t_a, true).unwrap();
        bridge.set_tab_capture_muted(t_b, true).unwrap();

        bridge
            .push_tab_render(t_a, &[8_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();
        bridge
            .push_tab_render(t_b, &[4_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();

        let r2 = bridge.process_duplex_quantum(&[2_000i16; WEBRTC_QUANTUM_SAMPLES], None);
        // Only Tab B contributes: 4000 * 0.25 = 1000.
        assert_eq!(r2.master_render_q15, [1_000i16; WEBRTC_QUANTUM_SAMPLES]);

        // Drain tick 0 then check tick 1 capture: Tab A receives mic, Tab B is muted to 0.
        let _ = bridge.pop_tab_capture_aec(t_a).unwrap();
        let _ = bridge.pop_tab_capture_aec(t_b).unwrap();
        let cap_a = bridge.pop_tab_capture_aec(t_a).unwrap();
        let cap_b = bridge.pop_tab_capture_aec(t_b).unwrap();
        assert_eq!(cap_a.near_end_mic_q15, [2_000i16; WEBRTC_QUANTUM_SAMPLES]);
        assert_eq!(cap_b.near_end_mic_q15, SILENT_QUANTUM);
    }

    #[test]
    fn ring_overrun_counters_preserve_earlier_quanta() {
        let mut bridge = WebRtcVoiceBridge::new(2, 2, ShutterState::Open);
        let tab = 99;
        bridge.open_tab(tab).unwrap();

        let q0 = [1_111i16; WEBRTC_QUANTUM_SAMPLES];
        let q1 = [2_222i16; WEBRTC_QUANTUM_SAMPLES];
        let q2 = [3_333i16; WEBRTC_QUANTUM_SAMPLES];

        // Capacity is 2 quanta: third render push must report overrun without overwriting q0/q1.
        assert!(bridge.push_tab_render(tab, &q0).unwrap());
        assert!(bridge.push_tab_render(tab, &q1).unwrap());
        assert!(!bridge.push_tab_render(tab, &q2).unwrap());
        assert_eq!(bridge.stats().total_render_overruns, 1);

        // Run 3 ticks without draining capture -> 3rd tick causes 1 capture overrun.
        let r0 = bridge.process_duplex_quantum(&q0, None);
        let r1 = bridge.process_duplex_quantum(&q1, None);
        let _r2 = bridge.process_duplex_quantum(&q2, None);
        assert_eq!(r0.master_render_q15, q0);
        assert_eq!(r1.master_render_q15, q1);
        assert_eq!(bridge.stats().total_capture_overruns, 1);
    }

    #[test]
    fn stereo_sexbell_mixer_output_and_tab_slot_lifecycle() {
        let mut bridge = WebRtcVoiceBridge::new(2, 4, ShutterState::Open);
        assert_eq!(bridge.open_tab(10), Ok(0));
        assert_eq!(bridge.open_tab(10), Err(VoiceBridgeError::TabAlreadyOpen));
        assert_eq!(bridge.open_tab(20), Ok(1));
        assert_eq!(bridge.open_tab(30), Err(VoiceBridgeError::NoFreeSlot));

        bridge
            .push_tab_render(10, &[3_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();
        bridge
            .push_tab_render(20, &[-1_000i16; WEBRTC_QUANTUM_SAMPLES])
            .unwrap();

        let mut stereo = [[0i16; 2]; WEBRTC_QUANTUM_SAMPLES];
        let res = bridge.process_duplex_into_stereo(&SILENT_QUANTUM, None, &mut stereo);
        assert_eq!(res.active_tabs, 2);
        for frame in &stereo {
            assert_eq!(*frame, [2_000, 2_000]);
        }

        // Closing a tab frees the slot for a new tab.
        assert_eq!(bridge.close_tab(10), Ok(()));
        assert_eq!(bridge.close_tab(10), Err(VoiceBridgeError::TabNotFound));
        assert_eq!(bridge.open_tab(30), Ok(0));
    }

    #[test]
    fn soft_clip_q15_is_bit_exact_below_knee_and_monotonic_above() {
        // Bit-exact pass-through within [-SOFT_CLIP_KNEE_Q15, +SOFT_CLIP_KNEE_Q15].
        for s in [-28_672, -16_384, -1, 0, 1, 16_384, 28_672] {
            assert_eq!(soft_clip_q15(s), s as i16);
        }

        // Smooth monotonic compression above knee without exceeding i16::MAX.
        let mut prev = soft_clip_q15(SOFT_CLIP_KNEE_Q15);
        for level in [30_000, 35_000, 50_000, 100_000, 262_144] {
            let cur = soft_clip_q15(level);
            assert!(cur >= prev && cur <= i16::MAX);
            prev = cur;
        }
        assert!(prev > 32_000);
    }
}
