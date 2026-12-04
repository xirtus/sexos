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

const OPAQUE: u32 = 0xff00_0000;

fn copy_opaque(dst: &mut [u32], src: &[u32]) -> u32 {
    let mut changes = 0;
    for (dst, &src) in dst.iter_mut().zip(src) {
        let pixel = src | OPAQUE;
        changes |= *dst ^ pixel;
        *dst = pixel;
    }
    changes
}

/// The mailbox holds the previous acknowledged image. Compare while replacing
/// it, using the exact opaque ARGB words PD53 will upload. Only cursor rows
/// need the sprite test, including when a move exposes old cursor pixels.
fn copy_changed(dst: &mut [u32], src: &[u32], cursor: Option<PlaneCursor>) -> bool {
    let Some(cursor) =
        cursor.filter(|c| (1..=4).contains(&c.scale) && c.x < MAX_WIDTH && c.y < MAX_HEIGHT)
    else {
        return copy_opaque(dst, src) != 0;
    };
    let cols = (MAX_WIDTH - cursor.x).min(8 * cursor.scale);
    let rows = (MAX_HEIGHT - cursor.y).min(16 * cursor.scale);
    let top = cursor.y * MAX_WIDTH;
    let bottom = top + rows * MAX_WIDTH;
    let mut changes = copy_opaque(&mut dst[..top], &src[..top]);
    changes |= copy_opaque(&mut dst[bottom..], &src[bottom..]);
    for y in 0..rows {
        let row = top + y * MAX_WIDTH;
        let left = row + cursor.x;
        let right = left + cols;
        changes |= copy_opaque(&mut dst[row..left], &src[row..left]);
        changes |= copy_opaque(
            &mut dst[right..row + MAX_WIDTH],
            &src[right..row + MAX_WIDTH],
        );
        let bits = cursor.bitmap[y / cursor.scale];
        for col in 0..cols {
            let pixel = if bits & (0x80 >> (col / cursor.scale)) != 0 {
                cursor.color
            } else {
                src[left + col]
            } | OPAQUE;
            changes |= dst[left + col] ^ pixel;
            dst[left + col] = pixel;
        }
    }
    changes != 0
}

/// The Intel front is unchanged when `last_damage` has not advanced. In that
/// case only the old and new hardware-cursor rectangles can differ from the
/// previous mailbox image. Restore the old rectangle from the front, then
/// draw the new one; overlap belongs entirely to the new rectangle.
fn copy_cursor_delta(
    dst: &mut [u32], src: &[u32], old: Option<PlaneCursor>, new: Option<PlaneCursor>,
) -> bool {
    let bounds = |cursor: PlaneCursor| {
        ((1..=4).contains(&cursor.scale) && cursor.x < MAX_WIDTH && cursor.y < MAX_HEIGHT)
            .then(|| {
                (cursor.x, cursor.y, (MAX_WIDTH - cursor.x).min(8 * cursor.scale),
                    (MAX_HEIGHT - cursor.y).min(16 * cursor.scale))
            })
    };
    let new_bounds = new.and_then(bounds);
    let mut changes = 0;
    if let Some((x, y, cols, rows)) = old.and_then(bounds) {
        for row in y..y + rows {
            for col in x..x + cols {
                if new_bounds.is_some_and(|(nx, ny, nw, nh)| {
                    (nx..nx + nw).contains(&col) && (ny..ny + nh).contains(&row)
                }) {
                    continue;
                }
                let at = row * MAX_WIDTH + col;
                let pixel = src[at] | OPAQUE;
                changes |= dst[at] ^ pixel;
                dst[at] = pixel;
            }
        }
    }
    if let (Some(cursor), Some((x, y, cols, rows))) = (new, new_bounds) {
        for row in 0..rows {
            let bits = cursor.bitmap[row / cursor.scale];
            for col in 0..cols {
                let at = (y + row) * MAX_WIDTH + x + col;
                let pixel = if bits & (0x80 >> (col / cursor.scale)) != 0 {
                    cursor.color
                } else {
                    src[at]
                } | OPAQUE;
                changes |= dst[at] ^ pixel;
                dst[at] = pixel;
            }
        }
    }
    changes != 0
}

pub struct SnapshotPublisher {
    bank: Producer,
    last_candidate: Option<(u64, Option<PlaneCursor>)>,
    last_cursor_delta: bool,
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
            last_candidate: None,
            last_cursor_delta: false,
        }
    }

    /// The absence of an overlay means primary pixels only.
    pub fn captured_plane(&self) -> Option<(usize, usize, usize)> {
        self.last_candidate
            .and_then(|(_, cursor)| cursor)
            .map(|c| (c.x, c.y, c.scale))
    }

    pub fn used_cursor_delta(&self) -> bool { self.last_cursor_delta }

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
        let cursor_only = self.last_candidate
            .filter(|(damage, _)| *damage == last_damage)
            .map(|(_, previous_cursor)| previous_cursor);
        self.last_candidate = Some(candidate);
        self.last_cursor_delta = cursor_only.is_some();
        let frame = self.bank.publish(request, |snapshot| {
            let capture_ticks = ticks();
            let changed = if let Some(previous_cursor) = cursor_only {
                copy_cursor_delta(snapshot, pixels, previous_cursor, cursor)
            } else {
                copy_changed(snapshot, pixels, cursor)
            };
            if request != 1 && !changed {
                // Exact equality leaves the previous image and request intact.
                return None;
            }
            let qualification_hash = if request <= 2 {
                hash_opaque_pixels(HASH_SEED, snapshot)
            } else {
                0
            };
            Some(Frame {
                generation,
                qualification_hash,
                capture_ticks,
                published_ticks: ticks(),
            })
        })?;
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
    fn cursor_delta_matches_full_frame_at_edges_and_overlap() {
        let src: std::vec::Vec<u32> = (0..FRAME_PIXELS)
            .map(|i| (i as u32).wrapping_mul(0x9e37_79b9) & 0x00ff_ffff)
            .collect();
        let cursor = |x, y, scale| PlaneCursor {
            x, y, scale, bitmap: &[0x81; 16], color: 0x00f0_8030,
        };
        for (old, new) in [
            (None, Some(cursor(0, 0, 1))),
            (Some(cursor(0, 0, 1)), Some(cursor(2, 1, 1))),
            (Some(cursor(2, 1, 1)), Some(cursor(MAX_WIDTH - 1, MAX_HEIGHT - 1, 4))),
            (Some(cursor(MAX_WIDTH - 1, MAX_HEIGHT - 1, 4)), None),
            (None, None),
        ] {
            let mut actual = vec![0; FRAME_PIXELS];
            let mut expected = vec![0; FRAME_PIXELS];
            copy_changed(&mut actual, &src, old);
            copy_changed(&mut expected, &src, old);
            let changed = copy_cursor_delta(&mut actual, &src, old, new);
            let full_changed = copy_changed(&mut expected, &src, new);
            assert_eq!(actual, expected);
            assert_eq!(changed, full_changed);
        }
    }

    #[test]
    fn exact_comparison_ignores_alpha_and_pixels_hidden_by_cursor() {
        let mut src = vec![0xff12_3456; FRAME_PIXELS];
        let mut dst = src.clone();
        let cursor = PlaneCursor {
            x: 0,
            y: 0,
            scale: 1,
            bitmap: &[0x80; 16],
            color: 0x00ff_ffff,
        };
        assert!(copy_changed(&mut dst, &src, Some(cursor)));
        src[0] = 0x87dc_ba12;
        src[1] = 0x0012_3456;
        assert!(!copy_changed(&mut dst, &src, Some(cursor)));
        assert_eq!(&dst[..2], &[0xffff_ffff, 0xff12_3456]);
        assert!(copy_changed(&mut dst, &src, None));
        assert_eq!(&dst[..2], &[0xffdc_ba12, 0xff12_3456]);
    }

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
            let mut expected: std::vec::Vec<_> = front.iter().map(|p| p | OPAQUE).collect();
            for y in cursor.y..MAX_HEIGHT.min(cursor.y + 16 * cursor.scale) {
                for x in cursor.x..MAX_WIDTH.min(cursor.x + cursor.scale) {
                    expected[y * MAX_WIDTH + x] = 0xffff_ffff;
                }
            }
            hashes[index] = hash_opaque_pixels(HASH_SEED, &expected);
            let (_, frame) = publisher
                .step(5, 5, MAX_WIDTH, MAX_HEIGHT, &front, Some(cursor), || 11)
                .unwrap();
            assert_eq!(
                (
                    frame.generation,
                    frame.qualification_hash,
                    frame.capture_ticks,
                    frame.published_ticks
                ),
                (5, if index < 2 { hashes[index] } else { 0 }, 11, 11)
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
