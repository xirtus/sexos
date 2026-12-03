// SPDX-License-Identifier: GPL-3.0-only
//! Pure `#![no_std]` zero-copy SPSC capability transport ring (`io_uring`/Wayland-inspired).
//! Cache-line-isolated `head`/`tail` atomics with batch submit/reap and single-doorbell coalescing.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// 24-byte zero-copy capability transport descriptor (zero padding, cache-friendly).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZcDesc {
    pub buf_offset: u32, pub len: u32, pub cap_slot: u16, pub opcode: u16, pub flags: u32, pub cookie: u64,
}

impl ZcDesc {
    pub const ZERO: Self = Self { buf_offset: 0, len: 0, cap_slot: 0, opcode: 0, flags: 0, cookie: 0 };
    pub const fn new(buf_offset: u32, len: u32, cap_slot: u16, opcode: u16, flags: u32, cookie: u64) -> Self {
        Self { buf_offset, len, cap_slot, opcode, flags, cookie }
    }
}

#[repr(align(64))]
struct CachePadded<T>(T);

/// Lock-free single-producer / single-consumer zero-copy descriptor ring.
/// `N` must be a power of two in `2..=2^31`; `u32` indices wrap cleanly across `u32::MAX -> 0`.
#[repr(align(64))]
pub struct ZcRing<const N: usize> {
    head: CachePadded<AtomicU32>,
    tail: CachePadded<AtomicU32>,
    doorbell: CachePadded<AtomicBool>,
    slots: [UnsafeCell<ZcDesc>; N],
}

// SAFETY: SPSC protocol ensures producer only writes `[tail, head + N)` before `tail` Release
// and consumer only reads `[head, tail)` after `tail` Acquire before `head` Release. `ZcDesc` is `Copy + Send + Sync`.
unsafe impl<const N: usize> Sync for ZcRing<N> {}

impl<const N: usize> ZcRing<N> {
    pub const fn new() -> Self { Self::with_offset(0) }

    /// Construct an empty ring starting at wrapping counter `initial`.
    pub const fn with_offset(initial: u32) -> Self {
        const { assert!(N >= 2 && N.is_power_of_two() && N <= (1usize << 31), "ZcRing N must be power of two in 2..=2^31"); }
        Self {
            head: CachePadded(AtomicU32::new(initial)),
            tail: CachePadded(AtomicU32::new(initial)),
            doorbell: CachePadded(AtomicBool::new(false)),
            slots: [const { UnsafeCell::new(ZcDesc::ZERO) }; N],
        }
    }

    pub const fn capacity(&self) -> usize { N }
    pub fn len(&self) -> usize { self.tail.0.load(Ordering::Acquire).wrapping_sub(self.head.0.load(Ordering::Acquire)) as usize }
    pub fn free_space(&self) -> usize { N.saturating_sub(self.len()) }
    pub fn is_empty(&self) -> bool { self.len() == 0 }
    pub fn is_full(&self) -> bool { self.len() >= N }

    /// Consume and return the coalesced doorbell signal (armed on empty -> non-empty transitions).
    pub fn needs_doorbell(&self) -> bool { self.doorbell.0.swap(false, Ordering::AcqRel) }

    pub fn try_push(&self, desc: ZcDesc) -> bool {
        let (tail, head) = (self.tail.0.load(Ordering::Relaxed), self.head.0.load(Ordering::Acquire));
        let used = tail.wrapping_sub(head) as usize;
        if used >= N { return false; }
        unsafe { *self.slots[(tail as usize) & (N - 1)].get() = desc; }
        self.tail.0.store(tail.wrapping_add(1), Ordering::Release);
        if used == 0 { self.doorbell.0.store(true, Ordering::Release); }
        true
    }

    pub fn push_batch(&self, descs: &[ZcDesc]) -> usize {
        if descs.is_empty() { return 0; }
        let (tail, head) = (self.tail.0.load(Ordering::Relaxed), self.head.0.load(Ordering::Acquire));
        let used = tail.wrapping_sub(head) as usize;
        let count = (N - used).min(descs.len());
        if count == 0 { return 0; }
        for (i, &desc) in descs[..count].iter().enumerate() {
            unsafe { *self.slots[(tail.wrapping_add(i as u32) as usize) & (N - 1)].get() = desc; }
        }
        self.tail.0.store(tail.wrapping_add(count as u32), Ordering::Release);
        if used == 0 { self.doorbell.0.store(true, Ordering::Release); }
        count
    }

    pub fn try_pop(&self) -> Option<ZcDesc> {
        let (head, tail) = (self.head.0.load(Ordering::Relaxed), self.tail.0.load(Ordering::Acquire));
        if head == tail { return None; }
        let desc = unsafe { *self.slots[(head as usize) & (N - 1)].get() };
        self.head.0.store(head.wrapping_add(1), Ordering::Release);
        Some(desc)
    }

    pub fn pop_batch(&self, out: &mut [ZcDesc]) -> usize {
        if out.is_empty() { return 0; }
        let (head, tail) = (self.head.0.load(Ordering::Relaxed), self.tail.0.load(Ordering::Acquire));
        let count = (tail.wrapping_sub(head) as usize).min(out.len());
        if count == 0 { return 0; }
        for (i, slot) in out[..count].iter_mut().enumerate() {
            *slot = unsafe { *self.slots[(head.wrapping_add(i as u32) as usize) & (N - 1)].get() };
        }
        self.head.0.store(head.wrapping_add(count as u32), Ordering::Release);
        count
    }
}

impl<const N: usize> Default for ZcRing<N> { fn default() -> Self { Self::new() } }
