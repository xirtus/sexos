// SPDX-License-Identifier: GPL-3.0-only
//! Fit a decoded picture to the client surface, including anamorphic video.
extern crate alloc;
use self::alloc::vec::Vec;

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
        (aw, ah): (u64, u64),
    ) -> bool {
        if w == 0
            || h == 0
            || sw == 0
            || sh == 0
            || aw == 0
            || ah == 0
            || w.checked_mul(h) != Some(dst.len())
            || sw.checked_mul(sh) != Some(src.len())
        {
            return false;
        }
        let (aw, ah) = (aw as u128, ah as u128);
        let (vw, vh) = if (w as u128) * ah <= (h as u128) * aw {
            (w, ((w as u128 * ah + aw / 2) / aw).max(1) as usize)
        } else {
            (((h as u128 * aw + ah / 2) / ah).max(1) as usize, h)
        };
        let (x, y) = ((w - vw) / 2, (h - vh) / 2);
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
                for (pixel, &sx) in output.iter_mut().zip(&self.columns) {
                    *pixel = input[sx];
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
    fn fits_upsizes_downsizes_and_clears_bars_on_repaint() {
        let mut view = Viewport::default();
        let mut dst = [9; 24];
        assert!(view.draw(&mut dst, (6, 4), &[1, 2, 3, 4], (2, 2), (1, 1)));
        assert_eq!(&dst[..12], &[0, 1, 1, 2, 2, 0, 0, 1, 1, 2, 2, 0]);
        assert_eq!(&dst[12..], &[0, 3, 3, 4, 4, 0, 0, 3, 3, 4, 4, 0]);
        assert!(view.draw(&mut dst, (4, 6), &[5; 8], (4, 2), (2, 1)));
        assert_eq!(
            dst,
            [0, 0, 0, 0, 0, 0, 0, 0, 5, 5, 5, 5, 5, 5, 5, 5, 0, 0, 0, 0, 0, 0, 0, 0]
        );
        assert!(view.draw(
            &mut dst[..4],
            (2, 2),
            &[1, 2, 3, 4, 5, 6, 7, 8],
            (4, 2),
            (1, 1)
        ));
        assert_eq!(&dst[..4], &[2, 4, 6, 8]);
        assert!(!view.draw(&mut dst[..1], (100, 100), &[1], (1, 1), (1, 1)));
    }
}
