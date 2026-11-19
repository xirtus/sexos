// SPDX-License-Identifier: GPL-3.0-only
//! ISO image transformations: rotation (`irot`), mirroring (`imir`), clean aperture (`clap`).

extern crate alloc;

use alloc::vec::Vec;
use crate::Error;
use crate::image::alloc_pixels;

/// Clean aperture definition for image cropping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CleanAperture {
    pub width_n: u32,
    pub width_d: u32,
    pub height_n: u32,
    pub height_d: u32,
    pub horiz_off_n: i32,
    pub horiz_off_d: u32,
    pub vert_off_n: i32,
    pub vert_off_d: u32,
}

/// Applies clean aperture (`clap`) cropping.
pub fn apply_clap(
    src: &[u32],
    w: usize,
    h: usize,
    clap: &CleanAperture,
) -> Result<(usize, usize, Vec<u32>), Error> {
    if clap.width_d == 0 || clap.height_d == 0 || clap.horiz_off_d == 0 || clap.vert_off_d == 0 {
        return Err(Error::CorruptData);
    }
    let crop_w = (clap.width_n / clap.width_d) as usize;
    let crop_h = (clap.height_n / clap.height_d) as usize;
    if crop_w == 0 || crop_h == 0 {
        return Err(Error::CorruptData);
    }

    let h_off = (clap.horiz_off_n as i64) / (clap.horiz_off_d as i64);
    let v_off = (clap.vert_off_n as i64) / (clap.vert_off_d as i64);

    let left = ((w as i64) - (crop_w as i64)) / 2 + h_off;
    let top = ((h as i64) - (crop_h as i64)) / 2 + v_off;

    if left < 0 || top < 0 {
        return Err(Error::CorruptData);
    }
    let left = left as usize;
    let top = top as usize;

    let right = left.checked_add(crop_w).ok_or(Error::CorruptData)?;
    let bottom = top.checked_add(crop_h).ok_or(Error::CorruptData)?;
    if right > w || bottom > h {
        return Err(Error::CorruptData);
    }

    let count = crop_w.checked_mul(crop_h).ok_or(Error::TooLarge)?;
    let mut out = alloc_pixels(count)?;

    for y in 0..crop_h {
        let src_row = (top + y) * w + left;
        let dst_row = y * crop_w;
        out[dst_row..dst_row + crop_w].copy_from_slice(&src[src_row..src_row + crop_w]);
    }

    Ok((crop_w, crop_h, out))
}

/// Applies counter-clockwise rotation (`irot`: 0 = 0°, 1 = 90° CCW, 2 = 180°, 3 = 270° CCW).
/// Returns (new_width, new_height, new_pixels).
pub fn apply_irot(src: &[u32], w: usize, h: usize, irot: u8) -> Result<(usize, usize, Vec<u32>), Error> {
    let mode = irot & 3;
    if mode == 0 {
        let mut out = alloc_pixels(src.len())?;
        out.copy_from_slice(src);
        return Ok((w, h, out));
    }

    let (ow, oh) = if mode == 1 || mode == 3 { (h, w) } else { (w, h) };
    let mut out = alloc_pixels(ow * oh)?;

    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match mode {
                1 => (y, oh - 1 - x),             // 90° CCW
                2 => (w - 1 - x, h - 1 - y),       // 180°
                _ => (ow - 1 - y, x),             // 270° CCW (90° CW)
            };
            out[ny * ow + nx] = src[y * w + x];
        }
    }

    Ok((ow, oh, out))
}

/// Applies image mirroring per HEIF `imir`: axis 0 mirrors about the vertical axis
/// (left-right flip), axis 1 about the horizontal axis (top-bottom flip).
pub fn apply_imir(pixels: &mut [u32], w: usize, h: usize, axis: u8) {
    if axis == 0 {
        // Left-right flip: reverse each row.
        for y in 0..h {
            let row = &mut pixels[y * w..(y + 1) * w];
            row.reverse();
        }
    } else {
        // Top-bottom flip: swap rows top with bottom.
        for y in 0..h / 2 {
            let top_start = y * w;
            let bot_start = (h - 1 - y) * w;
            for x in 0..w {
                pixels.swap(top_start + x, bot_start + x);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate alloc;
    use alloc::vec;

    // 3 by 2:  0 1 2
    //          3 4 5
    const SRC: [u32; 6] = [0, 1, 2, 3, 4, 5];

    #[test]
    fn irot_all_four_angles_on_non_square_picture() {
        let mut out = vec![9u32; 6];
        assert_eq!(apply_irot(&SRC, 3, 2, 0).unwrap(), (3, 2, SRC.to_vec()));
        // 90° CCW: source columns become rows, read bottom-up: [2 5, 1 4, 0 3].
        assert_eq!(apply_irot(&SRC, 3, 2, 1).unwrap(), (2, 3, vec![2, 5, 1, 4, 0, 3]));
        assert_eq!(apply_irot(&SRC, 3, 2, 2).unwrap(), (3, 2, vec![5, 4, 3, 2, 1, 0]));
        // 270° CCW (90° CW): [3 0, 4 1, 5 2].
        assert_eq!(apply_irot(&SRC, 3, 2, 3).unwrap(), (2, 3, vec![3, 0, 4, 1, 5, 2]));
        let _ = &mut out;
    }

    #[test]
    fn irot_wide_and_tall_pictures_do_not_underflow() {
        // A 2x1 picture used to underflow `ow - 1 - x` in mode 1 and `oh - 1 - y`
        // in mode 3 (ow/oh swapped in the destination index).
        let wide = [10, 20]; // 2x1
        assert_eq!(apply_irot(&wide, 2, 1, 1).unwrap(), (1, 2, vec![20, 10]));
        assert_eq!(apply_irot(&wide, 2, 1, 3).unwrap(), (1, 2, vec![10, 20]));

        let tall = [10, 20]; // 1x2
        assert_eq!(apply_irot(&tall, 1, 2, 1).unwrap(), (2, 1, vec![10, 20]));
        assert_eq!(apply_irot(&tall, 1, 2, 3).unwrap(), (2, 1, vec![20, 10]));
    }

    #[test]
    fn imir_both_axes_follow_heif_convention() {
        let mut left_right = SRC.to_vec();
        apply_imir(&mut left_right, 3, 2, 0); // mirror about the vertical axis
        assert_eq!(left_right, [2, 1, 0, 5, 4, 3]);

        let mut top_bottom = SRC.to_vec();
        apply_imir(&mut top_bottom, 3, 2, 1); // mirror about the horizontal axis
        assert_eq!(top_bottom, [3, 4, 5, 0, 1, 2]);
    }

    #[test]
    fn clap_crops_centered_and_rejects_offsets_outside() {
        let clap = CleanAperture {
            width_n: 1, width_d: 1, height_n: 1, height_d: 1,
            horiz_off_n: 0, horiz_off_d: 1, vert_off_n: 0, vert_off_d: 1,
        };
        let src = vec![0u32; 3 * 2];
        // Crop 1x1 out of 3x2 with no offset: centered at (1, 0).
        assert_eq!(apply_clap(&src, 3, 2, &clap).unwrap(), (1, 1, vec![0]));
        // Crop larger than the picture is refused.
        let big = CleanAperture { width_n: 9, ..clap };
        assert_eq!(apply_clap(&src, 3, 2, &big), Err(Error::CorruptData));
        // A zero denominator is refused.
        let zero = CleanAperture { width_d: 0, ..clap };
        assert_eq!(apply_clap(&src, 3, 2, &zero), Err(Error::CorruptData));
    }
}
