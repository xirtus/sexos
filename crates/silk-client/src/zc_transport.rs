// SPDX-License-Identifier: GPL-3.0-only
//! Pure `no_std` cache-line-isolated SPSC zero-copy shared-memory ring transport.
//!
//! Provides:
//! - [`ZcChannel`]: 64-byte cache-line-isolated lock-free SPSC descriptor ring with
//!   watermark hysteresis backpressure, coalesced doorbell signaling, single-shot
//!   and up-to-16-message vectored `push_batch` / `pop_batch`, and zero-copy throughput counters.
//! - [`ZcSlot`]: 64-byte cache-line-aligned ring slot preventing false sharing between
//!   adjacent producer/consumer indices.
//! - [`ZcDescriptor`]: 56-byte `#[repr(C)]` zero-copy IPC descriptor supporting both
//!   single-slice and up-to-4-segment scatter/gather payloads.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Hardware cache-line size used to isolate producer/consumer hot fields and slots.
pub const CACHE_LINE_SIZE: usize = 64;

/// Maximum number of descriptors processed in a single vectored `push_batch` / `pop_batch`.
pub const MAX_BATCH_SIZE: usize = 16;

/// Maximum number of scatter/gather segments per [`ZcDescriptor`].
pub const MAX_SG_SEGMENTS: usize = 4;

/// Descriptor flag: payload spans multiple scatter/gather segments.
pub const DESC_FLAG_SCATTER_GATHER: u16 = 1 << 0;
/// Descriptor flag: payload contains a [`crate::batch_codec`] encoded wire batch.
pub const DESC_FLAG_BATCH_FRAME: u16 = 1 << 1;
/// Descriptor flag: urgent/high-priority message (producer requests immediate wakeup).
pub const DESC_FLAG_URGENT: u16 = 1 << 2;

/// Transport error codes (no allocation, no panics).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZcError {
    /// Ring buffer has no free slots.
    Full,
    /// Ring buffer has no pending descriptors.
    Empty,
    /// Scatter/gather segment count exceeds [`MAX_SG_SEGMENTS`] or total length overflows `u32`.
    InvalidScatterGather,
    /// Descriptor slice offset/length exceeds the backing shared-memory region.
    OutOfBounds,
    /// Caller destination buffer is smaller than the descriptor's `total_len`.
    BufferTooSmall,
}

/// Backpressure state derived from ring occupancy and configured watermarks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackpressureState {
    /// Occupancy is below high watermark (and hysteresis is cleared).
    Normal,
    /// Occupancy reached or exceeded `high_watermark` (latched until `<= low_watermark`).
    HighWatermark,
    /// Ring is completely full (`len == SLOTS`).
    Full,
}

/// A single zero-copy payload slice `(offset, len)` inside a shared-memory region.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZcSlice {
    pub offset: u32,
    pub len: u32,
}

impl ZcSlice {
    pub const ZERO: Self = Self { offset: 0, len: 0 };

    pub const fn new(offset: u32, len: u32) -> Self {
        Self { offset, len }
    }

    /// Resolve this slice against a shared-memory backing buffer with strict bounds checks.
    #[inline]
    pub fn resolve<'a>(&self, shm: &'a [u8]) -> Result<&'a [u8], ZcError> {
        let start = self.offset as usize;
        let len = self.len as usize;
        let end = start.checked_add(len).ok_or(ZcError::OutOfBounds)?;
        shm.get(start..end).ok_or(ZcError::OutOfBounds)
    }

    /// Resolve this slice mutably against a shared-memory backing buffer with strict bounds checks.
    #[inline]
    pub fn resolve_mut<'a>(&self, shm: &'a mut [u8]) -> Result<&'a mut [u8], ZcError> {
        let start = self.offset as usize;
        let len = self.len as usize;
        let end = start.checked_add(len).ok_or(ZcError::OutOfBounds)?;
        shm.get_mut(start..end).ok_or(ZcError::OutOfBounds)
    }
}

/// 56-byte zero-copy IPC descriptor supporting single-buffer and 4-segment scatter/gather.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZcDescriptor {
    pub cookie: u64,
    pub cap_slot: u16,
    pub opcode: u16,
    pub flags: u16,
    pub sg_count: u8,
    pub _reserved: u8,
    pub total_len: u32,
    pub _pad: u32,
    pub segments: [ZcSlice; MAX_SG_SEGMENTS],
}

impl ZcDescriptor {
    pub const ZERO: Self = Self {
        cookie: 0,
        cap_slot: 0,
        opcode: 0,
        flags: 0,
        sg_count: 0,
        _reserved: 0,
        total_len: 0,
        _pad: 0,
        segments: [ZcSlice::ZERO; MAX_SG_SEGMENTS],
    };

    /// Construct a single-segment zero-copy descriptor.
    pub const fn single(
        offset: u32,
        len: u32,
        cap_slot: u16,
        opcode: u16,
        flags: u16,
        cookie: u64,
    ) -> Self {
        Self {
            cookie,
            cap_slot,
            opcode,
            flags,
            sg_count: if len > 0 { 1 } else { 0 },
            _reserved: 0,
            total_len: len,
            _pad: 0,
            segments: [
                ZcSlice::new(offset, len),
                ZcSlice::ZERO,
                ZcSlice::ZERO,
                ZcSlice::ZERO,
            ],
        }
    }

    /// Construct a scatter/gather descriptor from up to [`MAX_SG_SEGMENTS`] slices.
    pub fn scatter_gather(
        slices: &[ZcSlice],
        cap_slot: u16,
        opcode: u16,
        flags: u16,
        cookie: u64,
    ) -> Result<Self, ZcError> {
        if slices.len() > MAX_SG_SEGMENTS {
            return Err(ZcError::InvalidScatterGather);
        }
        let mut segments = [ZcSlice::ZERO; MAX_SG_SEGMENTS];
        let mut total_len: u32 = 0;
        for (i, &seg) in slices.iter().enumerate() {
            total_len = total_len
                .checked_add(seg.len)
                .ok_or(ZcError::InvalidScatterGather)?;
            segments[i] = seg;
        }
        let sg_flag = if slices.len() > 1 {
            DESC_FLAG_SCATTER_GATHER
        } else {
            0
        };
        Ok(Self {
            cookie,
            cap_slot,
            opcode,
            flags: flags | sg_flag,
            sg_count: slices.len() as u8,
            _reserved: 0,
            total_len,
            _pad: 0,
            segments,
        })
    }

    /// Return the active scatter/gather segments (clamped to [`MAX_SG_SEGMENTS`]).
    #[inline]
    pub fn active_segments(&self) -> &[ZcSlice] {
        let count = (self.sg_count as usize).min(MAX_SG_SEGMENTS);
        &self.segments[..count]
    }

    /// Resolve all active scatter/gather segments into zero-copy slices backed by `shm`.
    /// Returns the number of resolved slices written into `out`.
    pub fn gather_slices<'a>(
        &self,
        shm: &'a [u8],
        out: &mut [&'a [u8]; MAX_SG_SEGMENTS],
    ) -> Result<usize, ZcError> {
        let count = self.sg_count as usize;
        if count > MAX_SG_SEGMENTS {
            return Err(ZcError::InvalidScatterGather);
        }
        let mut sum: u32 = 0;
        for (i, seg) in self.segments[..count].iter().enumerate() {
            out[i] = seg.resolve(shm)?;
            sum = sum.checked_add(seg.len).ok_or(ZcError::OutOfBounds)?;
        }
        if sum != self.total_len {
            return Err(ZcError::InvalidScatterGather);
        }
        Ok(count)
    }

    /// Copy scatter/gather payload segments contiguously into `dst`, returning bytes copied.
    pub fn copy_gather(&self, shm: &[u8], dst: &mut [u8]) -> Result<usize, ZcError> {
        if dst.len() < self.total_len as usize {
            return Err(ZcError::BufferTooSmall);
        }
        let mut slices: [&[u8]; MAX_SG_SEGMENTS] = [&[]; MAX_SG_SEGMENTS];
        let count = self.gather_slices(shm, &mut slices)?;
        let mut cursor = 0usize;
        for slice in &slices[..count] {
            let end = cursor + slice.len();
            dst[cursor..end].copy_from_slice(slice);
            cursor = end;
        }
        Ok(cursor)
    }
}

/// 64-byte cache-line-aligned ring slot holding a single [`ZcDescriptor`].
#[repr(C, align(64))]
pub struct ZcSlot {
    cell: UnsafeCell<ZcDescriptor>,
}

impl ZcSlot {
    pub const fn new() -> Self {
        Self {
            cell: UnsafeCell::new(ZcDescriptor::ZERO),
        }
    }

    #[inline]
    unsafe fn write(&self, desc: ZcDescriptor) {
        *self.cell.get() = desc;
    }

    #[inline]
    unsafe fn read(&self) -> ZcDescriptor {
        *self.cell.get()
    }
}

impl Default for ZcSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Snapshot of zero-copy channel throughput and backpressure counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZcStats {
    pub pushed_msgs: u64,
    pub popped_msgs: u64,
    pub pushed_bytes: u64,
    pub popped_bytes: u64,
    pub batch_pushes: u64,
    pub batch_pops: u64,
    pub full_rejections: u64,
    pub empty_polls: u64,
    pub backpressure_events: u64,
    pub doorbell_signals: u64,
}

#[repr(C, align(64))]
struct CachePadded<T>(T);

#[repr(C, align(64))]
struct ProducerCounters {
    pushed_msgs: AtomicU64,
    pushed_bytes: AtomicU64,
    batch_pushes: AtomicU64,
    full_rejections: AtomicU64,
    backpressure_events: AtomicU64,
    doorbell_signals: AtomicU64,
}

impl ProducerCounters {
    const fn new() -> Self {
        Self {
            pushed_msgs: AtomicU64::new(0),
            pushed_bytes: AtomicU64::new(0),
            batch_pushes: AtomicU64::new(0),
            full_rejections: AtomicU64::new(0),
            backpressure_events: AtomicU64::new(0),
            doorbell_signals: AtomicU64::new(0),
        }
    }
}

#[repr(C, align(64))]
struct ConsumerCounters {
    popped_msgs: AtomicU64,
    popped_bytes: AtomicU64,
    batch_pops: AtomicU64,
    empty_polls: AtomicU64,
}

impl ConsumerCounters {
    const fn new() -> Self {
        Self {
            popped_msgs: AtomicU64::new(0),
            popped_bytes: AtomicU64::new(0),
            batch_pops: AtomicU64::new(0),
            empty_polls: AtomicU64::new(0),
        }
    }
}

#[repr(C, align(64))]
struct SignalState {
    doorbell: AtomicBool,
    backpressured: AtomicBool,
    producer_wake: AtomicBool,
    high_watermark: AtomicU32,
    low_watermark: AtomicU32,
}

impl SignalState {
    const fn new(high_watermark: u32, low_watermark: u32) -> Self {
        Self {
            doorbell: AtomicBool::new(false),
            backpressured: AtomicBool::new(false),
            producer_wake: AtomicBool::new(false),
            high_watermark: AtomicU32::new(high_watermark),
            low_watermark: AtomicU32::new(low_watermark),
        }
    }
}

/// Cache-line-isolated SPSC lock-free zero-copy shared-memory ring channel.
///
/// `SLOTS` must be a power of two in `2..=2^31`. Wrapping `u32` indices allow
/// full utilization of all `SLOTS` entries and wrap cleanly across `u32::MAX -> 0`.
#[repr(C, align(64))]
pub struct ZcChannel<const SLOTS: usize> {
    head: CachePadded<AtomicU32>,
    tail: CachePadded<AtomicU32>,
    signals: SignalState,
    prod_counters: ProducerCounters,
    cons_counters: ConsumerCounters,
    slots: [ZcSlot; SLOTS],
}

// SAFETY: SPSC protocol guarantees the producer exclusively writes slots in `[tail, head + SLOTS)`
// prior to a Release store on `tail`, and the consumer exclusively reads slots in `[head, tail)`
// after an Acquire load on `tail` and prior to a Release store on `head`.
// `ZcDescriptor` is `Copy + Send + Sync`.
unsafe impl<const SLOTS: usize> Send for ZcChannel<SLOTS> {}
unsafe impl<const SLOTS: usize> Sync for ZcChannel<SLOTS> {}

impl<const SLOTS: usize> ZcChannel<SLOTS> {
    /// Create a new empty channel with default watermarks (`high = 3/4 * SLOTS`, `low = 1/4 * SLOTS`).
    pub const fn new() -> Self {
        let high = if SLOTS >= 4 { (SLOTS * 3) / 4 } else { SLOTS };
        let low = SLOTS / 4;
        Self::with_offset_and_watermarks(0, high, low)
    }

    /// Create a new empty channel with custom backpressure watermarks.
    pub const fn with_watermarks(high_watermark: usize, low_watermark: usize) -> Self {
        Self::with_offset_and_watermarks(0, high_watermark, low_watermark)
    }

    /// Create a new empty channel starting at wrapping index `initial` with custom watermarks.
    pub const fn with_offset_and_watermarks(
        initial: u32,
        high_watermark: usize,
        low_watermark: usize,
    ) -> Self {
        const {
            assert!(
                SLOTS >= 2 && SLOTS.is_power_of_two() && SLOTS <= (1usize << 31),
                "ZcChannel SLOTS must be a power of two in 2..=2^31"
            );
        }
        let clamped_high = if high_watermark == 0 {
            1
        } else if high_watermark > SLOTS {
            SLOTS
        } else {
            high_watermark
        };
        let clamped_low = if low_watermark >= clamped_high {
            clamped_high - 1
        } else {
            low_watermark
        };
        Self {
            head: CachePadded(AtomicU32::new(initial)),
            tail: CachePadded(AtomicU32::new(initial)),
            signals: SignalState::new(clamped_high as u32, clamped_low as u32),
            prod_counters: ProducerCounters::new(),
            cons_counters: ConsumerCounters::new(),
            slots: [const { ZcSlot::new() }; SLOTS],
        }
    }

    #[inline]
    pub const fn capacity(&self) -> usize {
        SLOTS
    }

    #[inline]
    pub fn len(&self) -> usize {
        let tail = self.tail.0.load(Ordering::Acquire);
        let head = self.head.0.load(Ordering::Acquire);
        tail.wrapping_sub(head) as usize
    }

    #[inline]
    pub fn free_space(&self) -> usize {
        SLOTS.saturating_sub(self.len())
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn is_full(&self) -> bool {
        self.len() >= SLOTS
    }

    /// Update backpressure watermarks dynamically (`1 <= high <= SLOTS`, `low < high`).
    pub fn set_watermarks(&self, high_watermark: usize, low_watermark: usize) {
        let high = high_watermark.clamp(1, SLOTS);
        let low = low_watermark.min(high - 1);
        self.signals.high_watermark.store(high as u32, Ordering::Release);
        self.signals.low_watermark.store(low as u32, Ordering::Release);
    }

    /// Return `(high_watermark, low_watermark)`.
    pub fn watermarks(&self) -> (usize, usize) {
        (
            self.signals.high_watermark.load(Ordering::Acquire) as usize,
            self.signals.low_watermark.load(Ordering::Acquire) as usize,
        )
    }

    /// Query current backpressure state.
    pub fn backpressure_state(&self) -> BackpressureState {
        let used = self.len();
        if used >= SLOTS {
            BackpressureState::Full
        } else if self.signals.backpressured.load(Ordering::Acquire)
            || used >= self.signals.high_watermark.load(Ordering::Acquire) as usize
        {
            BackpressureState::HighWatermark
        } else {
            BackpressureState::Normal
        }
    }

    /// Returns `true` if backpressure hysteresis is currently latched.
    #[inline]
    pub fn is_backpressured(&self) -> bool {
        self.signals.backpressured.load(Ordering::Acquire)
    }

    /// Consume and return the coalesced consumer doorbell signal (armed on empty -> non-empty or urgent push).
    #[inline]
    pub fn needs_doorbell(&self) -> bool {
        self.signals.doorbell.swap(false, Ordering::AcqRel)
    }

    /// Consume and return the coalesced producer wakeup signal (armed when consumer drains to `<= low_watermark`).
    #[inline]
    pub fn take_producer_wake(&self) -> bool {
        self.signals.producer_wake.swap(false, Ordering::AcqRel)
    }

    /// Push a single zero-copy descriptor into the ring.
    pub fn try_push(&self, desc: ZcDescriptor) -> Result<(), ZcError> {
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        let used = tail.wrapping_sub(head) as usize;
        if used >= SLOTS {
            self.prod_counters.full_rejections.fetch_add(1, Ordering::Relaxed);
            self.latch_backpressure();
            return Err(ZcError::Full);
        }

        // SAFETY: `used < SLOTS`, so slot `tail & (SLOTS - 1)` is exclusively owned by producer.
        unsafe {
            self.slots[(tail as usize) & (SLOTS - 1)].write(desc);
        }
        self.tail.0.store(tail.wrapping_add(1), Ordering::Release);

        self.prod_counters.pushed_msgs.fetch_add(1, Ordering::Relaxed);
        self.prod_counters
            .pushed_bytes
            .fetch_add(desc.total_len as u64, Ordering::Relaxed);

        let new_used = used + 1;
        if used == 0 || (desc.flags & DESC_FLAG_URGENT) != 0 {
            self.arm_doorbell();
        }
        let high = self.signals.high_watermark.load(Ordering::Acquire) as usize;
        if new_used >= high {
            self.latch_backpressure();
        }
        Ok(())
    }

    /// Push up to [`MAX_BATCH_SIZE`] (16) descriptors in a single vectored batch with one Release store.
    /// Returns the number of descriptors actually enqueued (`0..=min(descs.len(), 16, free_space)`).
    pub fn push_batch(&self, descs: &[ZcDescriptor]) -> usize {
        if descs.is_empty() {
            return 0;
        }
        let tail = self.tail.0.load(Ordering::Relaxed);
        let head = self.head.0.load(Ordering::Acquire);
        let used = tail.wrapping_sub(head) as usize;
        let free = SLOTS.saturating_sub(used);
        let count = descs.len().min(MAX_BATCH_SIZE).min(free);
        if count == 0 {
            self.prod_counters.full_rejections.fetch_add(1, Ordering::Relaxed);
            self.latch_backpressure();
            return 0;
        }

        let mut total_bytes: u64 = 0;
        let mut urgent = false;
        for (i, &desc) in descs[..count].iter().enumerate() {
            // SAFETY: `i < count <= free`, so each slot is exclusively owned by producer.
            unsafe {
                self.slots[(tail.wrapping_add(i as u32) as usize) & (SLOTS - 1)].write(desc);
            }
            total_bytes = total_bytes.saturating_add(desc.total_len as u64);
            if (desc.flags & DESC_FLAG_URGENT) != 0 {
                urgent = true;
            }
        }
        self.tail.0.store(tail.wrapping_add(count as u32), Ordering::Release);

        self.prod_counters
            .pushed_msgs
            .fetch_add(count as u64, Ordering::Relaxed);
        self.prod_counters
            .pushed_bytes
            .fetch_add(total_bytes, Ordering::Relaxed);
        self.prod_counters.batch_pushes.fetch_add(1, Ordering::Relaxed);

        if used == 0 || urgent {
            self.arm_doorbell();
        }
        let high = self.signals.high_watermark.load(Ordering::Acquire) as usize;
        if used + count >= high {
            self.latch_backpressure();
        }
        count
    }

    /// Pop a single zero-copy descriptor from the ring.
    pub fn try_pop(&self) -> Option<ZcDescriptor> {
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) as usize;
        if available == 0 {
            self.cons_counters.empty_polls.fetch_add(1, Ordering::Relaxed);
            return None;
        }

        // SAFETY: `available > 0`, so slot `head & (SLOTS - 1)` is published by producer.
        let desc = unsafe { self.slots[(head as usize) & (SLOTS - 1)].read() };
        self.head.0.store(head.wrapping_add(1), Ordering::Release);

        self.cons_counters.popped_msgs.fetch_add(1, Ordering::Relaxed);
        self.cons_counters
            .popped_bytes
            .fetch_add(desc.total_len as u64, Ordering::Relaxed);

        self.maybe_clear_backpressure(available - 1);
        Some(desc)
    }

    /// Pop up to [`MAX_BATCH_SIZE`] (16) descriptors in a single vectored batch with one Release store.
    /// Returns the number of descriptors written into `out`.
    pub fn pop_batch(&self, out: &mut [ZcDescriptor]) -> usize {
        if out.is_empty() {
            return 0;
        }
        let head = self.head.0.load(Ordering::Relaxed);
        let tail = self.tail.0.load(Ordering::Acquire);
        let available = tail.wrapping_sub(head) as usize;
        let count = available.min(MAX_BATCH_SIZE).min(out.len());
        if count == 0 {
            self.cons_counters.empty_polls.fetch_add(1, Ordering::Relaxed);
            return 0;
        }

        let mut total_bytes: u64 = 0;
        for (i, dst) in out[..count].iter_mut().enumerate() {
            // SAFETY: `i < count <= available`, so each slot was published before `tail` Release.
            let desc = unsafe { self.slots[(head.wrapping_add(i as u32) as usize) & (SLOTS - 1)].read() };
            total_bytes = total_bytes.saturating_add(desc.total_len as u64);
            *dst = desc;
        }
        self.head.0.store(head.wrapping_add(count as u32), Ordering::Release);

        self.cons_counters
            .popped_msgs
            .fetch_add(count as u64, Ordering::Relaxed);
        self.cons_counters
            .popped_bytes
            .fetch_add(total_bytes, Ordering::Relaxed);
        self.cons_counters.batch_pops.fetch_add(1, Ordering::Relaxed);

        self.maybe_clear_backpressure(available - count);
        count
    }

    /// Snapshot zero-copy throughput and backpressure counters.
    pub fn stats(&self) -> ZcStats {
        ZcStats {
            pushed_msgs: self.prod_counters.pushed_msgs.load(Ordering::Relaxed),
            popped_msgs: self.cons_counters.popped_msgs.load(Ordering::Relaxed),
            pushed_bytes: self.prod_counters.pushed_bytes.load(Ordering::Relaxed),
            popped_bytes: self.cons_counters.popped_bytes.load(Ordering::Relaxed),
            batch_pushes: self.prod_counters.batch_pushes.load(Ordering::Relaxed),
            batch_pops: self.cons_counters.batch_pops.load(Ordering::Relaxed),
            full_rejections: self.prod_counters.full_rejections.load(Ordering::Relaxed),
            empty_polls: self.cons_counters.empty_polls.load(Ordering::Relaxed),
            backpressure_events: self.prod_counters.backpressure_events.load(Ordering::Relaxed),
            doorbell_signals: self.prod_counters.doorbell_signals.load(Ordering::Relaxed),
        }
    }

    /// Reset all throughput counters to zero.
    pub fn reset_stats(&self) {
        self.prod_counters.pushed_msgs.store(0, Ordering::Relaxed);
        self.prod_counters.pushed_bytes.store(0, Ordering::Relaxed);
        self.prod_counters.batch_pushes.store(0, Ordering::Relaxed);
        self.prod_counters.full_rejections.store(0, Ordering::Relaxed);
        self.prod_counters.backpressure_events.store(0, Ordering::Relaxed);
        self.prod_counters.doorbell_signals.store(0, Ordering::Relaxed);
        self.cons_counters.popped_msgs.store(0, Ordering::Relaxed);
        self.cons_counters.popped_bytes.store(0, Ordering::Relaxed);
        self.cons_counters.batch_pops.store(0, Ordering::Relaxed);
        self.cons_counters.empty_polls.store(0, Ordering::Relaxed);
    }

    #[inline]
    fn arm_doorbell(&self) {
        if !self.signals.doorbell.swap(true, Ordering::AcqRel) {
            self.prod_counters.doorbell_signals.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    fn latch_backpressure(&self) {
        if !self.signals.backpressured.swap(true, Ordering::AcqRel) {
            self.prod_counters
                .backpressure_events
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    fn maybe_clear_backpressure(&self, remaining: usize) {
        let low = self.signals.low_watermark.load(Ordering::Acquire) as usize;
        if remaining <= low && self.signals.backpressured.swap(false, Ordering::AcqRel) {
            self.signals.producer_wake.store(true, Ordering::Release);
        }
    }
}

impl<const SLOTS: usize> Default for ZcChannel<SLOTS> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use core::mem::{align_of, offset_of, size_of};

    #[test]
    fn cache_line_alignment_and_isolation() {
        assert_eq!(align_of::<ZcSlot>(), 64);
        assert_eq!(size_of::<ZcSlot>(), 64);
        assert_eq!(size_of::<ZcDescriptor>(), 56);
        assert_eq!(align_of::<ZcChannel<32>>(), 64);

        let head_off = offset_of!(ZcChannel<32>, head);
        let tail_off = offset_of!(ZcChannel<32>, tail);
        let sig_off = offset_of!(ZcChannel<32>, signals);
        let prod_off = offset_of!(ZcChannel<32>, prod_counters);
        let cons_off = offset_of!(ZcChannel<32>, cons_counters);
        let slots_off = offset_of!(ZcChannel<32>, slots);

        assert_eq!(head_off % 64, 0);
        assert_eq!(tail_off % 64, 0);
        assert_eq!(sig_off % 64, 0);
        assert_eq!(prod_off % 64, 0);
        assert_eq!(cons_off % 64, 0);
        assert_eq!(slots_off % 64, 0);

        // Producer and consumer hot atomics must reside on distinct cache lines.
        assert!(tail_off - head_off >= 64);
        assert!(sig_off - tail_off >= 64);
        assert!(prod_off - sig_off >= 64);
        assert!(cons_off - prod_off >= 64);
        assert!(slots_off - cons_off >= 64);
    }

    #[test]
    fn spsc_wraparound_across_u32_max() {
        let ch = ZcChannel::<8>::with_offset_and_watermarks(u32::MAX - 3, 6, 2);
        assert!(ch.is_empty());
        assert_eq!(ch.capacity(), 8);

        for round in 0..32u64 {
            let d = ZcDescriptor::single((round as u32) * 64, 64, 1, 0x10, 0, round);
            assert_eq!(ch.try_push(d), Ok(()));
            let popped = ch.try_pop().expect("descriptor must be available");
            assert_eq!(popped, d);
        }
        assert!(ch.is_empty());
        let stats = ch.stats();
        assert_eq!(stats.pushed_msgs, 32);
        assert_eq!(stats.popped_msgs, 32);
        assert_eq!(stats.pushed_bytes, 32 * 64);
        assert_eq!(stats.popped_bytes, 32 * 64);
    }

    #[test]
    fn batch_16_push_and_pop_clamping() {
        let ch = ZcChannel::<32>::new();
        let mut input = [ZcDescriptor::ZERO; 20];
        for (i, d) in input.iter_mut().enumerate() {
            *d = ZcDescriptor::single((i as u32) * 128, 128, 2, 0x20, 0, i as u64 + 1);
        }

        // Batch push caps at MAX_BATCH_SIZE (16) even when 20 descriptors are provided.
        let pushed = ch.push_batch(&input);
        assert_eq!(pushed, MAX_BATCH_SIZE);
        assert_eq!(ch.len(), 16);
        assert!(ch.needs_doorbell());
        assert!(!ch.needs_doorbell());

        // Push the remaining 4 descriptors.
        let pushed2 = ch.push_batch(&input[16..]);
        assert_eq!(pushed2, 4);
        assert_eq!(ch.len(), 20);

        // Pop batch caps at 16.
        let mut out = [ZcDescriptor::ZERO; 20];
        let popped = ch.pop_batch(&mut out);
        assert_eq!(popped, MAX_BATCH_SIZE);
        assert_eq!(&out[..16], &input[..16]);

        let popped2 = ch.pop_batch(&mut out[16..]);
        assert_eq!(popped2, 4);
        assert_eq!(&out[16..20], &input[16..20]);
        assert!(ch.is_empty());

        let stats = ch.stats();
        assert_eq!(stats.batch_pushes, 2);
        assert_eq!(stats.batch_pops, 2);
        assert_eq!(stats.pushed_msgs, 20);
        assert_eq!(stats.popped_msgs, 20);
        assert_eq!(stats.pushed_bytes, 20 * 128);
        assert_eq!(stats.popped_bytes, 20 * 128);
    }

    #[test]
    fn backpressure_watermarks_full_and_empty() {
        let ch = ZcChannel::<8>::with_watermarks(6, 2);
        assert_eq!(ch.watermarks(), (6, 2));
        assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
        assert_eq!(ch.try_pop(), None);

        // Fill up to 5 -> still Normal.
        for i in 0..5u64 {
            assert_eq!(ch.try_push(ZcDescriptor::single(0, 16, 0, 1, 0, i)), Ok(()));
        }
        assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
        assert!(!ch.is_backpressured());

        // 6th message crosses high watermark -> latches backpressure.
        assert_eq!(ch.try_push(ZcDescriptor::single(0, 16, 0, 1, 0, 5)), Ok(()));
        assert!(ch.is_backpressured());
        assert_eq!(ch.backpressure_state(), BackpressureState::HighWatermark);

        // Fill to capacity (8) -> Full, 9th rejected.
        assert_eq!(ch.try_push(ZcDescriptor::single(0, 16, 0, 1, 0, 6)), Ok(()));
        assert_eq!(ch.try_push(ZcDescriptor::single(0, 16, 0, 1, 0, 7)), Ok(()));
        assert!(ch.is_full());
        assert_eq!(ch.backpressure_state(), BackpressureState::Full);
        assert_eq!(
            ch.try_push(ZcDescriptor::single(0, 16, 0, 1, 0, 8)),
            Err(ZcError::Full)
        );
        assert_eq!(ch.push_batch(&[ZcDescriptor::ZERO; 4]), 0);

        // Drain 5 items -> remaining = 3 (> low_watermark 2), still latched!
        let mut tmp = [ZcDescriptor::ZERO; 5];
        assert_eq!(ch.pop_batch(&mut tmp), 5);
        assert_eq!(ch.len(), 3);
        assert!(ch.is_backpressured());
        assert!(!ch.take_producer_wake());

        // Drain 1 more -> remaining = 2 (<= low_watermark 2), hysteresis clears and wakes producer!
        assert!(ch.try_pop().is_some());
        assert_eq!(ch.len(), 2);
        assert!(!ch.is_backpressured());
        assert_eq!(ch.backpressure_state(), BackpressureState::Normal);
        assert!(ch.take_producer_wake());
        assert!(!ch.take_producer_wake());

        let stats = ch.stats();
        assert_eq!(stats.full_rejections, 2);
        assert_eq!(stats.empty_polls, 1);
        assert_eq!(stats.backpressure_events, 1);
    }

    #[test]
    fn scatter_gather_zero_copy_slices_and_bounds() {
        let mut shm = [0u8; 256];
        shm[10..15].copy_from_slice(b"hello");
        shm[64..65].copy_from_slice(b"-");
        shm[128..134].copy_from_slice(b"sexos!");

        let slices = [
            ZcSlice::new(10, 5),
            ZcSlice::new(64, 1),
            ZcSlice::new(128, 6),
        ];
        let desc = ZcDescriptor::scatter_gather(&slices, 3, 0x42, 0, 99).unwrap();
        assert_eq!(desc.total_len, 12);
        assert_eq!(desc.sg_count, 3);
        assert_ne!(desc.flags & DESC_FLAG_SCATTER_GATHER, 0);

        let mut gathered: [&[u8]; MAX_SG_SEGMENTS] = [&[]; MAX_SG_SEGMENTS];
        let n = desc.gather_slices(&shm, &mut gathered).unwrap();
        assert_eq!(n, 3);
        assert_eq!(gathered[0], b"hello");
        assert_eq!(gathered[1], b"-");
        assert_eq!(gathered[2], b"sexos!");

        let mut flat = [0u8; 16];
        let copied = desc.copy_gather(&shm, &mut flat).unwrap();
        assert_eq!(copied, 12);
        assert_eq!(&flat[..12], b"hello-sexos!");

        // Out-of-bounds segment must fail cleanly without panicking.
        let oob = ZcDescriptor::single(250, 16, 0, 1, 0, 1);
        assert_eq!(oob.gather_slices(&shm, &mut gathered), Err(ZcError::OutOfBounds));

        // Too many scatter/gather segments rejected.
        let too_many = [ZcSlice::new(0, 1); MAX_SG_SEGMENTS + 1];
        assert_eq!(
            ZcDescriptor::scatter_gather(&too_many, 0, 1, 0, 1),
            Err(ZcError::InvalidScatterGather)
        );
    }

    #[test]
    fn doorbell_urgent_and_stats_reset() {
        let ch = ZcChannel::<16>::new();
        assert!(!ch.needs_doorbell());

        // First push (empty -> non-empty) arms doorbell once.
        assert_eq!(ch.try_push(ZcDescriptor::single(0, 32, 0, 1, 0, 1)), Ok(()));
        assert!(ch.needs_doorbell());
        assert!(!ch.needs_doorbell());

        // Non-empty non-urgent push does NOT re-arm doorbell.
        assert_eq!(ch.try_push(ZcDescriptor::single(32, 32, 0, 1, 0, 2)), Ok(()));
        assert!(!ch.needs_doorbell());

        // Urgent push re-arms doorbell even when non-empty.
        assert_eq!(
            ch.try_push(ZcDescriptor::single(64, 32, 0, 1, DESC_FLAG_URGENT, 3)),
            Ok(())
        );
        assert!(ch.needs_doorbell());

        ch.set_watermarks(10, 4);
        assert_eq!(ch.watermarks(), (10, 4));

        assert_eq!(ch.stats().doorbell_signals, 2);
        ch.reset_stats();
        assert_eq!(ch.stats(), ZcStats::default());
    }

    #[test]
    fn concurrent_spsc_multithreaded_fifo_stress() {
        const TOTAL: u64 = 4096;
        let ch = ZcChannel::<64>::with_offset_and_watermarks(u32::MAX - 15, 48, 16);

        std::thread::scope(|s| {
            let prod = s.spawn(|| {
                let mut sent = 0u64;
                let mut batch = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];
                while sent < TOTAL {
                    let n = ((TOTAL - sent) as usize).min(MAX_BATCH_SIZE);
                    for (i, slot) in batch[..n].iter_mut().enumerate() {
                        let seq = sent + i as u64;
                        *slot = ZcDescriptor::single((seq as u32) * 8, 8, 1, 0x55, 0, seq);
                    }
                    let pushed = ch.push_batch(&batch[..n]);
                    sent += pushed as u64;
                    if pushed == 0 {
                        std::thread::yield_now();
                    }
                }
            });

            let cons = s.spawn(|| {
                let mut recvd = 0u64;
                let mut out = [ZcDescriptor::ZERO; MAX_BATCH_SIZE];
                while recvd < TOTAL {
                    let popped = ch.pop_batch(&mut out);
                    for d in &out[..popped] {
                        assert_eq!(d.cookie, recvd);
                        assert_eq!(d.total_len, 8);
                        recvd += 1;
                    }
                    if popped == 0 {
                        std::thread::yield_now();
                    }
                }
            });

            prod.join().unwrap();
            cons.join().unwrap();
        });

        assert!(ch.is_empty());
        let stats = ch.stats();
        assert_eq!(stats.pushed_msgs, TOTAL);
        assert_eq!(stats.popped_msgs, TOTAL);
        assert_eq!(stats.pushed_bytes, TOTAL * 8);
        assert_eq!(stats.popped_bytes, TOTAL * 8);
    }
}
