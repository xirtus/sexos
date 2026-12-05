// SPDX-License-Identifier: GPL-3.0-only
//! Fit a decoded picture to the current client surface without changing decode size.
extern crate alloc;
use self::alloc::vec::Vec;

fn fitted((w, h): (usize, usize), (sw, sh): (usize, usize)) -> (usize, usize, usize, usize) {
    let (vw, vh) = if w.saturating_mul(sh) <= h.saturating_mul(sw) {
        (w, (w * sh / sw).max(1))
    } else {
        ((h * sw / sh).max(1), h)
    };
    ((w - vw) / 2, (h - vh) / 2, vw, vh)
}

pub fn contains(size: (usize, usize), source: (usize, usize), (px, py): (usize, usize)) -> bool {
    if size.0 == 0 || size.1 == 0 || source.0 == 0 || source.1 == 0 {
        return false;
    }
    let (x, y, w, h) = fitted(size, source);
    (x..x + w).contains(&px) && (y..y + h).contains(&py)
}

#[derive(Default)]
pub struct Viewport {
    columns: Vec<usize>,
    source_width: usize,
}

impl Viewport {
    pub fn draw(
        &mut self,
        dst: &mut [u32],
        (w, h): (usize, usize),
        src: &[u32],
        (sw, sh): (usize, usize),
    ) -> bool {
        if w == 0
            || h == 0
            || sw == 0
            || sh == 0
            || w.checked_mul(h) != Some(dst.len())
            || sw.checked_mul(sh) != Some(src.len())
        {
            return false;
        }
        let (x, y, vw, vh) = fitted((w, h), (sw, sh));
        dst[..y * w].fill(0);
        dst[(y + vh) * w..].fill(0);
        if sw != vw && (self.source_width != sw || self.columns.len() != vw) {
            self.columns.clear();
            self.columns
                .extend((0..vw).map(|i| ((2 * i + 1) * sw) / (2 * vw)));
            self.source_width = sw;
        }
        let mut previous = None;
        for dy in 0..vh {
            let sy = ((2 * dy + 1) * sh) / (2 * vh);
            let row = (dy + y) * w;
            if previous == Some(sy) {
                dst.copy_within(row - w..row, row);
                continue;
            }
            previous = Some(sy);
            let line = &mut dst[row..row + w];
            line[..x].fill(0);
            line[x + vw..].fill(0);
            let input = &src[sy * sw..(sy + 1) * sw];
            let output = &mut line[x..x + vw];
            if sw == vw {
                output.copy_from_slice(input);
            } else {
                for (p, &sx) in output.iter_mut().zip(&self.columns) {
                    *p = input[sx];
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upscales_and_letterboxes() {
        let mut viewport = Viewport::default();
        let mut output = [9; 24];
        assert!(viewport.draw(&mut output, (6, 4), &[1, 2, 3, 4], (2, 2)));
        assert_eq!(&output[..6], &[0, 1, 1, 2, 2, 0]);
        assert!(!contains((6, 4), (2, 2), (0, 1)));
        assert!(contains((6, 4), (2, 2), (1, 1)));
    }

    #[test]
    fn resizes_again_and_clears_unused_pixels() {
        let mut viewport = Viewport::default();
        let mut output = [9; 24];
        let source = [1, 2, 3, 4, 5, 6, 7, 8];
        assert!(viewport.draw(&mut output, (6, 4), &source, (4, 2)));
        assert!(viewport.draw(&mut output, (4, 6), &source, (4, 2)));
        assert_eq!(&output[..8], &[0; 8]);
        assert_eq!(&output[8..16], &source);
        assert_eq!(&output[16..], &[0; 8]);
    }
}
