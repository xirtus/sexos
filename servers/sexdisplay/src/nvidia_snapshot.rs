// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in, nonblocking first desktop snapshot for the NVIDIA HDMI diagnostic.
//! A private copy of one published Intel front survives later repaints while
//! its rows are sent through the CPU-only BOOT bank.

use sex_pdx::nvidia_desktop_strip::{
    hash_opaque_pixels, Producer, PublishError, FRAME_PIXELS, HASH_SEED, MAX_HEIGHT,
    MAX_ROWS, MAX_WIDTH,
};

pub struct SnapshotPublisher<'a> {
    bank: Producer,
    snapshot: &'a mut [u32; FRAME_PIXELS],
    generation: u64,
    next_row: usize,
    hash: u64,
    complete: bool,
}

impl<'a> SnapshotPublisher<'a> {
    #[cfg(target_os = "none")]
    /// # Safety
    /// Resolve once in PD1's sole display loop. It must hold exclusive use of
    /// the private frame mapping for the lifetime of this publisher.
    pub unsafe fn open() -> Option<Self> {
        use sex_pdx::{memory_region::{QUERY_VIEW, READ, WRITE}, nvidia_desktop_strip as strip};
        let bank = Producer::open()?;
        let view = sex_pdx::memory_region_full_view(strip::DISPLAY_FRAME_SLOT,
            QUERY_VIEW | READ | WRITE).ok()?;
        if view.region_id != strip::DISPLAY_FRAME_REGION_ID || view.length != strip::FRAME_BYTES
            || view.dma_address.is_some() || view.virtual_address == 0 || view.virtual_address % 4096 != 0 {
            return None;
        }
        let snapshot = unsafe { &mut *(view.virtual_address as *mut [u32; FRAME_PIXELS]) };
        Some(Self::new(bank, snapshot))
    }

    fn new(bank: Producer, snapshot: &'a mut [u32; FRAME_PIXELS]) -> Self {
        Self { bank, snapshot, generation: 0, next_row: 0, hash: HASH_SEED, complete: false }
    }

    /// Copy one published front at the consumer's request. Later Intel frames
    /// may repaint either original span while this private copy drains.
    pub fn step(&mut self, generation: u64, width: usize, height: usize, pixels: &[u32])
        -> Option<(u64, u64)> {
        if self.complete { return None; }
        if self.generation == 0 {
            if !self.bank.snapshot_requested() || generation == 0 || width != MAX_WIDTH
                || height != MAX_HEIGHT || pixels.len() != FRAME_PIXELS {
                return None;
            }
            self.snapshot.copy_from_slice(pixels);
            self.generation = generation;
        }
        let rows = (MAX_HEIGHT - self.next_row).min(MAX_ROWS);
        let from = self.next_row * MAX_WIDTH;
        let strip = &mut self.snapshot[from..from + rows * MAX_WIDTH];
        match self.bank.publish(self.generation, MAX_WIDTH, MAX_HEIGHT, self.next_row, rows, strip) {
            Ok(_) => {
                self.hash = hash_opaque_pixels(self.hash, strip);
                strip.fill(0);
                self.next_row += rows;
                if self.next_row == MAX_HEIGHT {
                    self.complete = true;
                    return Some((self.generation, self.hash));
                }
            }
            Err(PublishError::Busy) => {}
            Err(PublishError::Invalid | PublishError::Exhausted) => {
                self.snapshot.fill(0);
                self.complete = true;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use sex_pdx::nvidia_desktop_strip::{Consumer, ACK_BYTES, DATA_BYTES, MAX_PIXELS};

    #[test]
    fn one_request_copies_one_front_across_repaints_and_backpressure() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let mut storage = vec![0; FRAME_PIXELS];
        let mut snapshot = SnapshotPublisher::new(producer, storage.as_mut_slice().try_into().unwrap());
        let mut front: std::vec::Vec<_> = (0..FRAME_PIXELS as u32).collect();
        let mut received = vec![0; MAX_PIXELS];
        assert_eq!(snapshot.step(10, MAX_WIDTH, MAX_HEIGHT, &front), None);
        assert!(consumer.take(&mut received).is_none());
        consumer.request_snapshot();
        assert_eq!(snapshot.step(11, MAX_WIDTH, MAX_HEIGHT, &front), None);
        let expected_hash = hash_opaque_pixels(HASH_SEED, &front);
        front.fill(0xffffff);
        let mut finished = None;
        for first_row in (0..MAX_HEIGHT).step_by(MAX_ROWS) {
            snapshot.step(12, MAX_WIDTH, MAX_HEIGHT, &front); // producer may be busy
            let strip = consumer.take(&mut received).unwrap();
            let rows = (MAX_HEIGHT - first_row).min(MAX_ROWS);
            assert_eq!((strip.generation, strip.first_row, strip.rows), (11, first_row, rows));
            for (i, &pixel) in received[..MAX_WIDTH * rows].iter().enumerate() {
                assert_eq!(pixel, (first_row * MAX_WIDTH + i) as u32);
            }
            if let Some(result) = snapshot.step(13, MAX_WIDTH, MAX_HEIGHT, &front) {
                finished = Some(result);
            }
        }
        assert_eq!(finished, Some((11, expected_hash)));
        assert!(consumer.take(&mut received).is_none());
        assert!(storage.iter().all(|&p| p == 0));
    }
}
