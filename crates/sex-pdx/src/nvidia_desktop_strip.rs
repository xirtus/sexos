// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! CPU-only desktop frame handoff. The producer publishes one immutable
//! snapshot per request. The GPU service consumes it in bounded upload strips.

use core::{
    ptr,
    sync::atomic::{AtomicU64, Ordering},
};

pub const DISPLAY_PD: u32 = 1;
pub const GPU_PD: u32 = crate::nvidia_gpu::GPU_PD;
pub const DISPLAY_DATA_SLOT: u64 = 1016;
pub const GPU_DATA_SLOT: u64 = 266;
pub const GPU_ACK_SLOT: u64 = 267;
pub const DISPLAY_ACK_SLOT: u64 = 1017;
pub const DATA_REGION_ID: u32 = 0x440a;
pub const ACK_REGION_ID: u32 = 0x440b;
pub const ACK_BYTES: u64 = 4096;
const DATA_OFFSET: usize = 4096;
pub const MAX_WIDTH: usize = 1920;
pub const MAX_HEIGHT: usize = 1080;
// One CE2 staging submission carries 64 rows. This halves the number of
// fenced uploads per 1080p frame while leaving the shared frame ABI intact.
pub const MAX_ROWS: usize = 64;
pub const FRAME_PIXELS: usize = MAX_WIDTH * MAX_HEIGHT;
pub const DATA_BYTES: u64 = (DATA_OFFSET + FRAME_PIXELS * size_of::<u32>()) as u64;
const _: () = assert!(DATA_BYTES % 4096 == 0);
pub const HASH_SEED: u64 = 0xcbf29ce484222325;

/// FNV-1a of the little-endian A8R8G8B8 bytes staged for scanout.
pub fn hash_opaque_pixels(mut hash: u64, pixels: &[u32]) -> u64 {
    for pixel in pixels {
        for byte in (pixel | 0xff00_0000).to_le_bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    hash
}

const MAGIC: u32 = 0x4453_4632; // DSF2, includes the retired-image strip mask
const _: () = assert!(size_of::<Header>() <= DATA_OFFSET);

#[repr(C)]
struct Header {
    sequence: AtomicU64,
    magic: u32,
    frame: Frame,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub generation: u64,
    /// Independent A/B qualification hash, cleared for steady-state frames.
    pub qualification_hash: u64,
    pub capture_ticks: u64,
    pub published_ticks: u64,
    /// Bit i certifies strip i matches the snapshot two requests earlier.
    pub retained_strips: u32,
}

pub struct Producer {
    data: *mut u8,
    ack: *const AtomicU64,
}
pub struct Consumer {
    data: *const u8,
    ack: *mut AtomicU64,
}

impl Producer {
    /// # Safety
    /// The mappings stay live and refer to the same initially zeroed BOOT
    /// bank. This is the sole producer of the aligned, writable DATA_BYTES
    /// mapping. The aligned ACK_BYTES mapping is read-only.
    pub unsafe fn at(data: *mut u8, ack: *const u8) -> Self {
        Self {
            data,
            ack: ack.cast(),
        }
    }

    /// # Safety
    /// PD1 must keep at most one producer of this BOOT frame live.
    #[cfg(target_os = "none")]
    pub unsafe fn open() -> Option<Self> {
        use crate::memory_region::{QUERY_VIEW, READ, WRITE};
        let data =
            crate::memory_region_full_view(DISPLAY_DATA_SLOT, QUERY_VIEW | READ | WRITE).ok()?;
        let ack = crate::memory_region_full_view(DISPLAY_ACK_SLOT, QUERY_VIEW | READ).ok()?;
        if data.region_id != DATA_REGION_ID
            || ack.region_id != ACK_REGION_ID
            || data.dma_address.is_some()
            || ack.dma_address.is_some()
            || data.length != DATA_BYTES
            || ack.length != ACK_BYTES
            || data.virtual_address == 0
            || ack.virtual_address == 0
        {
            return None;
        }
        Some(unsafe {
            Self::at(
                data.virtual_address as *mut u8,
                ack.virtual_address as *const u8,
            )
        })
    }

    pub fn pending_request(&self) -> Option<u64> {
        let header = self.data.cast::<Header>();
        let published = unsafe { &*ptr::addr_of!((*header).sequence) }.load(Ordering::Relaxed);
        let accepted = unsafe { &*self.ack }.load(Ordering::Acquire);
        let requested = unsafe { &*self.ack.add(1) }.load(Ordering::Acquire);
        (published == accepted && accepted.checked_add(1) == Some(requested)).then_some(requested)
    }

    /// Fill the sole writable snapshot only when a fresh request owns the bank.
    /// Returning no receipt leaves the request pending.
    pub fn publish(
        &mut self,
        request: u64,
        fill: impl FnOnce(&mut [u32]) -> Option<Frame>,
    ) -> Option<Frame> {
        if self.pending_request() != Some(request) {
            return None;
        }
        let header = self.data.cast::<Header>();
        let pixels = unsafe {
            core::slice::from_raw_parts_mut(self.data.add(DATA_OFFSET).cast(), FRAME_PIXELS)
        };
        let frame = fill(pixels).filter(|frame| frame.generation != 0)?;
        unsafe {
            ptr::addr_of_mut!((*header).magic).write(MAGIC);
            ptr::addr_of_mut!((*header).frame).write(frame);
            (&*ptr::addr_of!((*header).sequence)).store(request, Ordering::Release);
        }
        Some(frame)
    }
}

impl Consumer {
    /// # Safety
    /// The mappings stay live and refer to the same initially zeroed BOOT
    /// bank. This is the sole consumer. The aligned DATA_BYTES mapping is
    /// read-only. The aligned ACK_BYTES mapping is writable.
    pub unsafe fn at(data: *const u8, ack: *mut u8) -> Self {
        Self {
            data,
            ack: ack.cast(),
        }
    }

    /// # Safety
    /// PD53 must keep at most one consumer of this BOOT frame live.
    #[cfg(target_os = "none")]
    pub unsafe fn open() -> Option<Self> {
        use crate::memory_region::{QUERY_VIEW, READ, WRITE};
        let data = crate::memory_region_full_view(GPU_DATA_SLOT, QUERY_VIEW | READ).ok()?;
        let ack = crate::memory_region_full_view(GPU_ACK_SLOT, QUERY_VIEW | READ | WRITE).ok()?;
        if data.region_id != DATA_REGION_ID
            || ack.region_id != ACK_REGION_ID
            || data.dma_address.is_some()
            || ack.dma_address.is_some()
            || data.length != DATA_BYTES
            || ack.length != ACK_BYTES
            || data.virtual_address == 0
            || ack.virtual_address == 0
        {
            return None;
        }
        Some(unsafe {
            Self::at(
                data.virtual_address as *const u8,
                ack.virtual_address as *mut u8,
            )
        })
    }

    pub fn request_after(&mut self, completed: u64) -> Option<u64> {
        let next = completed.checked_add(1)?;
        if unsafe { &*self.ack }.load(Ordering::Acquire) != completed {
            return None;
        }
        unsafe { &*self.ack.add(1) }
            .compare_exchange(completed, next, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| next)
    }

    /// Hold the immutable frame through the whole upload. A failed upload
    /// leaves the frame pinned and prevents advancing the request counter.
    pub fn consume<T, E>(
        &mut self,
        request: u64,
        upload: impl FnOnce(Frame, &[u32]) -> Result<T, E>,
    ) -> Result<Option<T>, E> {
        let header = self.data.cast::<Header>();
        let accepted = unsafe { &*self.ack }.load(Ordering::Relaxed);
        let published = unsafe { &*ptr::addr_of!((*header).sequence) }.load(Ordering::Acquire);
        if accepted.checked_add(1) != Some(request) || published != request {
            return Ok(None);
        }
        let (magic, frame) = unsafe {
            (
                ptr::addr_of!((*header).magic).read(),
                ptr::addr_of!((*header).frame).read(),
            )
        };
        if magic != MAGIC || frame.generation == 0 {
            return Ok(None);
        }
        let pixels =
            unsafe { core::slice::from_raw_parts(self.data.add(DATA_OFFSET).cast(), FRAME_PIXELS) };
        let result = upload(frame, pixels)?;
        unsafe { &*self.ack }.store(request, Ordering::Release);
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn frame_stays_pinned_until_success_and_requests_cannot_skip() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let mut producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let mut consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let frame = Frame {
            generation: 7,
            qualification_hash: 99,
            capture_ticks: 42,
            retained_strips: 0,
            published_ticks: 43,
        };
        assert_eq!(producer.pending_request(), None);
        assert_eq!(consumer.request_after(1), None);
        assert_eq!(consumer.request_after(0), Some(1));
        assert_eq!(consumer.request_after(0), None);
        assert_eq!(producer.publish(1, |_| None), None);
        assert_eq!(producer.pending_request(), Some(1));
        assert_eq!(
            producer.publish(1, |pixels| {
                pixels.fill(17);
                Some(frame)
            }),
            Some(frame)
        );
        assert_eq!(producer.pending_request(), None);
        assert_eq!(consumer.request_after(1), None);
        assert_eq!(
            consumer.consume(1, |ready, pixels| {
                assert_eq!(ready, frame);
                assert!(pixels.iter().all(|pixel| *pixel == 17));
                assert_eq!(
                    producer.publish(1, |_| panic!("live frame was writable")),
                    None
                );
                Err::<(), _>(41)
            }),
            Err(41)
        );
        assert_eq!(consumer.request_after(1), None);
        assert_eq!(
            consumer.consume(1, |ready, _| Ok::<_, ()>(ready)),
            Ok(Some(frame))
        );
        assert_eq!(consumer.consume(1, |_, _| Ok::<_, ()>(())), Ok(None));
        assert_eq!(consumer.request_after(1), Some(2));
        assert_eq!(producer.pending_request(), Some(2));
    }
}
