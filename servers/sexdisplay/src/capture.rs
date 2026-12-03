// SPDX-License-Identifier: GPL-3.0-only
//! Fast Screenshot, Region Capture, Annotation & Lossless Encoders (`#![no_std]` + `alloc`).
//!
//! Provides zero-dependency framebuffer capture and post-capture annotation
//! primitives for `servers/sexdisplay`:
//! - `CaptureMode::{FullScreen, Window(Rect), Region(Rect)}` with overflow-safe
//!   framebuffer bounds clamping and fast row-slice extraction (`capture_xrgb`).
//! - Post-capture annotation primitives operating directly on packed XRGB8888
//!   (`0x00RRGGBB`) buffers:
//!   - `redact_rect`: solid-fill or block-pixelated privacy redaction for passwords/keys.
//!   - `highlight_rect`: semi-transparent yellow/accent marker using exact integer alpha blending.
//!   - `outline_rect`: crisp multi-pixel (default 2 px) callout box with accurate off-screen clipping.
//! - Lossless binary encoders with exact header math and zero external crates:
//!   - `encode_bmp`: 24-bit uncompressed `BI_RGB` BMP with 4-byte row alignment.
//!   - `encode_ppm`: binary `P6` Netpbm RGB format.

#[cfg(test)]
extern crate alloc;

use alloc::vec::Vec;

/// Default highlighter marker color (vibrant translucent yellow).
pub const HIGHLIGHT_YELLOW: u32 = 0x00FF_EB3B;
/// Default highlighter opacity (~38% alpha, keeps underlying text crisp).
pub const HIGHLIGHT_DEFAULT_ALPHA: u8 = 96;
/// Default callout outline color (SexOS Crimson accent).
pub const OUTLINE_ACCENT_CRIMSON: u32 = 0x00E1_1D48;
/// Default callout outline thickness in pixels.
pub const OUTLINE_DEFAULT_THICKNESS: u32 = 2;

/// BMP `BITMAPFILEHEADER` byte size.
pub const BMP_FILE_HEADER_SIZE: usize = 14;
/// BMP `BITMAPINFOHEADER` byte size.
pub const BMP_INFO_HEADER_SIZE: usize = 40;
/// Offset from start of BMP file to pixel array (`14 + 40 = 54`).
pub const BMP_PIXEL_OFFSET: usize = BMP_FILE_HEADER_SIZE + BMP_INFO_HEADER_SIZE;

/// Axis-aligned rectangle with signed origin (supports partially off-screen
/// windows or drag selections before clamping to framebuffer bounds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Creates a new rectangle.
    #[inline]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    /// Creates a normalized rectangle from two arbitrary corner points
    /// (handles reverse drag selections where `x1 < x0` or `y1 < y0`).
    #[inline]
    pub const fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let min_x = if x0 <= x1 { x0 } else { x1 };
        let max_x = if x0 <= x1 { x1 } else { x0 };
        let min_y = if y0 <= y1 { y0 } else { y1 };
        let max_y = if y0 <= y1 { y1 } else { y0 };
        let w = (max_x as i64 - min_x as i64) as u32;
        let h = (max_y as i64 - min_y as i64) as u32;
        Self { x: min_x, y: min_y, width: w, height: h }
    }

    /// Returns `true` if either dimension is zero.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Clamps this rectangle to `[0..fb_width, 0..fb_height]` using overflow-safe
    /// `i64` arithmetic. Returns an empty `Rect` at `(0, 0)` if completely outside.
    #[inline]
    pub const fn clamp_to_bounds(&self, fb_width: u32, fb_height: u32) -> Self {
        if self.width == 0 || self.height == 0 || fb_width == 0 || fb_height == 0 {
            return Self::new(0, 0, 0, 0);
        }
        let bw = fb_width as i64;
        let bh = fb_height as i64;
        let raw_x0 = self.x as i64;
        let raw_y0 = self.y as i64;
        let raw_x1 = raw_x0 + self.width as i64;
        let raw_y1 = raw_y0 + self.height as i64;

        let x0 = if raw_x0 < 0 { 0 } else if raw_x0 > bw { bw } else { raw_x0 };
        let y0 = if raw_y0 < 0 { 0 } else if raw_y0 > bh { bh } else { raw_y0 };
        let x1 = if raw_x1 < 0 { 0 } else if raw_x1 > bw { bw } else { raw_x1 };
        let y1 = if raw_y1 < 0 { 0 } else if raw_y1 > bh { bh } else { raw_y1 };

        if x1 <= x0 || y1 <= y0 {
            return Self::new(0, 0, 0, 0);
        }
        Self {
            x: x0 as i32,
            y: y0 as i32,
            width: (x1 - x0) as u32,
            height: (y1 - y0) as u32,
        }
    }
}

/// Screenshot capture selection mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// Capture the entire framebuffer `[0..fb_width, 0..fb_height]`.
    FullScreen,
    /// Capture a specific window rectangle, clamped to framebuffer bounds.
    Window(Rect),
    /// Capture an arbitrary user-selected region, clamped to framebuffer bounds.
    Region(Rect),
}

impl CaptureMode {
    /// Resolves and clamps the target capture rectangle against framebuffer bounds.
    #[inline]
    pub const fn resolve_rect(self, fb_width: u32, fb_height: u32) -> Rect {
        match self {
            Self::FullScreen => Rect::new(0, 0, fb_width, fb_height),
            Self::Window(r) | Self::Region(r) => r.clamp_to_bounds(fb_width, fb_height),
        }
    }
}

/// Privacy redaction mode for [`redact_rect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedactStyle {
    /// Opaque solid fill (e.g. `0x0000_0000` pure black).
    Solid(u32),
    /// Block mosaic pixelation averaging RGB channels over `block_size x block_size` tiles
    /// (`block_size` is clamped to at least `2`).
    Pixelate(u32),
}

impl RedactStyle {
    /// Solid pure-black redaction bar.
    pub const SOLID_BLACK: Self = Self::Solid(0x0000_0000);
    /// Default 8x8 mosaic pixelation.
    pub const DEFAULT_PIXELATE: Self = Self::Pixelate(8);
}

/// Errors returned by capture and encoding operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// The resolved capture region or image has zero width or zero height.
    EmptyRegion,
    /// Framebuffer row stride is smaller than framebuffer width.
    InvalidStride,
    /// Input pixel slice is shorter than required by the provided dimensions/stride.
    BufferTooSmall,
    /// Dimensions exceed addressable memory or format header limits (e.g. BMP 32-bit size).
    DimensionsTooLarge,
}

/// Captured XRGB8888 image buffer owned by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapturedImage {
    /// Width of the captured image in pixels.
    pub width: u32,
    /// Height of the captured image in pixels.
    pub height: u32,
    /// Clamped X origin in the source framebuffer.
    pub origin_x: u32,
    /// Clamped Y origin in the source framebuffer.
    pub origin_y: u32,
    /// Original capture mode requested.
    pub mode: CaptureMode,
    /// Tightly packed XRGB8888 pixels (`0x00RRGGBB`), length == `width * height`.
    pub pixels: Vec<u32>,
}

impl CapturedImage {
    /// Applies privacy redaction to `rect` (in captured image coordinates).
    #[inline]
    pub fn redact(&mut self, rect: Rect, style: RedactStyle) {
        redact_rect(&mut self.pixels, self.width, self.height, rect, style);
    }

    /// Applies a semi-transparent highlight marker over `rect` (in captured image coordinates).
    #[inline]
    pub fn highlight(&mut self, rect: Rect, color: u32, alpha: u8) {
        highlight_rect(&mut self.pixels, self.width, self.height, rect, color, alpha);
    }

    /// Draws a crisp `thickness`-pixel callout box around `rect` (in captured image coordinates).
    #[inline]
    pub fn outline(&mut self, rect: Rect, color: u32, thickness: u32) {
        outline_rect(&mut self.pixels, self.width, self.height, rect, color, thickness);
    }

    /// Encodes this captured image as a lossless 24-bit uncompressed BMP.
    #[inline]
    pub fn encode_bmp(&self) -> Result<Vec<u8>, CaptureError> {
        encode_bmp(self.width, self.height, &self.pixels)
    }

    /// Encodes this captured image as a lossless binary PPM (`P6`).
    #[inline]
    pub fn encode_ppm(&self) -> Result<Vec<u8>, CaptureError> {
        encode_ppm(self.width, self.height, &self.pixels)
    }
}

/// Extracts a tightly packed XRGB8888 image from a strided framebuffer using
/// fast row-slice copies (`copy_from_slice` / `extend_from_slice`).
///
/// - `fb`: source framebuffer pixels (`0x00RRGGBB` or `0xXXRRGGBB`).
/// - `fb_width`, `fb_height`: visible framebuffer dimensions in pixels.
/// - `fb_stride`: row pitch in pixels (`fb_stride >= fb_width`).
/// - `mode`: `FullScreen`, `Window(Rect)`, or `Region(Rect)`.
pub fn capture_xrgb(
    fb: &[u32],
    fb_width: u32,
    fb_height: u32,
    fb_stride: u32,
    mode: CaptureMode,
) -> Result<CapturedImage, CaptureError> {
    if fb_width == 0 || fb_height == 0 {
        return Err(CaptureError::EmptyRegion);
    }
    if fb_stride < fb_width {
        return Err(CaptureError::InvalidStride);
    }

    let stride = fb_stride as usize;
    let required_fb = (fb_height as usize - 1)
        .checked_mul(stride)
        .and_then(|v| v.checked_add(fb_width as usize))
        .ok_or(CaptureError::DimensionsTooLarge)?;
    if fb.len() < required_fb {
        return Err(CaptureError::BufferTooSmall);
    }

    let rect = mode.resolve_rect(fb_width, fb_height);
    if rect.is_empty() {
        return Err(CaptureError::EmptyRegion);
    }

    let w = rect.width as usize;
    let h = rect.height as usize;
    let ox = rect.x as usize;
    let oy = rect.y as usize;
    let total_pixels = w.checked_mul(h).ok_or(CaptureError::DimensionsTooLarge)?;

    let mut pixels = Vec::with_capacity(total_pixels);
    if ox == 0 && rect.width == fb_width && fb_stride == fb_width {
        // Fast path: contiguous slice copy when capturing full-width rows with zero pitch padding.
        let start = oy * stride;
        pixels.extend_from_slice(&fb[start..start + total_pixels]);
    } else {
        // Fast row-slice extraction: one contiguous memcpy per scanline.
        let mut src_row = oy * stride + ox;
        for _ in 0..h {
            pixels.extend_from_slice(&fb[src_row..src_row + w]);
            src_row += stride;
        }
    }

    Ok(CapturedImage {
        width: rect.width,
        height: rect.height,
        origin_x: rect.x as u32,
        origin_y: rect.y as u32,
        mode,
        pixels,
    })
}

/// Validates that `pixels` has at least `width * height` elements and returns `(w, h)`.
#[inline]
fn validate_surface(pixels: &[u32], width: u32, height: u32) -> Option<(usize, usize)> {
    if width == 0 || height == 0 {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let total = w.checked_mul(h)?;
    if pixels.len() < total {
        return None;
    }
    Some((w, h))
}

/// Fills an arbitrary `i64` coordinate box `[x0..x1, y0..y1)` clamped to `(w, h)`.
#[inline]
fn fill_clamped_i64(
    pixels: &mut [u32],
    w: usize,
    h: usize,
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    rgb: u32,
) {
    let bw = w as i64;
    let bh = h as i64;
    let cx0 = x0.clamp(0, bw) as usize;
    let cy0 = y0.clamp(0, bh) as usize;
    let cx1 = x1.clamp(0, bw) as usize;
    let cy1 = y1.clamp(0, bh) as usize;
    if cx1 <= cx0 || cy1 <= cy0 {
        return;
    }
    for y in cy0..cy1 {
        let row_start = y * w;
        pixels[row_start + cx0..row_start + cx1].fill(rgb);
    }
}

/// Applies privacy redaction (`Solid` or `Pixelate`) to `rect` in-place.
///
/// Out-of-bounds portions of `rect` are safely clamped; empty or out-of-bounds
/// rectangles are no-ops.
pub fn redact_rect(pixels: &mut [u32], width: u32, height: u32, rect: Rect, style: RedactStyle) {
    let Some((w, _h)) = validate_surface(pixels, width, height) else {
        return;
    };
    let clamped = rect.clamp_to_bounds(width, height);
    if clamped.is_empty() {
        return;
    }

    let x0 = clamped.x as usize;
    let y0 = clamped.y as usize;
    let x1 = x0 + clamped.width as usize;
    let y1 = y0 + clamped.height as usize;

    match style {
        RedactStyle::Solid(color) => {
            let rgb = color & 0x00FF_FFFF;
            for y in y0..y1 {
                let row_start = y * w;
                pixels[row_start + x0..row_start + x1].fill(rgb);
            }
        }
        RedactStyle::Pixelate(block_size) => {
            let bs = block_size.max(2) as usize;
            let mut by = y0;
            while by < y1 {
                let ty1 = (by + bs).min(y1);
                let mut bx = x0;
                while bx < x1 {
                    let tx1 = (bx + bs).min(x1);
                    let mut sum_r: u64 = 0;
                    let mut sum_g: u64 = 0;
                    let mut sum_b: u64 = 0;
                    let mut count: u64 = 0;

                    for y in by..ty1 {
                        let row = &pixels[y * w + bx..y * w + tx1];
                        for &px in row {
                            sum_r += ((px >> 16) & 0xFF) as u64;
                            sum_g += ((px >> 8) & 0xFF) as u64;
                            sum_b += (px & 0xFF) as u64;
                        }
                        count += row.len() as u64;
                    }

                    let half = count >> 1;
                    let avg_r = ((sum_r + half) / count) as u32;
                    let avg_g = ((sum_g + half) / count) as u32;
                    let avg_b = ((sum_b + half) / count) as u32;
                    let avg = (avg_r << 16) | (avg_g << 8) | avg_b;

                    for y in by..ty1 {
                        pixels[y * w + bx..y * w + tx1].fill(avg);
                    }
                    bx = tx1;
                }
                by = ty1;
            }
        }
    }
}

/// Blends a single source XRGB channel over a destination channel with `alpha` in `0..=255`.
#[inline(always)]
const fn blend_channel(src: u32, dst: u32, alpha: u32, inv_alpha: u32) -> u32 {
    (src * alpha + dst * inv_alpha + 127) / 255
}

/// Draws a semi-transparent highlight marker over `rect` in-place using exact
/// integer alpha compositing (`alpha = 0` is transparent, `255` is opaque).
pub fn highlight_rect(
    pixels: &mut [u32],
    width: u32,
    height: u32,
    rect: Rect,
    color: u32,
    alpha: u8,
) {
    if alpha == 0 {
        return;
    }
    let Some((w, _h)) = validate_surface(pixels, width, height) else {
        return;
    };
    let clamped = rect.clamp_to_bounds(width, height);
    if clamped.is_empty() {
        return;
    }

    let x0 = clamped.x as usize;
    let y0 = clamped.y as usize;
    let x1 = x0 + clamped.width as usize;
    let y1 = y0 + clamped.height as usize;

    let rgb = color & 0x00FF_FFFF;
    if alpha == 255 {
        for y in y0..y1 {
            let row_start = y * w;
            pixels[row_start + x0..row_start + x1].fill(rgb);
        }
        return;
    }

    let a = alpha as u32;
    let inv = 255 - a;
    let sr = (rgb >> 16) & 0xFF;
    let sg = (rgb >> 8) & 0xFF;
    let sb = rgb & 0xFF;

    for y in y0..y1 {
        let row = &mut pixels[y * w + x0..y * w + x1];
        for px in row.iter_mut() {
            let dst = *px;
            let dr = (dst >> 16) & 0xFF;
            let dg = (dst >> 8) & 0xFF;
            let db = dst & 0xFF;
            let r = blend_channel(sr, dr, a, inv);
            let g = blend_channel(sg, dg, a, inv);
            let b = blend_channel(sb, db, a, inv);
            *px = (r << 16) | (g << 8) | b;
        }
    }
}

/// Draws a crisp `thickness`-pixel inward callout outline around `rect` in-place.
///
/// Border strips are computed in unclipped `i64` coordinates before clipping to
/// `[0..width, 0..height]` so partially off-screen boxes clip geometrically
/// without shifting inward.
pub fn outline_rect(
    pixels: &mut [u32],
    width: u32,
    height: u32,
    rect: Rect,
    color: u32,
    thickness: u32,
) {
    if rect.is_empty() || thickness == 0 {
        return;
    }
    let Some((w, h)) = validate_surface(pixels, width, height) else {
        return;
    };

    let rgb = color & 0x00FF_FFFF;
    let x0 = rect.x as i64;
    let y0 = rect.y as i64;
    let x1 = x0 + rect.width as i64;
    let y1 = y0 + rect.height as i64;
    let t = thickness as i64;

    if t * 2 >= rect.width as i64 || t * 2 >= rect.height as i64 {
        fill_clamped_i64(pixels, w, h, x0, y0, x1, y1, rgb);
        return;
    }

    // Top border
    fill_clamped_i64(pixels, w, h, x0, y0, x1, y0 + t, rgb);
    // Bottom border
    fill_clamped_i64(pixels, w, h, x0, y1 - t, x1, y1, rgb);
    // Left border (between top and bottom)
    fill_clamped_i64(pixels, w, h, x0, y0 + t, x0 + t, y1 - t, rgb);
    // Right border (between top and bottom)
    fill_clamped_i64(pixels, w, h, x1 - t, y0 + t, x1, y1 - t, rgb);
}

/// Computes the 4-byte-aligned scanline byte stride for a 24-bit BMP of `width` pixels.
#[inline]
pub const fn bmp_row_stride_bytes(width: u32) -> Option<u64> {
    let raw = (width as u64).checked_mul(3);
    match raw {
        Some(r) => match r.checked_add(3) {
            Some(v) => Some(v & !3),
            None => None,
        },
        None => None,
    }
}

/// Encodes an XRGB8888 pixel slice as a lossless 24-bit uncompressed BMP (`BI_RGB`).
///
/// Uses standard bottom-up scanline order, BGR byte ordering, 4-byte padded rows,
/// and a 54-byte header (`14`-byte `BITMAPFILEHEADER` + `40`-byte `BITMAPINFOHEADER`).
pub fn encode_bmp(width: u32, height: u32, pixels: &[u32]) -> Result<Vec<u8>, CaptureError> {
    if width == 0 || height == 0 {
        return Err(CaptureError::EmptyRegion);
    }
    if width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err(CaptureError::DimensionsTooLarge);
    }
    let w = width as usize;
    let h = height as usize;
    let total_pixels = w.checked_mul(h).ok_or(CaptureError::DimensionsTooLarge)?;
    if pixels.len() < total_pixels {
        return Err(CaptureError::BufferTooSmall);
    }

    let raw_row_bytes = (width as u64)
        .checked_mul(3)
        .ok_or(CaptureError::DimensionsTooLarge)?;
    let padded_row_bytes = bmp_row_stride_bytes(width).ok_or(CaptureError::DimensionsTooLarge)?;
    let pad_bytes = (padded_row_bytes - raw_row_bytes) as usize;
    let image_size_u64 = padded_row_bytes
        .checked_mul(height as u64)
        .ok_or(CaptureError::DimensionsTooLarge)?;
    let file_size_u64 = (BMP_PIXEL_OFFSET as u64)
        .checked_add(image_size_u64)
        .ok_or(CaptureError::DimensionsTooLarge)?;

    if file_size_u64 > u32::MAX as u64 || file_size_u64 > usize::MAX as u64 {
        return Err(CaptureError::DimensionsTooLarge);
    }

    let file_size = file_size_u64 as u32;
    let image_size = image_size_u64 as u32;
    let mut out = Vec::with_capacity(file_size_u64 as usize);

    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // bfReserved1
    out.extend_from_slice(&0u16.to_le_bytes()); // bfReserved2
    out.extend_from_slice(&(BMP_PIXEL_OFFSET as u32).to_le_bytes());

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&(BMP_INFO_HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes()); // positive => bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&image_size.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes()); // biXPelsPerMeter (~72 DPI)
    out.extend_from_slice(&2835i32.to_le_bytes()); // biYPelsPerMeter (~72 DPI)
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    // Bottom-up 24-bit BGR scanlines with 4-byte zero padding.
    let pad_buf = [0u8; 3];
    for row in (0..h).rev() {
        let slice = &pixels[row * w..(row + 1) * w];
        for &px in slice {
            let b = (px & 0xFF) as u8;
            let g = ((px >> 8) & 0xFF) as u8;
            let r = ((px >> 16) & 0xFF) as u8;
            out.extend_from_slice(&[b, g, r]);
        }
        if pad_bytes > 0 {
            out.extend_from_slice(&pad_buf[..pad_bytes]);
        }
    }

    Ok(out)
}

/// Appends decimal ASCII representation of `n` to `out` without `core::fmt`.
#[inline]
fn push_u32_ascii(out: &mut Vec<u8>, mut n: u32) {
    let mut buf = [0u8; 10];
    let mut idx = buf.len();
    if n == 0 {
        out.push(b'0');
        return;
    }
    while n > 0 {
        idx -= 1;
        buf[idx] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    out.extend_from_slice(&buf[idx..]);
}

/// Encodes an XRGB8888 pixel slice as a lossless binary PPM (`P6`) image.
///
/// Header format: `"P6\n<width> <height>\n255\n"` followed by top-down packed
/// 24-bit RGB bytes (`width * height * 3` bytes).
pub fn encode_ppm(width: u32, height: u32, pixels: &[u32]) -> Result<Vec<u8>, CaptureError> {
    if width == 0 || height == 0 {
        return Err(CaptureError::EmptyRegion);
    }
    let w = width as usize;
    let h = height as usize;
    let total_pixels = w.checked_mul(h).ok_or(CaptureError::DimensionsTooLarge)?;
    if pixels.len() < total_pixels {
        return Err(CaptureError::BufferTooSmall);
    }
    let rgb_bytes = total_pixels
        .checked_mul(3)
        .ok_or(CaptureError::DimensionsTooLarge)?;

    let mut header = Vec::with_capacity(32);
    header.extend_from_slice(b"P6\n");
    push_u32_ascii(&mut header, width);
    header.push(b' ');
    push_u32_ascii(&mut header, height);
    header.extend_from_slice(b"\n255\n");

    let total_len = header
        .len()
        .checked_add(rgb_bytes)
        .ok_or(CaptureError::DimensionsTooLarge)?;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&header);

    for &px in &pixels[..total_pixels] {
        let r = ((px >> 16) & 0xFF) as u8;
        let g = ((px >> 8) & 0xFF) as u8;
        let b = (px & 0xFF) as u8;
        out.extend_from_slice(&[r, g, b]);
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Builds a deterministic test framebuffer where pixel `(x, y)` encodes
    /// `0x00_RR_GG_BB` with `R = x as u8`, `G = y as u8`, `B = (x ^ y) as u8`.
    fn make_pattern_fb(width: u32, height: u32, stride: u32) -> Vec<u32> {
        let mut fb = vec![0x00DE_ADBE; (stride as usize) * (height as usize)];
        for y in 0..height {
            for x in 0..width {
                let r = (x & 0xFF) as u32;
                let g = (y & 0xFF) as u32;
                let b = ((x ^ y) & 0xFF) as u32;
                fb[(y * stride + x) as usize] = (r << 16) | (g << 8) | b;
            }
        }
        fb
    }

    #[test]
    fn capture_fullscreen_and_strided_pitch() {
        // Unpadded fast path (stride == width)
        let fb_tight = make_pattern_fb(16, 10, 16);
        let cap_tight = capture_xrgb(&fb_tight, 16, 10, 16, CaptureMode::FullScreen).unwrap();
        assert_eq!(cap_tight.width, 16);
        assert_eq!(cap_tight.height, 10);
        assert_eq!(cap_tight.origin_x, 0);
        assert_eq!(cap_tight.origin_y, 0);
        assert_eq!(cap_tight.pixels, fb_tight);

        // Padded GPU scanout pitch (stride > width)
        let fb_padded = make_pattern_fb(16, 10, 24);
        let cap_padded = capture_xrgb(&fb_padded, 16, 10, 24, CaptureMode::FullScreen).unwrap();
        assert_eq!(cap_padded.width, 16);
        assert_eq!(cap_padded.height, 10);
        assert_eq!(cap_padded.pixels, fb_tight);
    }

    #[test]
    fn capture_window_and_region_exact_clamping() {
        let fb = make_pattern_fb(32, 24, 40);

        // Window partially off top-left
        let win = capture_xrgb(
            &fb,
            32,
            24,
            40,
            CaptureMode::Window(Rect::new(-4, -2, 10, 8)),
        )
        .unwrap();
        assert_eq!((win.origin_x, win.origin_y, win.width, win.height), (0, 0, 6, 6));
        for y in 0..6u32 {
            for x in 0..6u32 {
                assert_eq!(win.pixels[(y * 6 + x) as usize], fb[(y * 40 + x) as usize]);
            }
        }

        // Region extending past bottom-right
        let reg = capture_xrgb(
            &fb,
            32,
            24,
            40,
            CaptureMode::Region(Rect::new(28, 20, 100, 50)),
        )
        .unwrap();
        assert_eq!((reg.origin_x, reg.origin_y, reg.width, reg.height), (28, 20, 4, 4));
        for y in 0..4u32 {
            for x in 0..4u32 {
                let src = fb[((20 + y) * 40 + (28 + x)) as usize];
                assert_eq!(reg.pixels[(y * 4 + x) as usize], src);
            }
        }

        // Reverse drag normalization
        let rev = Rect::from_points(20, 15, 10, 5);
        assert_eq!(rev, Rect::new(10, 5, 10, 10));

        // Completely out-of-bounds or zero-sized returns EmptyRegion
        assert_eq!(
            capture_xrgb(&fb, 32, 24, 40, CaptureMode::Region(Rect::new(32, 0, 10, 10))),
            Err(CaptureError::EmptyRegion)
        );
        assert_eq!(
            capture_xrgb(&fb, 32, 24, 40, CaptureMode::Window(Rect::new(-20, -20, 10, 10))),
            Err(CaptureError::EmptyRegion)
        );
        assert_eq!(
            capture_xrgb(&fb, 32, 24, 40, CaptureMode::Region(Rect::new(5, 5, 0, 10))),
            Err(CaptureError::EmptyRegion)
        );
    }

    #[test]
    fn capture_error_validation() {
        let fb = vec![0u32; 10];
        assert_eq!(
            capture_xrgb(&fb, 0, 10, 10, CaptureMode::FullScreen),
            Err(CaptureError::EmptyRegion)
        );
        assert_eq!(
            capture_xrgb(&fb, 8, 2, 4, CaptureMode::FullScreen),
            Err(CaptureError::InvalidStride)
        );
        assert_eq!(
            capture_xrgb(&fb, 8, 2, 8, CaptureMode::FullScreen),
            Err(CaptureError::BufferTooSmall)
        );
        // Overflow-safe extreme coordinates clamp cleanly instead of panicking
        let clamped = Rect::new(i32::MIN, i32::MAX, u32::MAX, u32::MAX).clamp_to_bounds(1920, 1080);
        assert!(clamped.is_empty());
    }

    #[test]
    fn redact_solid_black_and_pixelate() {
        // 8x8 image: left half white, right half black inside a 4x4 region
        let mut pixels = vec![0x0011_2233u32; 8 * 8];
        for y in 2..6 {
            for x in 2..6 {
                pixels[y * 8 + x] = if x < 4 { 0x00FF_FFFF } else { 0x0000_0000 };
            }
        }

        // Pixelate 4x4 region with 4x4 block -> average of 8 white + 8 black = 128 (0x808080)
        let mut pix_copy = pixels.clone();
        redact_rect(
            &mut pix_copy,
            8,
            8,
            Rect::new(2, 2, 4, 4),
            RedactStyle::Pixelate(4),
        );
        for y in 0..8 {
            for x in 0..8 {
                if (2..6).contains(&x) && (2..6).contains(&y) {
                    assert_eq!(pix_copy[y * 8 + x], 0x0080_8080);
                } else {
                    assert_eq!(pix_copy[y * 8 + x], 0x0011_2233);
                }
            }
        }

        // Solid black redaction completely erases pixels inside rect
        redact_rect(
            &mut pixels,
            8,
            8,
            Rect::new(2, 2, 4, 4),
            RedactStyle::SOLID_BLACK,
        );
        for y in 0..8 {
            for x in 0..8 {
                if (2..6).contains(&x) && (2..6).contains(&y) {
                    assert_eq!(pixels[y * 8 + x], 0x0000_0000);
                } else {
                    assert_eq!(pixels[y * 8 + x], 0x0011_2233);
                }
            }
        }
    }

    #[test]
    fn highlight_rect_exact_alpha_blending() {
        let mut pixels = vec![0x0000_0000u32; 6 * 6];
        // Alpha 0 -> no change
        highlight_rect(&mut pixels, 6, 6, Rect::new(1, 1, 4, 4), HIGHLIGHT_YELLOW, 0);
        assert!(pixels.iter().all(|&p| p == 0));

        // Alpha 255 -> exact opaque color
        highlight_rect(&mut pixels, 6, 6, Rect::new(1, 1, 2, 2), HIGHLIGHT_YELLOW, 255);
        assert_eq!(pixels[1 * 6 + 1], HIGHLIGHT_YELLOW);
        assert_eq!(pixels[0], 0);

        // Alpha 128 over white (0xFFFFFF) with pure red (0xFF0000):
        // R = 255, G = (0*128 + 255*127 + 127)/255 = 127, B = 127
        let mut white = vec![0x00FF_FFFFu32; 4 * 4];
        highlight_rect(&mut white, 4, 4, Rect::new(1, 1, 2, 2), 0x00FF_0000, 128);
        assert_eq!(white[1 * 4 + 1], 0x00FF_7F7F);
        assert_eq!(white[0], 0x00FF_FFFF);
    }

    #[test]
    fn outline_rect_crisp_2px_and_partial_clipping() {
        let mut pixels = vec![0x0000_0000u32; 10 * 10];
        let color = OUTLINE_ACCENT_CRIMSON;
        outline_rect(
            &mut pixels,
            10,
            10,
            Rect::new(1, 1, 8, 8),
            color,
            OUTLINE_DEFAULT_THICKNESS,
        );

        for y in 0..10 {
            for x in 0..10 {
                let in_outer = (1..9).contains(&x) && (1..9).contains(&y);
                let in_inner = (3..7).contains(&x) && (3..7).contains(&y);
                let expected = if in_outer && !in_inner { color } else { 0 };
                assert_eq!(pixels[y * 10 + x], expected, "mismatch at ({x}, {y})");
            }
        }

        // Partially off-screen left edge (-1, 2, 6, 6) with 2px border:
        // only 1 px of the left border should appear at x=0, interior at x=1..3 stays 0.
        let mut clipped = vec![0x0000_0000u32; 10 * 10];
        outline_rect(&mut clipped, 10, 10, Rect::new(-1, 2, 6, 6), color, 2);
        assert_eq!(clipped[4 * 10 + 0], color); // clipped left border (1px visible)
        assert_eq!(clipped[4 * 10 + 1], 0); // interior remains untouched
        assert_eq!(clipped[4 * 10 + 2], 0);
        assert_eq!(clipped[4 * 10 + 3], color); // right border x=3..5
        assert_eq!(clipped[4 * 10 + 4], color);
    }

    #[test]
    fn encode_bmp_exact_headers_padding_and_bgr_bottom_up() {
        // 3x2 image: raw row = 9 bytes, padded row = 12 bytes (3 bytes padding per row).
        // Row 0 (top):    Red, Green, Blue
        // Row 1 (bottom): White, Black, 0x123456
        let pixels = [
            0x00FF_0000, 0x0000_FF00, 0x0000_00FF,
            0x00FF_FFFF, 0x0000_0000, 0x0012_3456,
        ];
        let bmp = encode_bmp(3, 2, &pixels).unwrap();

        let expected_image_size: u32 = 12 * 2;
        let expected_file_size: u32 = 54 + expected_image_size;
        assert_eq!(bmp.len(), expected_file_size as usize);

        // BITMAPFILEHEADER
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), expected_file_size);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);

        // BITMAPINFOHEADER
        assert_eq!(u32::from_le_bytes(bmp[14..18].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(bmp[18..22].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(bmp[22..26].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(bmp[26..28].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bmp[28..30].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(bmp[30..34].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bmp[34..38].try_into().unwrap()), expected_image_size);

        // Bottom row first (row 1): White, Black, 0x123456 (BGR: 0x56, 0x34, 0x12) + 3 pad bytes
        assert_eq!(
            &bmp[54..66],
            &[
                0xFF, 0xFF, 0xFF,
                0x00, 0x00, 0x00,
                0x56, 0x34, 0x12,
                0x00, 0x00, 0x00,
            ]
        );
        // Top row second (row 0): Red (0,0,FF), Green (0,FF,0), Blue (FF,0,0) + 3 pad bytes
        assert_eq!(
            &bmp[66..78],
            &[
                0x00, 0x00, 0xFF,
                0x00, 0xFF, 0x00,
                0xFF, 0x00, 0x00,
                0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn encode_bmp_all_row_padding_moduli() {
        // Test widths 1, 2, 3, 4 covering padding = 1, 2, 3, 0 bytes respectively.
        for width in 1..=4u32 {
            let pixels = vec![0x00AA_BBCC; width as usize];
            let bmp = encode_bmp(width, 1, &pixels).unwrap();
            let expected_stride = ((width * 3 + 3) & !3) as usize;
            assert_eq!(bmp.len(), 54 + expected_stride);
            assert_eq!(
                u32::from_le_bytes(bmp[34..38].try_into().unwrap()) as usize,
                expected_stride
            );
        }
    }

    #[test]
    fn encode_ppm_exact_header_and_rgb_payload() {
        let pixels = [
            0x00FF_0000, 0x0000_FF00,
            0x0000_00FF, 0x0012_3456,
        ];
        let ppm = encode_ppm(2, 2, &pixels).unwrap();
        let expected_header = b"P6\n2 2\n255\n";
        assert_eq!(&ppm[..expected_header.len()], expected_header);
        assert_eq!(
            &ppm[expected_header.len()..],
            &[
                0xFF, 0x00, 0x00,
                0x00, 0xFF, 0x00,
                0x00, 0x00, 0xFF,
                0x12, 0x34, 0x56,
            ]
        );
    }

    #[test]
    fn end_to_end_capture_annotate_and_encode() {
        let fb = make_pattern_fb(20, 12, 24);
        let mut cap = capture_xrgb(
            &fb,
            20,
            12,
            24,
            CaptureMode::Region(Rect::new(4, 2, 12, 8)),
        )
        .unwrap();

        cap.redact(Rect::new(1, 1, 4, 2), RedactStyle::SOLID_BLACK);
        cap.highlight(Rect::new(6, 1, 4, 2), HIGHLIGHT_YELLOW, HIGHLIGHT_DEFAULT_ALPHA);
        cap.outline(Rect::new(0, 0, 12, 8), OUTLINE_ACCENT_CRIMSON, 2);

        // Top-left corner is crimson outline
        assert_eq!(cap.pixels[0], OUTLINE_ACCENT_CRIMSON);
        // Encoders succeed and produce exact byte counts
        let bmp = cap.encode_bmp().unwrap();
        let ppm = cap.encode_ppm().unwrap();
        assert_eq!(bmp.len(), 54 + 12 * 3 * 8); // 12*3 = 36, already 4-byte aligned
        assert_eq!(ppm.len(), b"P6\n12 8\n255\n".len() + 12 * 8 * 3);
    }
}
