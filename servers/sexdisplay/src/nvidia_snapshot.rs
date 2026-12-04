// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in desktop capture for the bounded NVIDIA HDMI diagnostic.
//! A private copy of one published Intel front survives later repaints while
//! its rows are sent through the CPU-only BOOT bank.

use sex_pdx::nvidia_desktop_strip::{
    hash_opaque_pixels, Producer, PublishError, FRAME_PIXELS, HASH_SEED, MAX_HEIGHT,
    MAX_ROWS, MAX_WIDTH,
};

/// Intel's successful hardware-plane position and its opaque ARGB sprite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaneCursor {
    pub x: usize,
    pub y: usize,
    pub scale: usize,
    pub bitmap: &'static [u8; 16],
    pub color: u32,
}

impl PlaneCursor {
    fn draw(self, front: &mut [u32], width: usize, height: usize) {
        if !(1..=4).contains(&self.scale) { return; }
        let rows = height.saturating_sub(self.y).min(16 * self.scale);
        let cols = width.saturating_sub(self.x).min(8 * self.scale);
        for row in 0..rows {
            let bits = self.bitmap[row / self.scale];
            for col in 0..cols {
                if bits & (0x80 >> (col / self.scale)) != 0 {
                    front[(self.y + row) * width + self.x + col] = self.color | 0xff00_0000;
                }
            }
        }
    }
}

pub struct SnapshotPublisher<'a> {
    bank: Producer,
    snapshot: &'a mut [u32; FRAME_PIXELS],
    generation: u64,
    next_row: usize,
    hash: u64,
    request: u64,
    last_candidate: Option<(u64, Option<PlaneCursor>)>,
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
        Self { bank, snapshot, generation: 0, next_row: 0, hash: HASH_SEED, request: 0, last_candidate: None }
    }

    /// Called with a completed receipt before the display loop can select a
    /// later candidate. The absence of an overlay means primary pixels only.
    pub fn captured_plane(&self) -> Option<(usize, usize, usize)> {
        self.last_candidate.and_then(|(_, cursor)| cursor).map(|c| (c.x, c.y, c.scale))
    }

    /// Copy one published front at the consumer's request. Later Intel frames
    /// may repaint either original span while this private copy drains.
    pub fn step(&mut self, generation: u64, last_damage: u64, width: usize, height: usize, pixels: &[u32], cursor: Option<PlaneCursor>)
        -> Option<(u64, u64)> {
        if self.request == 0 || self.next_row == MAX_HEIGHT {
            let requested = self.bank.snapshot_request();
            if self.request.checked_add(1) != Some(requested) || generation == 0
                || width != MAX_WIDTH || height != MAX_HEIGHT || pixels.len() != FRAME_PIXELS
                || self.last_candidate == Some((last_damage, cursor)) {
                return None;
            }
            self.snapshot.copy_from_slice(pixels);
            if let Some(plane) = cursor {
                plane.draw(self.snapshot, width, height);
            }
            self.last_candidate = Some((last_damage, cursor));
            // Full repaints and cursor clips can produce the same pixels.
            // Keep the request pending until there is something new to show.
            if requested > 1 && hash_opaque_pixels(HASH_SEED, self.snapshot) == self.hash {
                self.snapshot.fill(0);
                return None;
            }
            self.request = requested;
            self.generation = generation;
            self.next_row = 0;
            self.hash = HASH_SEED;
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
                    return Some((self.generation, self.hash));
                }
            }
            Err(PublishError::Busy) => {}
            Err(PublishError::Invalid | PublishError::Exhausted) => {
                self.snapshot.fill(0);
                self.request = u64::MAX;
                self.next_row = MAX_HEIGHT;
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
    fn refresh_freezes_plane_motion_at_same_generation_and_clips_at_edges() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let mut storage = vec![0; FRAME_PIXELS];
        let mut publisher = SnapshotPublisher::new(producer, storage.as_mut_slice().try_into().unwrap());
        let front = vec![0x00441122; FRAME_PIXELS];
        let mut strip = vec![0; MAX_PIXELS];
        let initial = PlaneCursor { x: 1, y: 1, scale: 2, color: 0xffffff, bitmap: &[0x80; 16] };
        let moved = PlaneCursor { x: MAX_WIDTH-1, y: MAX_HEIGHT-1, ..initial };
        consumer.request_snapshot();
        let mut hashes = [0; 3];
        for (index, cursor) in [initial, moved, initial].into_iter().enumerate() {
            if index == 1 {
                assert!(consumer.request_refresh());
                assert!(!consumer.request_refresh());
                assert!(!consumer.request_snapshot());
                // Empty publication and a forced, identical full repaint.
                for damage in [4, 5] {
                    assert_eq!(publisher.step(5, damage, MAX_WIDTH, MAX_HEIGHT, &front, Some(initial)), None);
                    assert!(consumer.take(&mut strip).is_none());
                }
            }
            if index == 2 {
                assert!(consumer.request_after(2));
                assert!(!consumer.request_after(2));
                assert!(!consumer.request_after(u64::MAX));
            }
            let mut expected = front.clone();
            cursor.draw(&mut expected, MAX_WIDTH, MAX_HEIGHT);
            hashes[index] = hash_opaque_pixels(HASH_SEED, &expected);
            for row in (0..MAX_HEIGHT).step_by(MAX_ROWS) {
                let plane_now = if row == 0 { Some(cursor) } else { None };
                let result = publisher.step(5, 5, MAX_WIDTH, MAX_HEIGHT, &front, plane_now);
                let receipt = consumer.take(&mut strip).unwrap();
                assert_eq!((receipt.generation, receipt.first_row), (5, row));
                let count = receipt.rows * MAX_WIDTH;
                assert_eq!(&strip[..count], &expected[row*MAX_WIDTH..row*MAX_WIDTH+count]);
                assert_eq!(result, (row+receipt.rows == MAX_HEIGHT).then_some((5, hashes[index])));
            }
            assert_eq!(publisher.captured_plane(), Some((cursor.x, cursor.y, cursor.scale)));
            assert_eq!(expected[cursor.y*MAX_WIDTH+cursor.x], 0xffff_ffff);
            assert_eq!(expected[0], front[0]);
        }
        assert_ne!(hashes[0], hashes[1]);
        assert_eq!(hashes[0], hashes[2]);
        assert!(front.iter().all(|&pixel| pixel == 0x00441122));
        assert!(storage.iter().all(|&pixel| pixel == 0));
    }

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
        assert_eq!(snapshot.step(10, 10, MAX_WIDTH, MAX_HEIGHT, &front, None), None);
        assert!(consumer.take(&mut received).is_none());
        consumer.request_snapshot();
        assert_eq!(snapshot.step(11, 11, MAX_WIDTH, MAX_HEIGHT, &front, None), None);
        let expected_hash = hash_opaque_pixels(HASH_SEED, &front);
        front.fill(0xffffff);
        let mut finished = None;
        for first_row in (0..MAX_HEIGHT).step_by(MAX_ROWS) {
            snapshot.step(12, 12, MAX_WIDTH, MAX_HEIGHT, &front, None); // producer may be busy
            let strip = consumer.take(&mut received).unwrap();
            let rows = (MAX_HEIGHT - first_row).min(MAX_ROWS);
            assert_eq!((strip.generation, strip.first_row, strip.rows), (11, first_row, rows));
            for (i, &pixel) in received[..MAX_WIDTH * rows].iter().enumerate() {
                assert_eq!(pixel, (first_row * MAX_WIDTH + i) as u32);
            }
            if let Some(result) = snapshot.step(13, 13, MAX_WIDTH, MAX_HEIGHT, &front, None) {
                finished = Some(result);
            }
        }
        assert_eq!(finished, Some((11, expected_hash)));
        assert!(consumer.take(&mut received).is_none());
        assert!(storage.iter().all(|&p| p == 0));
    }
}
