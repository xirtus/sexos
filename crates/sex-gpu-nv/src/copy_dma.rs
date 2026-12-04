// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Coherent DMA backing and byte-for-byte verification for the first GA104 copy.

use core::ops::Range;
use core::sync::atomic::{fence, Ordering};
use crate::{copy_vm, pte, Dma, Error};

const PAGE: usize = copy_vm::PAGE_BYTES;
const DATA_OFFSET: usize = 64;
pub const COPY_BYTES: usize = 64;
/// Leave a 64-byte guard on each side of the transfer in both sysmem pages.
pub const MAX_COPY_BYTES: usize = PAGE - 2 * DATA_OFFSET;
const TERMINAL_FENCE_OFFSET: usize = size_of::<u32>();
const SOURCE_GUARD: u8 = 0xa6;
const DESTINATION_GUARD: u8 = 0x5b;
const DMA_LIMIT: u64 = 1 << 47;
const PAGE_COUNT: usize = 5;

#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Page {
    Source,
    Destination,
    Fence,
    Ring,
    Push,
}

impl Page {
    fn offset(self) -> usize { self as usize * PAGE }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verification {
    Pending,
    DataMismatch,
    GuardChanged,
    Complete,
}

/// A seeded diagnostic payload contained in one mapped page per endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopyPayload {
    bytes: usize,
    seed: u8,
}

impl CopyPayload {
    /// Accept 1 through [`MAX_COPY_BYTES`] bytes, inclusive.
    pub const fn new(bytes: usize, seed: u8) -> Option<Self> {
        if bytes == 0 || bytes > MAX_COPY_BYTES {
            return None;
        }
        Some(Self { bytes, seed })
    }

    pub(crate) const fn seeded(seed: u8) -> Self {
        Self { bytes: COPY_BYTES, seed }
    }

    fn range(self) -> Range<usize> {
        DATA_OFFSET..DATA_OFFSET + self.bytes
    }
}

/// Retain this owner and the VRAM backing together until the channel has been
/// stopped and the VM detached. An unused tail can remain independently owned.
pub struct SmokeDma<'a> {
    data: Dma<'a>,
    method: Dma<'a>,
    window: u64,
    payload: CopyPayload,
}

impl<'a> SmokeDma<'a> {
    /// Split the unused post-boot region into five exclusive pages and the
    /// exact-size coherent fault method buffer reported by GSP-RM.
    pub fn reserve(tail: Dma<'a>, method_bytes: u32, window: u64) -> Result<(Self, Dma<'a>), Error> {
        Self::reserve_payload(tail, method_bytes, window, CopyPayload::seeded(0xb7))
    }

    /// Initialize both guard ranges and write the seeded pattern to the source.
    pub(crate) fn reserve_payload(tail: Dma<'a>, method_bytes: u32, window: u64, payload: CopyPayload)
        -> Result<(Self, Dma<'a>), Error>
    {
        if window == 0 || window >= 1 << 40 || window % copy_vm::WINDOW_BYTES != 0 {
            return Err(Error::Gsp("invalid copy DMA virtual window"));
        }
        let bus = tail.bus;
        let method_bytes = method_bytes as usize;
        let data_bytes = PAGE_COUNT * PAGE;
        let needed = method_bytes.checked_next_multiple_of(PAGE)
            .and_then(|size| size.checked_add(data_bytes))
            .ok_or(Error::Gsp("copy method buffer length overflow"))?;
        if bus == 0 || bus % PAGE as u64 != 0 || tail.cpu.as_ptr().align_offset(4) != 0
            || method_bytes == 0 || !bus.checked_add(tail.len() as u64).is_some_and(|end| end <= DMA_LIMIT)
        {
            return Err(Error::Gsp("invalid coherent copy DMA range"));
        }
        if tail.len() < needed {
            return Err(Error::BufferTooSmall { need: needed, have: tail.len() });
        }
        let (data, rest) = tail.cpu.split_at_mut(data_bytes);
        let (method_pages, unused) = rest.split_at_mut(needed - data_bytes);
        data.fill(0);
        method_pages.fill(0);
        data[Page::Source.offset()..Page::Source.offset() + PAGE].fill(SOURCE_GUARD);
        data[Page::Destination.offset()..Page::Destination.offset() + PAGE].fill(DESTINATION_GUARD);
        for (i, byte) in data[payload.range()].iter_mut().enumerate() { *byte = pattern(i, payload.seed); }
        let method = Dma::new(&mut method_pages[..method_bytes], bus + data_bytes as u64);
        Ok((Self { data: Dma::new(data, bus), method, window, payload }, Dma::new(unused, bus + needed as u64)))
    }

    pub fn method_range(&self) -> Range<u64> {
        self.method.bus..self.method.bus + self.method.len() as u64
    }

    pub fn page_va(&self, page: Page) -> u64 { self.window + page.offset() as u64 }

    pub fn mappings(&self) -> [copy_vm::Mapping; PAGE_COUNT] {
        [Page::Source, Page::Destination, Page::Fence, Page::Ring, Page::Push].map(|page| {
            let bus = self.data.bus + page.offset() as u64;
            let access = match page {
                Page::Destination | Page::Fence => pte::Access::ReadWrite,
                _ => pte::Access::ReadOnly,
            };
            copy_vm::Mapping { va: self.page_va(page), aperture: pte::Aperture::CoherentSystem,
                               backing: bus..bus + PAGE as u64, page: bus, access }
        })
    }

    pub(crate) fn transfer_bytes(&self) -> u32 {
        self.payload.bytes as u32
    }

    pub fn transfer_addresses(&self) -> (u64, u64, u64) {
        (self.page_va(Page::Source) + DATA_OFFSET as u64,
         self.page_va(Page::Destination) + DATA_OFFSET as u64, self.page_va(Page::Fence))
    }

    pub(crate) fn terminal_fence_address(&self) -> u64 {
        self.page_va(Page::Fence) + TERMINAL_FENCE_OFFSET as u64
    }

    /// # Safety
    /// The terminal fence was zero at launch and only this copy's terminal packet
    /// can write it.
    pub(crate) unsafe fn terminal_fence_reached(&self, token: u32) -> bool {
        let offset = Page::Fence.offset() + TERMINAL_FENCE_OFFSET;
        // reserve checked alignment and this is the second word of the fence page.
        let ptr = unsafe { self.data.cpu.as_ptr().add(offset).cast::<u32>() };
        if token == 0 || u32::from_le(unsafe { ptr.read_volatile() }) != token {
            return false;
        }
        fence(Ordering::Acquire);
        true
    }

    pub(crate) fn fence_words(&self) -> (u32, u32) {
        let ptr = unsafe { self.data.cpu.as_ptr().add(Page::Fence.offset()).cast::<u32>() };
        let first = u32::from_le(unsafe { ptr.read_volatile() });
        let terminal = u32::from_le(unsafe { ptr.add(1).read_volatile() });
        (first, terminal)
    }

    /// Reuse these private pages only after the prior terminal fence, copy
    /// fence, FIFO consumption, and byte guards were all verified. The new
    /// source seed and zeroed fence words distinguish a second execution from
    /// stale data left by the first one.
    ///
    /// # Safety
    /// The previous GPU submission must be complete. No other producer may
    /// access the source, destination, fence, or push page until publication.
    pub(crate) unsafe fn rearm_after_completion(&mut self, seed: u8) -> Result<(), Error> {
        if seed == self.payload.seed {
            return Err(Error::Gsp("second copy requires a new source seed"));
        }
        self.payload.seed = seed;
        let range = self.payload.range();
        let source = Page::Source.offset();
        let destination = Page::Destination.offset();
        self.data.cpu[source..source + PAGE].fill(SOURCE_GUARD);
        self.data.cpu[destination..destination + PAGE].fill(DESTINATION_GUARD);
        for (i, byte) in self.data.cpu[source + range.start..source + range.end]
            .iter_mut().enumerate()
        {
            *byte = pattern(i, seed);
        }
        let fence_ptr = unsafe {
            self.data.cpu.as_mut_ptr().add(Page::Fence.offset()).cast::<u32>()
        };
        unsafe {
            fence_ptr.write_volatile(0);
            fence_ptr.add(1).write_volatile(0);
        }
        fence(Ordering::SeqCst);
        Ok(())
    }

    pub(crate) fn ring_entry_at(&self, index: u32) -> u64 {
        assert!((index as usize) < PAGE / size_of::<u64>());
        // The CPU mapping is only guaranteed to be four-byte aligned.
        // GPFIFO entries are two little-endian dwords and only the CPU writes them.
        let ptr = unsafe {
            self.data.cpu.as_ptr().add(Page::Ring.offset() + index as usize * size_of::<u64>())
                .cast::<u32>()
        };
        let low = u32::from_le(unsafe { ptr.read_volatile() });
        let high = u32::from_le(unsafe { ptr.add(1).read_volatile() });
        u64::from(low) | (u64::from(high) << 32)
    }

    /// # Safety
    /// No GPU access to this CPU-mutated page may be in flight. Use the Ring
    /// backend's barriers for publication after preparing the packet.
    pub unsafe fn page_mut(&mut self, page: Page) -> &mut [u8] {
        let offset = page.offset();
        &mut self.data.cpu[offset..offset + PAGE]
    }

    /// Observe one fresh, nonzero completion token followed by the complete
    /// source and destination pages. The latter detects out-of-range writes.
    ///
    /// # Safety
    /// The GPU owns the in-flight destination, the fence was zero at launch,
    /// and no other work can write these pages before or after this token.
    pub unsafe fn verify(&self, token: u32) -> Verification {
        let addr = self.data.cpu.as_ptr();
        let fence_ptr = unsafe { addr.add(Page::Fence.offset()).cast::<u32>() };
        // reserve checked the base alignment, and the fence is at a page boundary.
        if token == 0 || u32::from_le(unsafe { fence_ptr.read_volatile() }) != token {
            return Verification::Pending;
        }
        fence(Ordering::Acquire);
        let range = self.payload.range();
        for offset in 0..PAGE {
            let src = unsafe { addr.add(Page::Source.offset() + offset).read_volatile() };
            let dst = unsafe { addr.add(Page::Destination.offset() + offset).read_volatile() };
            if range.contains(&offset) {
                let expected = pattern(offset - DATA_OFFSET, self.payload.seed);
                if src != expected || dst != expected { return Verification::DataMismatch; }
            } else if src != SOURCE_GUARD || dst != DESTINATION_GUARD {
                return Verification::GuardChanged;
            }
        }
        Verification::Complete
    }
}

fn pattern(index: usize, seed: u8) -> u8 {
    // Include the upper offset bits to detect a misplaced 256-byte block.
    (index as u8).wrapping_mul(53) ^ (index >> 8) as u8 ^ seed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_size_keeps_both_guards() {
        assert!(CopyPayload::new(0, 0).is_none());
        assert_eq!(CopyPayload::new(1, 0).unwrap().range(), DATA_OFFSET..DATA_OFFSET + 1);
        assert_eq!(CopyPayload::new(MAX_COPY_BYTES, 0).unwrap().range(), DATA_OFFSET..PAGE - DATA_OFFSET);
        assert!(CopyPayload::new(MAX_COPY_BYTES + 1, 0).is_none());
        assert!(CopyPayload::new(usize::MAX, 0).is_none());
        assert_ne!(pattern(0, 0), pattern(256, 0));
    }

    #[test]
    fn two_distinct_seeded_payloads_only_match_their_own_backing() {
        let bus = 0x5000_0000;
        let mut arena = [0xcc; 12 * PAGE];
        let (mut first, rest) = SmokeDma::reserve_payload(Dma::new(&mut arena, bus), PAGE as u32, 0x40_0000, CopyPayload::seeded(0x35)).unwrap();
        let (mut second, rest) = SmokeDma::reserve_payload(rest, PAGE as u32, 0x60_0000, CopyPayload::seeded(0xca)).unwrap();
        assert!(rest.is_empty());
        let mut first_bytes = [0; COPY_BYTES];
        first_bytes.copy_from_slice(&unsafe { first.page_mut(Page::Source) }[DATA_OFFSET..DATA_OFFSET + COPY_BYTES]);
        for copy in [&mut first, &mut second] {
            unsafe {
                copy.page_mut(Page::Fence)[..4].copy_from_slice(&1u32.to_le_bytes());
                copy.page_mut(Page::Destination)[DATA_OFFSET..DATA_OFFSET + COPY_BYTES].copy_from_slice(&first_bytes);
            }
        }
        assert_eq!(unsafe { first.verify(1) }, Verification::Complete);
        assert_eq!(unsafe { second.verify(1) }, Verification::DataMismatch);
        assert_eq!(second.mappings()[0].page - first.mappings()[0].page, 6 * PAGE as u64);
    }

    #[test]
    fn completed_pages_rearm_with_new_seed_and_zero_fences() {
        #[repr(align(8))]
        struct Arena([u8; 6 * PAGE + 4]);
        let mut arena = Arena([0; 6 * PAGE + 4]);
        let dma_bytes = &mut arena.0[4..];
        assert_eq!(dma_bytes.as_ptr().align_offset(8), 4);
        let (mut dma, _) = SmokeDma::reserve_payload(
            Dma::new(dma_bytes, 0x5000_0000), PAGE as u32, 0x40_0000,
            CopyPayload::seeded(0x35),
        ).unwrap();
        let source = unsafe { dma.page_mut(Page::Source) }[DATA_OFFSET..DATA_OFFSET + COPY_BYTES].to_vec();
        unsafe {
            dma.page_mut(Page::Destination)[DATA_OFFSET..DATA_OFFSET + COPY_BYTES]
                .copy_from_slice(&source);
            dma.page_mut(Page::Fence)[..8].copy_from_slice(&[1, 0, 0, 0, 2, 0, 0, 0]);
        }
        assert_eq!(unsafe { dma.verify(1) }, Verification::Complete);
        assert!(unsafe { dma.rearm_after_completion(0x35) }.is_err());
        assert_eq!(unsafe { dma.rearm_after_completion(0xca) }, Ok(()));
        assert_eq!(dma.fence_words(), (0, 0));
        assert_eq!(unsafe { dma.verify(3) }, Verification::Pending);
        unsafe { dma.page_mut(Page::Ring)[8..16].copy_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes()) };
        assert_eq!(dma.ring_entry_at(1), 0x1122_3344_5566_7788);
        let second = unsafe { dma.page_mut(Page::Source) }[DATA_OFFSET..DATA_OFFSET + COPY_BYTES].to_vec();
        assert_ne!(source, second);
        unsafe {
            dma.page_mut(Page::Destination)[DATA_OFFSET..DATA_OFFSET + COPY_BYTES]
                .copy_from_slice(&second);
            dma.page_mut(Page::Fence)[..8].copy_from_slice(&[3, 0, 0, 0, 4, 0, 0, 0]);
        }
        assert_eq!(unsafe { dma.verify(3) }, Verification::Complete);
    }
}
