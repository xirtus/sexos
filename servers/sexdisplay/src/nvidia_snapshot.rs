// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in, nonblocking first desktop snapshot for the NVIDIA HDMI diagnostic.
//! The ordinary Intel publication owns the pixels; this only copies a strip
//! from its successfully published front frame into a CPU-only BOOT bank.

use sex_pdx::nvidia_desktop_strip::{Producer, PublishError};

pub struct SnapshotPublisher {
    bank: Producer,
    generation: u64,
    next_row: usize,
    complete: bool,
}

impl SnapshotPublisher {
    #[cfg(target_os = "none")]
    pub fn open() -> Option<Self> { Some(Self::new(Producer::open()?)) }

    fn new(bank: Producer) -> Self {
        Self { bank, generation: 0, next_row: 0, complete: false }
    }

    /// One publication attempt per display loop; a busy bank never delays
    /// Intel rendering. A changed front generation restarts at row zero.
    pub fn step(&mut self, generation: u64, width: usize, height: usize, pixels: &[u32]) {
        const W: usize = 1920;
        const H: usize = 1080;
        if width != W || height != H || pixels.len() != W * H || generation == 0 { return; }
        if self.generation != generation {
            self.generation = generation;
            self.next_row = 0;
            self.complete = false;
        }
        if self.complete { return; }
        let rows = (H - self.next_row).min(32);
        let from = self.next_row * W;
        let until = from + rows * W;
        match self.bank.publish(generation, W, H, self.next_row, rows, &pixels[from..until]) {
            Ok(_) => {
                self.next_row += rows;
                self.complete = self.next_row == H;
            }
            Err(PublishError::Busy) => {}
            Err(PublishError::Invalid | PublishError::Exhausted) => { self.complete = true; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec;
    use sex_pdx::nvidia_desktop_strip::{Consumer, ACK_BYTES, DATA_BYTES, MAX_PIXELS};

    #[test]
    fn publishes_only_acknowledged_ordered_strips_and_restarts_generation() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let mut snapshot = SnapshotPublisher::new(producer);
        let pixels = vec![0x0012_3456; 1920 * 1080];
        let mut received = vec![0; MAX_PIXELS];
        snapshot.step(11, 1920, 1080, &pixels);
        snapshot.step(11, 1920, 1080, &pixels);
        let first = consumer.take(&mut received).unwrap();
        assert_eq!((first.generation, first.first_row, first.rows), (11, 0, 32));
        snapshot.step(11, 1920, 1080, &pixels);
        let second = consumer.take(&mut received).unwrap();
        assert_eq!((second.generation, second.first_row, second.rows), (11, 32, 32));
        snapshot.step(12, 1920, 1080, &pixels);
        let restarted = consumer.take(&mut received).unwrap();
        assert_eq!((restarted.generation, restarted.first_row, restarted.rows), (12, 0, 32));
    }
}
