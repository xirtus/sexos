// SPDX-License-Identifier: GPL-3.0-only
//! Lossless RGBA pixel-buffer transforms, EXIF orientation canonicalization (1..=8),
//! and viewport `fit_to_window` / `zoom_around_cursor` math for View (`apps/view`).
#![allow(dead_code)]

#[cfg(test)]
extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Errors returned by image transform and EXIF orientation operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransformError {
    /// EXIF Orientation tag value outside the standard `1..=8` range.
    InvalidExifOrientation(u8),
    /// Pixel buffer byte length did not match `width * height * 4`.
    InvalidBufferSize,
}

/// Owned 8-bit-per-channel RGBA pixel buffer (`[R, G, B, A]` per pixel, row-major).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaBuffer {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl RgbaBuffer {
    /// Construct a validated RGBA buffer. Returns `Err(TransformError::InvalidBufferSize)`
    /// if `width * height * 4` overflows or does not equal `pixels.len()`.
    pub fn new(width: usize, height: usize, pixels: Vec<u8>) -> Result<Self, TransformError> {
        let expected = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or(TransformError::InvalidBufferSize)?;
        if pixels.len() != expected {
            return Err(TransformError::InvalidBufferSize);
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Create a zero-initialized RGBA buffer of `width x height` pixels.
    pub fn zeros(width: usize, height: usize) -> Option<Self> {
        let len = width.checked_mul(height)?.checked_mul(4)?;
        Some(Self {
            width,
            height,
            pixels: vec![0u8; len],
        })
    }

    /// Read the `[R, G, B, A]` pixel at `(x, y)`.
    #[inline]
    pub fn get_pixel(&self, x: usize, y: usize) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = (y * self.width + x) * 4;
        Some([
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ])
    }

    /// Write the `[R, G, B, A]` pixel at `(x, y)`. Returns `false` if out of bounds.
    #[inline]
    pub fn set_pixel(&mut self, x: usize, y: usize, rgba: [u8; 4]) -> bool {
        if x >= self.width || y >= self.height {
            return false;
        }
        let off = (y * self.width + x) * 4;
        self.pixels[off..off + 4].copy_from_slice(&rgba);
        true
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// Lossless 90-degree clockwise rotation.
///
/// Maps `(x, y)` in `W x H` to `(H - 1 - y, x)` in `H x W`.
pub fn rotate_90_cw(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return RgbaBuffer {
            width: h,
            height: w,
            pixels: Vec::new(),
        };
    }
    let new_w = h;
    let new_h = w;
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let dst_x = h - 1 - y;
        let src_row = y * w;
        for x in 0..w {
            let src_off = (src_row + x) * 4;
            let dst_off = (x * new_w + dst_x) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: new_w,
        height: new_h,
        pixels: dst,
    }
}

/// Lossless 180-degree rotation.
///
/// Maps `(x, y)` in `W x H` to `(W - 1 - x, H - 1 - y)` in `W x H`.
pub fn rotate_180(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return src.clone();
    }
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let dst_y = h - 1 - y;
        let src_row = y * w;
        let dst_row = dst_y * w;
        for x in 0..w {
            let dst_x = w - 1 - x;
            let src_off = (src_row + x) * 4;
            let dst_off = (dst_row + dst_x) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: w,
        height: h,
        pixels: dst,
    }
}

/// Lossless 270-degree clockwise (90-degree counter-clockwise) rotation.
///
/// Maps `(x, y)` in `W x H` to `(y, W - 1 - x)` in `H x W`.
pub fn rotate_270_cw(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return RgbaBuffer {
            width: h,
            height: w,
            pixels: Vec::new(),
        };
    }
    let new_w = h;
    let new_h = w;
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let src_row = y * w;
        for x in 0..w {
            let dst_y = w - 1 - x;
            let src_off = (src_row + x) * 4;
            let dst_off = (dst_y * new_w + y) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: new_w,
        height: new_h,
        pixels: dst,
    }
}

/// Lossless horizontal mirror (left <-> right).
///
/// Maps `(x, y)` in `W x H` to `(W - 1 - x, y)`.
pub fn flip_horizontal(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return src.clone();
    }
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let dst_x = w - 1 - x;
            let src_off = (row + x) * 4;
            let dst_off = (row + dst_x) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: w,
        height: h,
        pixels: dst,
    }
}

/// Lossless vertical mirror (top <-> bottom).
///
/// Maps `(x, y)` in `W x H` to `(x, H - 1 - y)`.
pub fn flip_vertical(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return src.clone();
    }
    let row_bytes = w * 4;
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let dst_y = h - 1 - y;
        let src_off = y * row_bytes;
        let dst_off = dst_y * row_bytes;
        dst[dst_off..dst_off + row_bytes]
            .copy_from_slice(&src.pixels[src_off..src_off + row_bytes]);
    }
    RgbaBuffer {
        width: w,
        height: h,
        pixels: dst,
    }
}

/// Lossless transpose across the main diagonal: `(x, y) -> (y, x)`.
/// Equivalent to `rotate_270_cw(flip_horizontal(src))` (EXIF orientation 5).
pub fn transpose(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return RgbaBuffer {
            width: h,
            height: w,
            pixels: Vec::new(),
        };
    }
    let new_w = h;
    let new_h = w;
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let src_row = y * w;
        for x in 0..w {
            let src_off = (src_row + x) * 4;
            let dst_off = (x * new_w + y) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: new_w,
        height: new_h,
        pixels: dst,
    }
}

/// Lossless transverse across the anti-diagonal: `(x, y) -> (H - 1 - y, W - 1 - x)`.
/// Equivalent to `rotate_90_cw(flip_horizontal(src))` (EXIF orientation 7).
pub fn transverse(src: &RgbaBuffer) -> RgbaBuffer {
    let (w, h) = (src.width, src.height);
    if src.is_empty() {
        return RgbaBuffer {
            width: h,
            height: w,
            pixels: Vec::new(),
        };
    }
    let new_w = h;
    let new_h = w;
    let mut dst = vec![0u8; src.pixels.len()];
    for y in 0..h {
        let dst_x = h - 1 - y;
        let src_row = y * w;
        for x in 0..w {
            let dst_y = w - 1 - x;
            let src_off = (src_row + x) * 4;
            let dst_off = (dst_y * new_w + dst_x) * 4;
            dst[dst_off..dst_off + 4].copy_from_slice(&src.pixels[src_off..src_off + 4]);
        }
    }
    RgbaBuffer {
        width: new_w,
        height: new_h,
        pixels: dst,
    }
}

/// Canonicalize an RGBA image buffer according to TIFF/EXIF Orientation tag `1..=8`
/// (tag `0x0112`) so the returned buffer is upright (orientation 1):
///
/// - `1`: Normal (identity)
/// - `2`: Flip horizontal
/// - `3`: Rotate 180°
/// - `4`: Flip vertical
/// - `5`: Transpose (flip horizontal + rotate 270° CW)
/// - `6`: Rotate 90° CW
/// - `7`: Transverse (flip horizontal + rotate 90° CW)
/// - `8`: Rotate 270° CW (90° CCW)
pub fn apply_exif_orientation(
    src: &RgbaBuffer,
    orientation: u8,
) -> Result<RgbaBuffer, TransformError> {
    match orientation {
        1 => Ok(src.clone()),
        2 => Ok(flip_horizontal(src)),
        3 => Ok(rotate_180(src)),
        4 => Ok(flip_vertical(src)),
        5 => Ok(transpose(src)),
        6 => Ok(rotate_90_cw(src)),
        7 => Ok(transverse(src)),
        8 => Ok(rotate_270_cw(src)),
        other => Err(TransformError::InvalidExifOrientation(other)),
    }
}

/// Viewer pan/zoom viewport state.
///
/// Coordinate transform between image pixel space `(ix, iy)` and window space `(sx, sy)`:
/// - `sx = pan_x + ix * zoom`
/// - `sy = pan_y + iy * zoom`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    /// Positive scale factor (`1.0` = 100% 1:1 pixels).
    pub zoom: f64,
    /// Horizontal screen offset of image origin `(0, 0)` in window pixels.
    pub pan_x: f64,
    /// Vertical screen offset of image origin `(0, 0)` in window pixels.
    pub pan_y: f64,
}

impl Viewport {
    /// Map an image-space point `(ix, iy)` to window-space `(sx, sy)`.
    #[inline]
    pub fn image_to_screen(&self, ix: f64, iy: f64) -> (f64, f64) {
        (self.pan_x + ix * self.zoom, self.pan_y + iy * self.zoom)
    }

    /// Map a window-space point `(sx, sy)` to image-space `(ix, iy)`.
    #[inline]
    pub fn screen_to_image(&self, sx: f64, sy: f64) -> (f64, f64) {
        let z = if self.zoom > 0.0 { self.zoom } else { 1.0 };
        ((sx - self.pan_x) / z, (sy - self.pan_y) / z)
    }
}

/// Compute a centered [`Viewport`] that fits an image (`img_w x img_h`) inside a
/// window (`win_w x win_h`) while preserving aspect ratio.
///
/// When `allow_upscale` is `false`, `zoom` is capped at `1.0` so small images stay crisp
/// at 1:1 scale and centered in the window.
pub fn fit_to_window(
    img_w: usize,
    img_h: usize,
    win_w: usize,
    win_h: usize,
    allow_upscale: bool,
) -> Viewport {
    if img_w == 0 || img_h == 0 || win_w == 0 || win_h == 0 {
        return Viewport {
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        };
    }
    let sx = win_w as f64 / img_w as f64;
    let sy = win_h as f64 / img_h as f64;
    let raw_zoom = if sx < sy { sx } else { sy };
    let zoom = if allow_upscale || raw_zoom < 1.0 {
        raw_zoom
    } else {
        1.0
    };
    let disp_w = img_w as f64 * zoom;
    let disp_h = img_h as f64 * zoom;
    Viewport {
        zoom,
        pan_x: (win_w as f64 - disp_w) * 0.5,
        pan_y: (win_h as f64 - disp_h) * 0.5,
    }
}

/// Adjust `vp` to `target_zoom` (clamped to `[min_zoom, max_zoom]`) while keeping the
/// image pixel currently under `(cursor_x, cursor_y)` pinned to the exact same screen
/// coordinates.
pub fn zoom_around_cursor(
    vp: Viewport,
    cursor_x: f64,
    cursor_y: f64,
    target_zoom: f64,
    min_zoom: f64,
    max_zoom: f64,
) -> Viewport {
    let lo = if min_zoom > 0.0 { min_zoom } else { 1e-6 };
    let hi = if max_zoom >= lo { max_zoom } else { lo };
    let new_zoom = if target_zoom < lo {
        lo
    } else if target_zoom > hi {
        hi
    } else {
        target_zoom
    };
    let (img_x, img_y) = vp.screen_to_image(cursor_x, cursor_y);
    Viewport {
        zoom: new_zoom,
        pan_x: cursor_x - img_x * new_zoom,
        pan_y: cursor_y - img_y * new_zoom,
    }
}

/// Clamp `vp.pan_x` / `vp.pan_y` so that:
/// - If the scaled image fits within the window on an axis, it is centered on that axis.
/// - If the scaled image exceeds the window on an axis, panning cannot expose empty
///   background past either edge.
pub fn clamp_viewport(
    vp: Viewport,
    img_w: usize,
    img_h: usize,
    win_w: usize,
    win_h: usize,
) -> Viewport {
    let disp_w = img_w as f64 * vp.zoom;
    let disp_h = img_h as f64 * vp.zoom;
    let ww = win_w as f64;
    let wh = win_h as f64;

    let pan_x = if disp_w <= ww {
        (ww - disp_w) * 0.5
    } else {
        let min_x = ww - disp_w;
        if vp.pan_x < min_x {
            min_x
        } else if vp.pan_x > 0.0 {
            0.0
        } else {
            vp.pan_x
        }
    };

    let pan_y = if disp_h <= wh {
        (wh - disp_h) * 0.5
    } else {
        let min_y = wh - disp_h;
        if vp.pan_y < min_y {
            min_y
        } else if vp.pan_y > 0.0 {
            0.0
        } else {
            vp.pan_y
        }
    };

    Viewport {
        zoom: vp.zoom,
        pan_x,
        pan_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a `w x h` RGBA test image where each pixel uniquely encodes `(x, y)`.
    fn make_pattern(w: usize, h: usize) -> RgbaBuffer {
        let mut buf = RgbaBuffer::zeros(w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                buf.set_pixel(x, y, [x as u8, y as u8, (x + y * 16) as u8, 255]);
            }
        }
        buf
    }

    #[test]
    fn rotations_preserve_pixels_and_compose() {
        let src = make_pattern(3, 2);
        // 3x2:
        // (0,0) (1,0) (2,0)
        // (0,1) (1,1) (2,1)

        // 90 CW -> 2x3:
        // (0,1) (0,0)
        // (1,1) (1,0)
        // (2,1) (2,0)
        let r90 = rotate_90_cw(&src);
        assert_eq!((r90.width, r90.height), (2, 3));
        assert_eq!(r90.get_pixel(0, 0), src.get_pixel(0, 1));
        assert_eq!(r90.get_pixel(1, 0), src.get_pixel(0, 0));
        assert_eq!(r90.get_pixel(0, 2), src.get_pixel(2, 1));
        assert_eq!(r90.get_pixel(1, 2), src.get_pixel(2, 0));

        // 180 == two 90 CW rotations
        let r180 = rotate_180(&src);
        assert_eq!(r180, rotate_90_cw(&r90));
        assert_eq!(rotate_180(&r180), src);

        // 270 CW == three 90 CW rotations == inverse of 90 CW
        let r270 = rotate_270_cw(&src);
        assert_eq!(r270, rotate_90_cw(&r180));
        assert_eq!(rotate_90_cw(&r270), src);
        assert_eq!(rotate_270_cw(&r90), src);
    }

    #[test]
    fn flips_are_involutions_and_compose_to_180() {
        let src = make_pattern(4, 3);
        let fh = flip_horizontal(&src);
        assert_eq!(fh.get_pixel(0, 0), src.get_pixel(3, 0));
        assert_eq!(fh.get_pixel(3, 2), src.get_pixel(0, 2));
        assert_eq!(flip_horizontal(&fh), src);

        let fv = flip_vertical(&src);
        assert_eq!(fv.get_pixel(0, 0), src.get_pixel(0, 2));
        assert_eq!(fv.get_pixel(3, 2), src.get_pixel(3, 0));
        assert_eq!(flip_vertical(&fv), src);

        // Flip horizontal + flip vertical == rotate 180
        assert_eq!(flip_vertical(&fh), rotate_180(&src));
    }

    #[test]
    fn exif_orientations_1_through_8_and_invalid() {
        let src = make_pattern(3, 2);

        assert_eq!(apply_exif_orientation(&src, 1), Ok(src.clone()));
        assert_eq!(apply_exif_orientation(&src, 2), Ok(flip_horizontal(&src)));
        assert_eq!(apply_exif_orientation(&src, 3), Ok(rotate_180(&src)));
        assert_eq!(apply_exif_orientation(&src, 4), Ok(flip_vertical(&src)));
        assert_eq!(
            apply_exif_orientation(&src, 5),
            Ok(rotate_270_cw(&flip_horizontal(&src)))
        );
        assert_eq!(apply_exif_orientation(&src, 6), Ok(rotate_90_cw(&src)));
        assert_eq!(
            apply_exif_orientation(&src, 7),
            Ok(rotate_90_cw(&flip_horizontal(&src)))
        );
        assert_eq!(apply_exif_orientation(&src, 8), Ok(rotate_270_cw(&src)));

        // Invalid tags rejected cleanly
        assert_eq!(
            apply_exif_orientation(&src, 0),
            Err(TransformError::InvalidExifOrientation(0))
        );
        assert_eq!(
            apply_exif_orientation(&src, 9),
            Err(TransformError::InvalidExifOrientation(9))
        );
    }

    #[test]
    fn fit_to_window_scales_and_centers() {
        // Wide image 2000x1000 into 800x600 -> limited by width: zoom = 0.4, disp = 800x400
        let vp = fit_to_window(2000, 1000, 800, 600, false);
        assert!((vp.zoom - 0.4).abs() < 1e-9);
        assert!((vp.pan_x - 0.0).abs() < 1e-9);
        assert!((vp.pan_y - 100.0).abs() < 1e-9);

        // Small image 200x100 into 800x600 without upscale -> zoom = 1.0, centered
        let vp_no_up = fit_to_window(200, 100, 800, 600, false);
        assert!((vp_no_up.zoom - 1.0).abs() < 1e-9);
        assert!((vp_no_up.pan_x - 300.0).abs() < 1e-9);
        assert!((vp_no_up.pan_y - 250.0).abs() < 1e-9);

        // Same small image with upscale -> zoom = 4.0, disp = 800x400
        let vp_up = fit_to_window(200, 100, 800, 600, true);
        assert!((vp_up.zoom - 4.0).abs() < 1e-9);
        assert!((vp_up.pan_x - 0.0).abs() < 1e-9);
        assert!((vp_up.pan_y - 100.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_around_cursor_pins_anchor_point() {
        let initial = fit_to_window(1000, 500, 800, 600, false);
        let cursor = (320.0, 275.0);
        let before_img = initial.screen_to_image(cursor.0, cursor.1);

        let zoomed_in = zoom_around_cursor(initial, cursor.0, cursor.1, 2.5, 0.1, 16.0);
        assert!((zoomed_in.zoom - 2.5).abs() < 1e-9);
        let after_screen = zoomed_in.image_to_screen(before_img.0, before_img.1);
        assert!((after_screen.0 - cursor.0).abs() < 1e-9);
        assert!((after_screen.1 - cursor.1).abs() < 1e-9);

        // Zoom clamping respects [min_zoom, max_zoom]
        let clamped_hi = zoom_around_cursor(zoomed_in, cursor.0, cursor.1, 50.0, 0.25, 8.0);
        assert!((clamped_hi.zoom - 8.0).abs() < 1e-9);
        let clamped_lo = zoom_around_cursor(zoomed_in, cursor.0, cursor.1, 0.01, 0.25, 8.0);
        assert!((clamped_lo.zoom - 0.25).abs() < 1e-9);
    }

    #[test]
    fn clamp_viewport_bounds_pan_and_centers_small_images() {
        // Scaled image (2000x1000 at 1.0) larger than 800x600 window
        let over_panned = Viewport {
            zoom: 1.0,
            pan_x: 150.0,
            pan_y: -900.0,
        };
        let clamped = clamp_viewport(over_panned, 2000, 1000, 800, 600);
        assert!((clamped.pan_x - 0.0).abs() < 1e-9);
        assert!((clamped.pan_y - (-400.0)).abs() < 1e-9);

        // Scaled image (200x100 at 1.0) smaller than 800x600 window -> centered
        let small = clamp_viewport(over_panned, 200, 100, 800, 600);
        assert!((small.pan_x - 300.0).abs() < 1e-9);
        assert!((small.pan_y - 250.0).abs() < 1e-9);
    }

    #[test]
    fn buffer_validation_and_empty_handling() {
        assert_eq!(
            RgbaBuffer::new(2, 2, vec![0u8; 12]),
            Err(TransformError::InvalidBufferSize)
        );
        let empty = RgbaBuffer::new(0, 5, Vec::new()).unwrap();
        let rot = rotate_90_cw(&empty);
        assert_eq!((rot.width, rot.height), (5, 0));
        assert!(rot.pixels.is_empty());
    }
}
