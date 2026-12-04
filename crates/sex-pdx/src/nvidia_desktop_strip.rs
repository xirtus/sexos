// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Bounded desktop capture over two CPU-only BOOT grants. PD53 requests
//! a frame in the reverse-direction ack page. PD1 publishes up to 32 rows
//! at a time; PD53 acknowledges only after copying them into private memory.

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
pub const DATA_BYTES: u64 = 256 * 1024;
pub const ACK_BYTES: u64 = 4096;
pub const DATA_OFFSET: usize = 4096;
pub const MAX_WIDTH: usize = 1920;
pub const MAX_HEIGHT: usize = 1080;
pub const MAX_ROWS: usize = 32;
pub const MAX_PIXELS: usize = MAX_WIDTH * MAX_ROWS;
pub const FRAME_PIXELS: usize = MAX_WIDTH * MAX_HEIGHT;
pub const DISPLAY_FRAME_SLOT: u64 = 1018;
pub const DISPLAY_FRAME_REGION_ID: u32 = 0x440c;
pub const FRAME_BYTES: u64 = (FRAME_PIXELS * core::mem::size_of::<u32>()) as u64;
const _: () = assert!(FRAME_BYTES % 4096 == 0);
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

const MAGIC: u32 = 0x4453_5452; // DSTR
const _: () = assert!(DATA_OFFSET + MAX_PIXELS * 4 <= DATA_BYTES as usize);
const _: () = assert!(core::mem::size_of::<Header>() <= DATA_OFFSET);

#[repr(C)]
struct Header {
    sequence: AtomicU64,
    magic: u32,
    width: u32,
    height: u32,
    first_row: u32,
    rows: u32,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strip {
    pub sequence: u64,
    pub generation: u64,
    pub width: usize,
    pub height: usize,
    pub first_row: usize,
    pub rows: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishError {
    Busy,
    Invalid,
    Exhausted,
}

pub struct Producer {
    data: *mut u8,
    ack: *const AtomicU64,
}
pub struct Consumer {
    data: *const u8,
    ack: *mut AtomicU64,
}

fn valid(width: usize, height: usize, first: usize, rows: usize, pixels: usize) -> bool {
    width > 0
        && width <= MAX_WIDTH
        && height > 0
        && height <= MAX_HEIGHT
        && rows > 0
        && rows <= MAX_ROWS
        && first.checked_add(rows).is_some_and(|end| end <= height)
        && width.checked_mul(rows) == Some(pixels)
}

impl Producer {
    /// # Safety
    /// `data` is a writable, 8-byte aligned DATA_BYTES mapping exclusive to
    /// Display; `ack` is a readable, 8-byte aligned ACK_BYTES mapping. Both
    /// stay mapped for this object's lifetime and are zeroed at BOOT.
    pub unsafe fn at(data: *mut u8, ack: *const u8) -> Self {
        Self {
            data,
            ack: ack.cast(),
        }
    }

    #[cfg(target_os = "none")]
    pub fn open() -> Option<Self> {
        use crate::memory_region::{QUERY_VIEW, READ, WRITE};
        let data =
            crate::memory_region_full_view(DISPLAY_DATA_SLOT, QUERY_VIEW | READ | WRITE).ok()?;
        let ack = crate::memory_region_full_view(DISPLAY_ACK_SLOT, QUERY_VIEW | READ).ok()?;
        if data.region_id != DATA_REGION_ID
            || ack.region_id != ACK_REGION_ID
            || data.dma_address.is_some()
            || ack.dma_address.is_some()
            || data.length < DATA_BYTES
            || ack.length < ACK_BYTES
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

    pub fn snapshot_request(&self) -> u64 {
        // 0 = idle, 1 = initial snapshot, 2 = a single refresh.
        unsafe { &*self.ack.add(1) }.load(Ordering::Acquire)
    }

    pub fn publish(
        &self,
        generation: u64,
        width: usize,
        height: usize,
        first_row: usize,
        rows: usize,
        pixels: &[u32],
    ) -> Result<u64, PublishError> {
        if generation == 0 || !valid(width, height, first_row, rows, pixels.len()) {
            return Err(PublishError::Invalid);
        }
        let head = self.data as *mut Header;
        let sequence = unsafe { &*ptr::addr_of!((*head).sequence) };
        let current = sequence.load(Ordering::Acquire);
        if current == u64::MAX {
            return Err(PublishError::Exhausted);
        }
        if unsafe { &*self.ack }.load(Ordering::Acquire) != current {
            return Err(PublishError::Busy);
        }
        // The reader cannot access a new strip until sequence is published.
        unsafe {
            ptr::addr_of_mut!((*head).magic).write(MAGIC);
            ptr::addr_of_mut!((*head).width).write(width as u32);
            ptr::addr_of_mut!((*head).height).write(height as u32);
            ptr::addr_of_mut!((*head).first_row).write(first_row as u32);
            ptr::addr_of_mut!((*head).rows).write(rows as u32);
            ptr::addr_of_mut!((*head).generation).write(generation);
        }
        unsafe {
            ptr::copy_nonoverlapping(
                pixels.as_ptr(),
                self.data.add(DATA_OFFSET).cast::<u32>(),
                pixels.len(),
            );
        }
        let next = current + 1;
        sequence.store(next, Ordering::Release);
        Ok(next)
    }
}

impl Consumer {
    /// # Safety
    /// `data` is a readable, 8-byte aligned DATA_BYTES mapping; `ack` is a
    /// writable, 8-byte aligned ACK_BYTES mapping. Both remain mapped and
    /// refer to the same BOOT bank as the producer.
    pub unsafe fn at(data: *const u8, ack: *mut u8) -> Self {
        Self {
            data,
            ack: ack.cast(),
        }
    }

    #[cfg(target_os = "none")]
    pub fn open() -> Option<Self> {
        use crate::memory_region::{QUERY_VIEW, READ, WRITE};
        let data = crate::memory_region_full_view(GPU_DATA_SLOT, QUERY_VIEW | READ).ok()?;
        let ack = crate::memory_region_full_view(GPU_ACK_SLOT, QUERY_VIEW | READ | WRITE).ok()?;
        if data.region_id != DATA_REGION_ID
            || ack.region_id != ACK_REGION_ID
            || data.dma_address.is_some()
            || ack.dma_address.is_some()
            || data.length < DATA_BYTES
            || ack.length < ACK_BYTES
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

    /// Request a committed front from PD1 using word one of the ack page.
    pub fn request_snapshot(&self) -> bool {
        unsafe { &*self.ack.add(1) }
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Called by the same consumer after it has accepted and staged all rows
    /// of the first image. A duplicate request cannot restart the publisher.
    pub fn request_refresh(&self) -> bool {
        self.request_after(1)
    }

    /// Advance exactly the request whose final strip this consumer accepted.
    /// A replay, skipped request, or exhausted counter leaves the bank intact.
    pub fn request_after(&self, completed: u64) -> bool {
        let Some(next) = completed.checked_add(1) else { return false };
        completed != 0 && unsafe { &*self.ack.add(1) }
            .compare_exchange(completed, next, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Copy the strip into caller-owned CPU memory before acknowledging it.
    pub fn take(&self, output: &mut [u32]) -> Option<Strip> {
        let head = self.data as *const Header;
        let sequence = unsafe { &*ptr::addr_of!((*head).sequence) }.load(Ordering::Acquire);
        if sequence == 0 || sequence == unsafe { &*self.ack }.load(Ordering::Acquire) {
            return None;
        }
        let (magic, generation, width, height, first_row, rows) = unsafe {
            (
                ptr::addr_of!((*head).magic).read(),
                ptr::addr_of!((*head).generation).read(),
                ptr::addr_of!((*head).width).read() as usize,
                ptr::addr_of!((*head).height).read() as usize,
                ptr::addr_of!((*head).first_row).read() as usize,
                ptr::addr_of!((*head).rows).read() as usize,
            )
        };
        let count = width.checked_mul(rows)?;
        if magic != MAGIC
            || generation == 0
            || !valid(width, height, first_row, rows, count)
            || output.len() < count
        {
            return None;
        }
        unsafe {
            ptr::copy_nonoverlapping(
                self.data.add(DATA_OFFSET).cast::<u32>(),
                output.as_mut_ptr(),
                count,
            );
        }
        let strip = Strip {
            sequence,
            generation,
            width,
            height,
            first_row,
            rows,
        };
        unsafe { &*self.ack }.store(sequence, Ordering::Release);
        Some(strip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;

    #[test]
    fn bounded_round_trip_and_backpressure() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let pixels = vec![0x1122_3344; 1920 * 32];
        assert_eq!(producer.publish(7, 1920, 1080, 64, 32, &pixels), Ok(1));
        assert_eq!(
            producer.publish(7, 1920, 1080, 96, 32, &pixels),
            Err(PublishError::Busy)
        );
        let mut output = vec![0; MAX_PIXELS];
        assert_eq!(
            consumer.take(&mut output),
            Some(Strip {
                sequence: 1,
                generation: 7,
                width: 1920,
                height: 1080,
                first_row: 64,
                rows: 32
            })
        );
        assert_eq!(&output[..pixels.len()], &pixels);
        assert_eq!(consumer.take(&mut output), None);
        assert_eq!(producer.publish(7, 1920, 1080, 96, 32, &pixels), Ok(2));
    }

    #[test]
    fn bad_shapes_do_not_publish_or_ack() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        assert_eq!(
            producer.publish(1, 1920, 1080, 1070, 32, &vec![1; MAX_PIXELS]),
            Err(PublishError::Invalid)
        );
        assert_eq!(
            producer.publish(1, 1921, 1080, 0, 1, &vec![1; 1921]),
            Err(PublishError::Invalid)
        );
        assert_eq!(
            producer.publish(1, 1920, 1080, 0, 33, &vec![1; 1920 * 33]),
            Err(PublishError::Invalid)
        );
        assert_eq!(consumer.take(&mut vec![0; MAX_PIXELS]), None);
        assert_eq!(producer.publish(1, 2, 2, 0, 1, &[1, 2]), Ok(1));
        assert_eq!(consumer.take(&mut []), None); // no acknowledgment without a complete copy
        assert_eq!(
            producer.publish(1, 2, 2, 1, 1, &[3, 4]),
            Err(PublishError::Busy)
        );
    }

    #[test]
    fn corrupt_header_is_not_acknowledged() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        assert_eq!(producer.publish(4, 2, 2, 0, 1, &[11, 22]), Ok(1));
        unsafe {
            ptr::addr_of_mut!((*(data.as_mut_ptr() as *mut Header)).rows).write(33);
        }
        assert_eq!(consumer.take(&mut [0; 2]), None);
        assert_eq!(ack[0], 0);
        assert_eq!(
            producer.publish(4, 2, 2, 1, 1, &[33, 44]),
            Err(PublishError::Busy)
        );
    }
}
