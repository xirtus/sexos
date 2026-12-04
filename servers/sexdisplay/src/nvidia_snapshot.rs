// SPDX-License-Identifier: GPL-3.0-only
//! Opt-in desktop capture for the bounded NVIDIA HDMI diagnostic.
//! The CPU-only BOOT bank freezes an Intel front across later repaints.

use sex_pdx::nvidia_desktop_strip::{
    hash_opaque_pixels, Frame, Producer, FRAME_PIXELS, HASH_SEED, MAX_HEIGHT, MAX_WIDTH,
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
        if !(1..=4).contains(&self.scale) {
            return;
        }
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

pub struct SnapshotPublisher {
    bank: Producer,
    last_hash: Option<u64>,
    last_candidate: Option<(u64, Option<PlaneCursor>)>,
}

impl SnapshotPublisher {
    /// # Safety
    /// Call once from the sole display loop that publishes the BOOT frame.
    #[cfg(target_os = "none")]
    pub unsafe fn open() -> Option<Self> {
        Some(Self::new(unsafe { Producer::open() }?))
    }

    fn new(bank: Producer) -> Self {
        Self {
            bank,
            last_hash: None,
            last_candidate: None,
        }
    }

    /// The absence of an overlay means primary pixels only.
    pub fn captured_plane(&self) -> Option<(usize, usize, usize)> {
        self.last_candidate
            .and_then(|(_, cursor)| cursor)
            .map(|c| (c.x, c.y, c.scale))
    }

    pub fn step(
        &mut self,
        generation: u64,
        last_damage: u64,
        width: usize,
        height: usize,
        pixels: &[u32],
        cursor: Option<PlaneCursor>,
        ticks: impl Fn() -> u64,
    ) -> Option<(u64, Frame)> {
        let request = self.bank.pending_request()?;
        let candidate = (last_damage, cursor);
        if generation == 0
            || width != MAX_WIDTH
            || height != MAX_HEIGHT
            || pixels.len() != FRAME_PIXELS
            || self.last_candidate == Some(candidate)
        {
            return None;
        }
        self.last_candidate = Some(candidate);
        let last_hash = self.last_hash;
        let frame = self.bank.publish(request, |snapshot| {
            let capture_ticks = ticks();
            snapshot.copy_from_slice(pixels);
            if let Some(plane) = cursor {
                plane.draw(snapshot, width, height);
            }
            let hash = hash_opaque_pixels(HASH_SEED, snapshot);
            if last_hash == Some(hash) {
                // A forced repaint may reproduce the current HDMI pixels.
                return None;
            }
            Some(Frame {
                generation,
                hash,
                capture_ticks,
                published_ticks: ticks(),
            })
        })?;
        self.last_hash = Some(frame.hash);
        Some((request, frame))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use sex_pdx::nvidia_desktop_strip::{Consumer, ACK_BYTES, DATA_BYTES};
    use std::vec;

    #[test]
    fn refresh_freezes_plane_motion_at_same_generation_and_clips_at_edges() {
        let mut data = vec![0u64; DATA_BYTES as usize / 8];
        let mut ack = vec![0u64; ACK_BYTES as usize / 8];
        let producer = unsafe { Producer::at(data.as_mut_ptr().cast(), ack.as_ptr().cast()) };
        let mut consumer = unsafe { Consumer::at(data.as_ptr().cast(), ack.as_mut_ptr().cast()) };
        let mut publisher = SnapshotPublisher::new(producer);
        let mut front = vec![0x00441122; FRAME_PIXELS];
        let initial = PlaneCursor {
            x: 1,
            y: 1,
            scale: 2,
            color: 0xffffff,
            bitmap: &[0x80; 16],
        };
        let moved = PlaneCursor {
            x: MAX_WIDTH - 1,
            y: MAX_HEIGHT - 1,
            ..initial
        };
        let mut hashes = [0; 3];
        for (index, cursor) in [initial, moved, initial].into_iter().enumerate() {
            let request = consumer.request_after(index as u64).unwrap();
            if index == 1 {
                // An empty publication and a forced, identical full repaint.
                for damage in [4, 5] {
                    assert_eq!(
                        publisher.step(
                            5,
                            damage,
                            MAX_WIDTH,
                            MAX_HEIGHT,
                            &front,
                            Some(initial),
                            || 0
                        ),
                        None
                    );
                    assert_eq!(consumer.consume(request, |_, _| Ok::<_, ()>(())), Ok(None));
                }
            }
            let mut expected = front.clone();
            cursor.draw(&mut expected, MAX_WIDTH, MAX_HEIGHT);
            hashes[index] = hash_opaque_pixels(HASH_SEED, &expected);
            let (_, frame) = publisher
                .step(5, 5, MAX_WIDTH, MAX_HEIGHT, &front, Some(cursor), || 11)
                .unwrap();
            assert_eq!(
                (
                    frame.generation,
                    frame.hash,
                    frame.capture_ticks,
                    frame.published_ticks
                ),
                (5, hashes[index], 11, 11)
            );
            assert_eq!(
                publisher.captured_plane(),
                Some((cursor.x, cursor.y, cursor.scale))
            );
            assert_eq!(front[cursor.y * MAX_WIDTH + cursor.x], 0x0044_1122);
            front.fill(0);
            assert_eq!(
                publisher.step(6, 6, MAX_WIDTH, MAX_HEIGHT, &front, None, || 12),
                None
            );
            consumer
                .consume(request, |receipt, captured| {
                    assert_eq!(receipt, frame);
                    assert_eq!(captured, expected);
                    assert_eq!(captured[cursor.y * MAX_WIDTH + cursor.x], 0xffff_ffff);
                    Ok::<_, ()>(())
                })
                .unwrap()
                .unwrap();
            front.fill(0x0044_1122);
        }
        assert_ne!(hashes[0], hashes[1]);
        assert_eq!(hashes[0], hashes[2]);
    }
}
