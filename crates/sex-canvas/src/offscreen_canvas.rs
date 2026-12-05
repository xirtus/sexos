// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` HTML5 `OffscreenCanvas`, transferable `ImageBitmap`
//! (zero-copy ownership move with detached-buffer guard), and full Porter-Duff
//! + W3C Compositing and Blending Level 1 `GlobalCompositeOperation` pipeline.

use alloc::vec;
use alloc::vec::Vec;

use crate::canvas_filters::{
    apply_filter_chain, parse_css_filter_list, CanvasFilter, FilterParseError,
};
use crate::Color;

/// Errors returned by [`OffscreenCanvas`] and [`ImageBitmap`] operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffscreenCanvasError {
    /// Width or height was zero or `width * height` overflowed `usize`.
    InvalidDimensions,
    /// The canvas backing store was transferred via
    /// [`OffscreenCanvas::transfer_to_image_bitmap`] and is currently detached.
    BufferDetached,
    /// The source [`ImageBitmap`] was closed and no longer holds pixel data.
    BitmapClosed,
}

/// HTML5 Canvas2D `globalCompositeOperation` modes (Porter-Duff + W3C
/// separable blend modes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlobalCompositeOperation {
    #[default]
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    Xor,
    Copy,
    Lighter,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
}

impl GlobalCompositeOperation {
    /// Parses a standard HTML5 Canvas2D `globalCompositeOperation` string.
    pub fn from_css_name(name: &str) -> Option<Self> {
        let s = name.trim();
        if s.eq_ignore_ascii_case("source-over") {
            Some(Self::SourceOver)
        } else if s.eq_ignore_ascii_case("source-in") {
            Some(Self::SourceIn)
        } else if s.eq_ignore_ascii_case("source-out") {
            Some(Self::SourceOut)
        } else if s.eq_ignore_ascii_case("source-atop") {
            Some(Self::SourceAtop)
        } else if s.eq_ignore_ascii_case("destination-over") {
            Some(Self::DestinationOver)
        } else if s.eq_ignore_ascii_case("destination-in") {
            Some(Self::DestinationIn)
        } else if s.eq_ignore_ascii_case("destination-out") {
            Some(Self::DestinationOut)
        } else if s.eq_ignore_ascii_case("xor") {
            Some(Self::Xor)
        } else if s.eq_ignore_ascii_case("copy") {
            Some(Self::Copy)
        } else if s.eq_ignore_ascii_case("lighter") {
            Some(Self::Lighter)
        } else if s.eq_ignore_ascii_case("multiply") {
            Some(Self::Multiply)
        } else if s.eq_ignore_ascii_case("screen") {
            Some(Self::Screen)
        } else if s.eq_ignore_ascii_case("overlay") {
            Some(Self::Overlay)
        } else if s.eq_ignore_ascii_case("darken") {
            Some(Self::Darken)
        } else if s.eq_ignore_ascii_case("lighten") {
            Some(Self::Lighten)
        } else {
            None
        }
    }

    /// Returns the canonical HTML5 Canvas2D string name for this mode.
    pub const fn as_css_name(self) -> &'static str {
        match self {
            Self::SourceOver => "source-over",
            Self::SourceIn => "source-in",
            Self::SourceOut => "source-out",
            Self::SourceAtop => "source-atop",
            Self::DestinationOver => "destination-over",
            Self::DestinationIn => "destination-in",
            Self::DestinationOut => "destination-out",
            Self::Xor => "xor",
            Self::Copy => "copy",
            Self::Lighter => "lighter",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::Darken => "darken",
            Self::Lighten => "lighten",
        }
    }
}

#[inline]
fn unpack_premul_f32(px: u32) -> (f32, f32, f32, f32) {
    const INV255: f32 = 1.0 / 255.0;
    (
        ((px >> 24) & 0xFF) as f32 * INV255,
        ((px >> 16) & 0xFF) as f32 * INV255,
        ((px >> 8) & 0xFF) as f32 * INV255,
        (px & 0xFF) as f32 * INV255,
    )
}

#[inline]
fn pack_premul_f32(a: f32, r: f32, g: f32, b: f32) -> u32 {
    let oa = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    if oa == 0 {
        return 0;
    }
    let or = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let og = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let ob = (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    (oa.min(255) << 24) | (or.min(oa) << 16) | (og.min(oa) << 8) | ob.min(oa)
}

#[inline]
fn scale_premul_alpha(px: u32, alpha: f32) -> u32 {
    if alpha >= 1.0 {
        return px;
    }
    if alpha <= 0.0 || px == 0 {
        return 0;
    }
    let (a, r, g, b) = unpack_premul_f32(px);
    pack_premul_f32(a * alpha, r * alpha, g * alpha, b * alpha)
}

#[inline]
fn blend_channel(cb: f32, cs: f32, op: GlobalCompositeOperation) -> f32 {
    match op {
        GlobalCompositeOperation::Multiply => cb * cs,
        GlobalCompositeOperation::Screen => cb + cs - cb * cs,
        GlobalCompositeOperation::Overlay => {
            if cb <= 0.5 {
                2.0 * cb * cs
            } else {
                1.0 - 2.0 * (1.0 - cb) * (1.0 - cs)
            }
        }
        GlobalCompositeOperation::Darken => cb.min(cs),
        GlobalCompositeOperation::Lighten => cb.max(cs),
        _ => cs,
    }
}

/// Composites a single premultiplied `0xAARRGGBB` source pixel onto a
/// premultiplied `0xAARRGGBB` destination pixel using `op`.
#[inline]
pub fn composite_pixel(src: u32, dst: u32, op: GlobalCompositeOperation) -> u32 {
    let (sa, sr, sg, sb) = unpack_premul_f32(src);
    let (da, dr, dg, db) = unpack_premul_f32(dst);

    match op {
        // Porter-Duff: C_out = F_s * C_s + F_d * C_d
        GlobalCompositeOperation::SourceOver
        | GlobalCompositeOperation::SourceIn
        | GlobalCompositeOperation::SourceOut
        | GlobalCompositeOperation::SourceAtop
        | GlobalCompositeOperation::DestinationOver
        | GlobalCompositeOperation::DestinationIn
        | GlobalCompositeOperation::DestinationOut
        | GlobalCompositeOperation::Xor
        | GlobalCompositeOperation::Copy
        | GlobalCompositeOperation::Lighter => {
            let (fs, fd) = match op {
                GlobalCompositeOperation::SourceOver => (1.0, 1.0 - sa),
                GlobalCompositeOperation::SourceIn => (da, 0.0),
                GlobalCompositeOperation::SourceOut => (1.0 - da, 0.0),
                GlobalCompositeOperation::SourceAtop => (da, 1.0 - sa),
                GlobalCompositeOperation::DestinationOver => (1.0 - da, 1.0),
                GlobalCompositeOperation::DestinationIn => (0.0, sa),
                GlobalCompositeOperation::DestinationOut => (0.0, 1.0 - sa),
                GlobalCompositeOperation::Xor => (1.0 - da, 1.0 - sa),
                GlobalCompositeOperation::Copy => (1.0, 0.0),
                GlobalCompositeOperation::Lighter => (1.0, 1.0),
                _ => (1.0, 1.0 - sa),
            };
            pack_premul_f32(
                fs * sa + fd * da,
                fs * sr + fd * dr,
                fs * sg + fd * dg,
                fs * sb + fd * db,
            )
        }
        // W3C Separable Blend Modes (Compositing & Blending Level 1 §5 & §10):
        //   a_o = sa + da - sa * da
        //   c_o = sr * (1 - da) + dr * (1 - sa) + sa * da * B(cb, cs)
        GlobalCompositeOperation::Multiply
        | GlobalCompositeOperation::Screen
        | GlobalCompositeOperation::Overlay
        | GlobalCompositeOperation::Darken
        | GlobalCompositeOperation::Lighten => {
            if sa == 0.0 {
                return dst;
            }
            if da == 0.0 {
                return src;
            }
            let cs_r = (sr / sa).clamp(0.0, 1.0);
            let cs_g = (sg / sa).clamp(0.0, 1.0);
            let cs_b = (sb / sa).clamp(0.0, 1.0);
            let cb_r = (dr / da).clamp(0.0, 1.0);
            let cb_g = (dg / da).clamp(0.0, 1.0);
            let cb_b = (db / da).clamp(0.0, 1.0);

            let br = blend_channel(cb_r, cs_r, op);
            let bg = blend_channel(cb_g, cs_g, op);
            let bb = blend_channel(cb_b, cs_b, op);

            let inv_da = 1.0 - da;
            let inv_sa = 1.0 - sa;
            let sada = sa * da;
            let ao = sa + da - sada;
            let ro = sr * inv_da + dr * inv_sa + sada * br;
            let go = sg * inv_da + dg * inv_sa + sada * bg;
            let bo = sb * inv_da + db * inv_sa + sada * bb;
            pack_premul_f32(ao, ro, go, bo)
        }
    }
}

/// Composites a source premultiplied `0xAARRGGBB` buffer onto a strided
/// destination buffer at `(dx, dy)` using `op` and `global_alpha`.
#[allow(clippy::too_many_arguments)]
pub fn composite_buffer(
    src: &[u32],
    src_width: u32,
    src_height: u32,
    dst: &mut [u32],
    dst_width: u32,
    dst_height: u32,
    dst_stride: u32,
    dx: i32,
    dy: i32,
    op: GlobalCompositeOperation,
    global_alpha: f32,
) {
    if src_width == 0 || src_height == 0 || dst_width == 0 || dst_height == 0 || dst_stride == 0 {
        return;
    }
    let Some(src_len) = (src_width as usize).checked_mul(src_height as usize) else {
        return;
    };
    if src.len() < src_len {
        return;
    }
    let rows = dst.len() / dst_stride as usize;
    let dst_h = dst_height.min(rows as u32);
    let dst_w = dst_width.min(dst_stride);

    let sx0 = (-dx).max(0) as u32;
    let sy0 = (-dy).max(0) as u32;
    let dx0 = dx.max(0) as u32;
    let dy0 = dy.max(0) as u32;
    if sx0 >= src_width || sy0 >= src_height || dx0 >= dst_w || dy0 >= dst_h {
        return;
    }

    let w = (src_width - sx0).min(dst_w - dx0) as usize;
    let h = (src_height - sy0).min(dst_h - dy0);
    let alpha = global_alpha.clamp(0.0, 1.0);

    for row in 0..h {
        let s_off = ((sy0 + row) * src_width + sx0) as usize;
        let d_off = ((dy0 + row) * dst_stride + dx0) as usize;
        for col in 0..w {
            let s_px = scale_premul_alpha(src[s_off + col], alpha);
            let d_slot = &mut dst[d_off + col];
            *d_slot = composite_pixel(s_px, *d_slot, op);
        }
    }
}

/// An immutable, transferable premultiplied `0xAARRGGBB` bitmap produced by
/// [`OffscreenCanvas::transfer_to_image_bitmap`] via zero-copy ownership move.
#[derive(Clone, Debug)]
pub struct ImageBitmap {
    pixels: Option<Vec<u32>>,
    width: u32,
    height: u32,
}

impl ImageBitmap {
    /// Constructs an [`ImageBitmap`] directly from an owned premultiplied pixel
    /// buffer with zero copy.
    pub fn from_pixels(
        pixels: Vec<u32>,
        width: u32,
        height: u32,
    ) -> Result<Self, OffscreenCanvasError> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(OffscreenCanvasError::InvalidDimensions)?;
        if len == 0 || pixels.len() != len {
            return Err(OffscreenCanvasError::InvalidDimensions);
        }
        Ok(Self {
            pixels: Some(pixels),
            width,
            height,
        })
    }

    /// Returns `true` if [`Self::close`] has released the backing buffer.
    #[inline]
    pub fn is_closed(&self) -> bool {
        self.pixels.is_none()
    }

    /// Width in pixels (`0` if closed).
    #[inline]
    pub fn width(&self) -> u32 {
        if self.pixels.is_some() {
            self.width
        } else {
            0
        }
    }

    /// Height in pixels (`0` if closed).
    #[inline]
    pub fn height(&self) -> u32 {
        if self.pixels.is_some() {
            self.height
        } else {
            0
        }
    }

    /// Borrows the underlying premultiplied pixel slice, or `None` if closed.
    #[inline]
    pub fn pixels(&self) -> Option<&[u32]> {
        self.pixels.as_deref()
    }

    /// Reads the premultiplied word at `(x, y)`, or `None` if closed or out of
    /// bounds.
    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        let buf = self.pixels.as_deref()?;
        if x < self.width && y < self.height {
            Some(buf[(y * self.width + x) as usize])
        } else {
            None
        }
    }

    /// Returns the raw pointer to the backing pixel allocation (useful for
    /// verifying zero-copy transfer identity).
    #[inline]
    pub fn buffer_ptr(&self) -> Option<*const u32> {
        self.pixels.as_ref().map(|v| v.as_ptr())
    }

    /// Releases the underlying pixel memory, marking this bitmap closed.
    pub fn close(&mut self) {
        self.pixels = None;
        self.width = 0;
        self.height = 0;
    }

    /// Consumes this bitmap and returns its owned pixel buffer without copying.
    pub fn into_pixels(self) -> Option<Vec<u32>> {
        self.pixels
    }
}

/// HTML5-compatible offscreen 2D drawing surface with transferable
/// [`ImageBitmap`] ownership, detached-buffer guard, CSS filter chain, and
/// [`GlobalCompositeOperation`] blending.
#[derive(Clone, Debug)]
pub struct OffscreenCanvas {
    pixels: Option<Vec<u32>>,
    width: u32,
    height: u32,
    global_composite_operation: GlobalCompositeOperation,
    global_alpha: f32,
    filter: Vec<CanvasFilter>,
}

impl OffscreenCanvas {
    /// Allocates a new transparent `width × height` offscreen canvas.
    pub fn new(width: u32, height: u32) -> Result<Self, OffscreenCanvasError> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(OffscreenCanvasError::InvalidDimensions)?;
        if len == 0 {
            return Err(OffscreenCanvasError::InvalidDimensions);
        }
        Ok(Self {
            pixels: Some(vec![0u32; len]),
            width,
            height,
            global_composite_operation: GlobalCompositeOperation::SourceOver,
            global_alpha: 1.0,
            filter: Vec::new(),
        })
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Returns `true` after [`Self::transfer_to_image_bitmap`] has moved the
    /// backing store out and before [`Self::reallocate`] is called.
    #[inline]
    pub fn is_detached(&self) -> bool {
        self.pixels.is_none()
    }

    /// Returns the raw pointer to the backing pixel buffer, or `None` if
    /// detached.
    #[inline]
    pub fn buffer_ptr(&self) -> Option<*const u32> {
        self.pixels.as_ref().map(|v| v.as_ptr())
    }

    #[inline]
    pub fn pixels(&self) -> Result<&[u32], OffscreenCanvasError> {
        self.pixels
            .as_deref()
            .ok_or(OffscreenCanvasError::BufferDetached)
    }

    #[inline]
    pub fn pixels_mut(&mut self) -> Result<&mut [u32], OffscreenCanvasError> {
        self.pixels
            .as_deref_mut()
            .ok_or(OffscreenCanvasError::BufferDetached)
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Result<Option<u32>, OffscreenCanvasError> {
        let buf = self.pixels()?;
        Ok((x < self.width && y < self.height).then(|| buf[(y * self.width + x) as usize]))
    }

    #[inline]
    pub fn global_composite_operation(&self) -> GlobalCompositeOperation {
        self.global_composite_operation
    }

    #[inline]
    pub fn set_global_composite_operation(&mut self, op: GlobalCompositeOperation) {
        self.global_composite_operation = op;
    }

    #[inline]
    pub fn global_alpha(&self) -> f32 {
        self.global_alpha
    }

    /// Sets `globalAlpha` per HTML5 Canvas2D (ignores NaN/non-finite, clamps
    /// to `[0.0, 1.0]`).
    #[inline]
    pub fn set_global_alpha(&mut self, alpha: f32) {
        if alpha.is_finite() {
            self.global_alpha = alpha.clamp(0.0, 1.0);
        }
    }

    /// Sets the active [`CanvasFilter`] chain.
    pub fn set_filter(&mut self, filters: Vec<CanvasFilter>) {
        self.filter = filters;
    }

    /// Parses and installs a CSS filter string (e.g. `"blur(2px) sepia(50%)"`).
    pub fn set_css_filter(&mut self, css: &str) -> Result<(), FilterParseError> {
        self.filter = parse_css_filter_list(css)?;
        Ok(())
    }

    /// Returns the currently active filter chain.
    #[inline]
    pub fn filter(&self) -> &[CanvasFilter] {
        &self.filter
    }

    /// Replaces every pixel in the backing store with `color` (ignoring
    /// composite mode and filter).
    pub fn clear(&mut self, color: Color) -> Result<(), OffscreenCanvasError> {
        let buf = self.pixels_mut()?;
        buf.fill(color.premultiplied());
        Ok(())
    }

    /// Fills an axis-aligned rectangle using `global_composite_operation`,
    /// `global_alpha`, and (if non-empty) the active CSS filter chain.
    pub fn fill_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: Color,
    ) -> Result<(), OffscreenCanvasError> {
        if self.pixels.is_none() {
            return Err(OffscreenCanvasError::BufferDetached);
        }
        if w <= 0 || h <= 0 {
            return Ok(());
        }

        let op = self.global_composite_operation;
        let alpha = self.global_alpha;

        if self.filter.is_empty() {
            let src_px = scale_premul_alpha(color.premultiplied(), alpha);
            let x0 = x.max(0) as u32;
            let y0 = y.max(0) as u32;
            let x1 = (x.saturating_add(w)).max(0).min(self.width as i32) as u32;
            let y1 = (y.saturating_add(h)).max(0).min(self.height as i32) as u32;
            // Operators such as `copy`, `source-in` and `destination-in` change pixels
            // where the source is transparent, so outside the rectangle they must be
            // composited with a transparent source too (as the filtered path does).
            let unbounded = composite_pixel(0, 0xFF80_8080, op) != 0xFF80_8080
                || composite_pixel(0, 0x4020_2020, op) != 0x4020_2020;
            if !unbounded && (x0 >= x1 || y0 >= y1) {
                return Ok(());
            }
            let (width, height) = (self.width, self.height);
            let buf = self.pixels_mut()?;
            let (ry0, ry1, rx0, rx1) = if unbounded { (0, height, 0, width) } else { (y0, y1, x0, x1) };
            for py in ry0..ry1 {
                let row = (py * width) as usize;
                for px in rx0..rx1 {
                    let inside = px >= x0 && px < x1 && py >= y0 && py < y1;
                    let slot = &mut buf[row + px as usize];
                    *slot = composite_pixel(if inside { src_px } else { 0 }, *slot, op);
                }
            }
            return Ok(());
        }

        // Filtered draw: rasterize into a scratch layer, run the filter chain,
        // then composite onto the canvas.
        let cw = self.width as usize;
        let ch = self.height as usize;
        let mut scratch = vec![0u32; cw * ch];
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let x1 = (x.saturating_add(w)).max(0).min(self.width as i32) as usize;
        let y1 = (y.saturating_add(h)).max(0).min(self.height as i32) as usize;
        let fill_px = color.premultiplied();
        for py in y0..y1 {
            let row = py * cw;
            for px in x0..x1 {
                scratch[row + px] = fill_px;
            }
        }
        apply_filter_chain(&mut scratch, cw, ch, &self.filter);
        let width = self.width;
        let height = self.height;
        let buf = self.pixels_mut()?;
        composite_buffer(
            &scratch, width, height, buf, width, height, width, 0, 0, op, alpha,
        );
        Ok(())
    }

    /// Draws an [`ImageBitmap`] at `(dx, dy)` using the active
    /// `global_composite_operation`, `global_alpha`, and (if non-empty) CSS
    /// filter chain.
    pub fn draw_image_bitmap(
        &mut self,
        bitmap: &ImageBitmap,
        dx: i32,
        dy: i32,
    ) -> Result<(), OffscreenCanvasError> {
        if self.pixels.is_none() {
            return Err(OffscreenCanvasError::BufferDetached);
        }
        let src_pixels = bitmap.pixels().ok_or(OffscreenCanvasError::BitmapClosed)?;
        let sw = bitmap.width();
        let sh = bitmap.height();
        let op = self.global_composite_operation;
        let alpha = self.global_alpha;
        let width = self.width;
        let height = self.height;

        if self.filter.is_empty() {
            let buf = self.pixels_mut()?;
            composite_buffer(
                src_pixels, sw, sh, buf, width, height, width, dx, dy, op, alpha,
            );
        } else {
            let mut filtered = src_pixels.to_vec();
            apply_filter_chain(&mut filtered, sw as usize, sh as usize, &self.filter);
            let buf = self.pixels_mut()?;
            composite_buffer(
                &filtered, sw, sh, buf, width, height, width, dx, dy, op, alpha,
            );
        }
        Ok(())
    }

    /// Applies the active CSS filter chain directly in-place to the current
    /// backing store.
    pub fn apply_active_filter(&mut self) -> Result<(), OffscreenCanvasError> {
        if self.pixels.is_none() {
            return Err(OffscreenCanvasError::BufferDetached);
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let filters = self.filter.clone();
        let buf = self.pixels_mut()?;
        apply_filter_chain(buf, w, h, &filters);
        Ok(())
    }

    /// Transfers ownership of this canvas's pixel buffer into a new
    /// [`ImageBitmap`] with **zero copies**.
    ///
    /// After transfer, this canvas is marked **detached** (`is_detached() ==
    /// true`), and any subsequent read/draw/transfer returns
    /// `Err(OffscreenCanvasError::BufferDetached)` until [`Self::reallocate`]
    /// is called.
    pub fn transfer_to_image_bitmap(&mut self) -> Result<ImageBitmap, OffscreenCanvasError> {
        let pixels = self
            .pixels
            .take()
            .ok_or(OffscreenCanvasError::BufferDetached)?;
        Ok(ImageBitmap {
            pixels: Some(pixels),
            width: self.width,
            height: self.height,
        })
    }

    /// Allocates a fresh transparent backing buffer of `width × height`,
    /// re-attaching a detached canvas or resizing an existing one.
    pub fn reallocate(&mut self, width: u32, height: u32) -> Result<(), OffscreenCanvasError> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(OffscreenCanvasError::InvalidDimensions)?;
        if len == 0 {
            return Err(OffscreenCanvasError::InvalidDimensions);
        }
        self.pixels = Some(vec![0u32; len]);
        self.width = width;
        self.height = height;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq_u8(actual: u8, expected: u8, tol: u8, label: &str) {
        let diff = actual.abs_diff(expected);
        assert!(
            diff <= tol,
            "{label}: actual={actual}, expected={expected} (tol={tol})"
        );
    }

    fn unpack_u8(px: u32) -> (u8, u8, u8, u8) {
        (
            ((px >> 24) & 0xFF) as u8,
            ((px >> 16) & 0xFF) as u8,
            ((px >> 8) & 0xFF) as u8,
            (px & 0xFF) as u8,
        )
    }

    #[test]
    fn transfer_to_image_bitmap_is_zero_copy_and_enforces_detached_guard() {
        let mut canvas = OffscreenCanvas::new(8, 8).unwrap();
        canvas.fill_rect(0, 0, 8, 8, Color::rgb(12, 34, 56)).unwrap();
        let orig_ptr = canvas.buffer_ptr().expect("attached ptr");

        let mut bitmap = canvas.transfer_to_image_bitmap().unwrap();
        assert!(canvas.is_detached());
        assert_eq!(canvas.buffer_ptr(), None);
        // Zero-copy guarantee: same heap allocation pointer!
        assert_eq!(bitmap.buffer_ptr(), Some(orig_ptr));
        assert_eq!(bitmap.width(), 8);
        assert_eq!(bitmap.height(), 8);
        assert_eq!(bitmap.pixel(3, 4), Some(Color::rgb(12, 34, 56).premultiplied()));

        // Detached-buffer guard blocks all subsequent operations.
        assert_eq!(
            canvas.transfer_to_image_bitmap().unwrap_err(),
            OffscreenCanvasError::BufferDetached
        );
        assert_eq!(
            canvas.pixels().unwrap_err(),
            OffscreenCanvasError::BufferDetached
        );
        assert_eq!(
            canvas.clear(Color::BLACK).unwrap_err(),
            OffscreenCanvasError::BufferDetached
        );
        assert_eq!(
            canvas.fill_rect(0, 0, 4, 4, Color::WHITE).unwrap_err(),
            OffscreenCanvasError::BufferDetached
        );
        assert_eq!(
            canvas.draw_image_bitmap(&bitmap, 0, 0).unwrap_err(),
            OffscreenCanvasError::BufferDetached
        );

        // Reallocate restores usability.
        canvas.reallocate(8, 8).unwrap();
        assert!(!canvas.is_detached());
        canvas.draw_image_bitmap(&bitmap, 0, 0).unwrap();
        assert_eq!(
            canvas.pixel(3, 4).unwrap(),
            Some(Color::rgb(12, 34, 56).premultiplied())
        );

        // Closing ImageBitmap blocks further draws from it.
        bitmap.close();
        assert!(bitmap.is_closed());
        assert_eq!(bitmap.width(), 0);
        assert_eq!(
            canvas.draw_image_bitmap(&bitmap, 0, 0).unwrap_err(),
            OffscreenCanvasError::BitmapClosed
        );
    }

    #[test]
    fn porter_duff_modes_match_spec() {
        // Half-alpha red over half-alpha blue:
        // sa = 0.5, sr = 0.5, sg = 0, sb = 0
        // da = 0.5, dr = 0, dg = 0, db = 0.5
        let src = Color::rgba(255, 0, 0, 128).premultiplied();
        let dst = Color::rgba(0, 0, 255, 128).premultiplied();

        // SourceOver: a = 0.75 (191), r = 0.5 (128), b = 0.25 (64)
        let (a, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::SourceOver));
        approx_eq_u8(a, 192, 2, "SourceOver a");
        approx_eq_u8(r, 128, 2, "SourceOver r");
        approx_eq_u8(g, 0, 1, "SourceOver g");
        approx_eq_u8(b, 64, 2, "SourceOver b");

        // SourceIn: Fs = da = 0.5, Fd = 0 -> a = 0.25 (64), r = 0.25 (64), b = 0
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::SourceIn));
        approx_eq_u8(a, 64, 2, "SourceIn a");
        approx_eq_u8(r, 64, 2, "SourceIn r");
        approx_eq_u8(b, 0, 1, "SourceIn b");

        // SourceOut: Fs = 1-da = 0.5, Fd = 0 -> a = 64, r = 64, b = 0
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::SourceOut));
        approx_eq_u8(a, 64, 2, "SourceOut a");
        approx_eq_u8(r, 64, 2, "SourceOut r");
        approx_eq_u8(b, 0, 1, "SourceOut b");

        // SourceAtop: Fs = da = 0.5, Fd = 1-sa = 0.5 -> a = 128, r = 64, b = 64
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::SourceAtop));
        approx_eq_u8(a, 128, 2, "SourceAtop a");
        approx_eq_u8(r, 64, 2, "SourceAtop r");
        approx_eq_u8(b, 64, 2, "SourceAtop b");

        // DestinationOver: Fs = 0.5, Fd = 1 -> a = 192, r = 64, b = 128
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::DestinationOver));
        approx_eq_u8(a, 192, 2, "DestinationOver a");
        approx_eq_u8(r, 64, 2, "DestinationOver r");
        approx_eq_u8(b, 128, 2, "DestinationOver b");

        // DestinationIn: Fs = 0, Fd = sa = 0.5 -> a = 64, r = 0, b = 64
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::DestinationIn));
        approx_eq_u8(a, 64, 2, "DestinationIn a");
        approx_eq_u8(r, 0, 1, "DestinationIn r");
        approx_eq_u8(b, 64, 2, "DestinationIn b");

        // DestinationOut: Fs = 0, Fd = 1-sa = 0.5 -> a = 64, r = 0, b = 64
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::DestinationOut));
        approx_eq_u8(a, 64, 2, "DestinationOut a");
        approx_eq_u8(r, 0, 1, "DestinationOut r");
        approx_eq_u8(b, 64, 2, "DestinationOut b");

        // Xor: Fs = 0.5, Fd = 0.5 -> a = 128, r = 64, b = 64
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Xor));
        approx_eq_u8(a, 128, 2, "Xor a");
        approx_eq_u8(r, 64, 2, "Xor r");
        approx_eq_u8(b, 64, 2, "Xor b");

        // Copy: exact source
        assert_eq!(composite_pixel(src, dst, GlobalCompositeOperation::Copy), src);

        // Lighter: additive clamped -> a = 255, r = 128, b = 128
        let (a, r, _, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Lighter));
        approx_eq_u8(a, 255, 1, "Lighter a");
        approx_eq_u8(r, 128, 2, "Lighter r");
        approx_eq_u8(b, 128, 2, "Lighter b");
    }

    #[test]
    fn separable_blend_modes_multiply_screen_overlay_darken_lighten() {
        // Opaque src = (0.5, 0.25, 0.75) ~= (128, 64, 191)
        // Opaque dst = (0.5, 0.75, 0.25) ~= (128, 191, 64)
        let src = Color::rgb(128, 64, 191).premultiplied();
        let dst = Color::rgb(128, 191, 64).premultiplied();

        // Multiply: (0.25, 0.1875, 0.1875) -> (64, 48, 48)
        let (a, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Multiply));
        assert_eq!(a, 255);
        approx_eq_u8(r, 64, 2, "Multiply r");
        approx_eq_u8(g, 48, 2, "Multiply g");
        approx_eq_u8(b, 48, 2, "Multiply b");

        // Screen: cb + cs - cb*cs = (0.75, 0.8125, 0.8125) -> (191, 207, 207)
        let (a, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Screen));
        assert_eq!(a, 255);
        approx_eq_u8(r, 191, 2, "Screen r");
        approx_eq_u8(g, 207, 2, "Screen g");
        approx_eq_u8(b, 207, 2, "Screen b");

        // Overlay:
        // R: cb=0.502 > 0.5 -> 1 - 2*(0.498)*(0.498) = 0.504 -> ~128
        // G: cb=0.749 > 0.5 -> 1 - 2*(0.251)*(0.749) = 0.624 -> ~159
        // B: cb=0.251 <= 0.5 -> 2*(0.251)*(0.749) = 0.376 -> ~96
        let (a, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Overlay));
        assert_eq!(a, 255);
        approx_eq_u8(r, 128, 2, "Overlay r");
        approx_eq_u8(g, 159, 2, "Overlay g");
        approx_eq_u8(b, 96, 2, "Overlay b");

        // Darken: min -> (128, 64, 64)
        let (_, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Darken));
        assert_eq!((r, g, b), (128, 64, 64));

        // Lighten: max -> (128, 191, 191)
        let (_, r, g, b) = unpack_u8(composite_pixel(src, dst, GlobalCompositeOperation::Lighten));
        assert_eq!((r, g, b), (128, 191, 191));

        // Semi-transparent Multiply: src=(255,0,0,a=128) over dst=(0,0,255,a=128)
        // ao = 0.75 (191), B(0,1)=0 so overlap contributes 0:
        // ro = 0.5*(1-0.5) = 0.25 (64), bo = 0.5*(1-0.5) = 0.25 (64)
        let s_half = Color::rgba(255, 0, 0, 128).premultiplied();
        let d_half = Color::rgba(0, 0, 255, 128).premultiplied();
        let (a, r, g, b) = unpack_u8(composite_pixel(
            s_half,
            d_half,
            GlobalCompositeOperation::Multiply,
        ));
        approx_eq_u8(a, 192, 2, "Semi-transparent Multiply a");
        approx_eq_u8(r, 64, 2, "Semi-transparent Multiply r");
        approx_eq_u8(g, 0, 1, "Semi-transparent Multiply g");
        approx_eq_u8(b, 64, 2, "Semi-transparent Multiply b");
    }

    #[test]
    fn offscreen_canvas_css_filter_and_composite_workflow() {
        let mut src_canvas = OffscreenCanvas::new(10, 10).unwrap();
        src_canvas
            .fill_rect(0, 0, 10, 10, Color::rgb(200, 100, 50))
            .unwrap();
        let bitmap = src_canvas.transfer_to_image_bitmap().unwrap();

        let mut dst_canvas = OffscreenCanvas::new(10, 10).unwrap();
        dst_canvas.clear(Color::rgb(255, 255, 255)).unwrap();
        dst_canvas.set_global_composite_operation(
            GlobalCompositeOperation::from_css_name("multiply").unwrap(),
        );
        dst_canvas.set_css_filter("invert(100%)").unwrap();
        dst_canvas.draw_image_bitmap(&bitmap, 0, 0).unwrap();

        // Inverted (200, 100, 50) = (55, 155, 205); multiplied with white = (55, 155, 205).
        let (a, r, g, b) = unpack_u8(dst_canvas.pixel(5, 5).unwrap().unwrap());
        assert_eq!(a, 255);
        approx_eq_u8(r, 55, 2, "inverted multiply r");
        approx_eq_u8(g, 155, 2, "inverted multiply g");
        approx_eq_u8(b, 205, 2, "inverted multiply b");
    }

    #[test]
    fn unbounded_operators_clear_outside_the_rect_without_a_filter() {
        use GlobalCompositeOperation as Op;
        for op in [Op::Copy, Op::SourceIn, Op::DestinationIn] {
            let mut canvas = OffscreenCanvas::new(6, 6).unwrap();
            canvas.fill_rect(0, 0, 6, 6, Color::rgb(10, 200, 30)).unwrap();
            canvas.set_global_composite_operation(op);
            canvas.fill_rect(2, 2, 2, 2, Color::rgb(250, 0, 0)).unwrap();
            // Outside the rect the transparent source clears the backdrop.
            assert_eq!(canvas.pixel(0, 0).unwrap(), Some(0), "{op:?}");
            assert_eq!(canvas.pixel(5, 5).unwrap(), Some(0), "{op:?}");
            assert_ne!(canvas.pixel(2, 2).unwrap(), Some(0), "{op:?}");
        }
        // Bounded operators leave the outside alone.
        let mut canvas = OffscreenCanvas::new(6, 6).unwrap();
        canvas.fill_rect(0, 0, 6, 6, Color::rgb(10, 200, 30)).unwrap();
        let before = canvas.pixel(0, 0).unwrap();
        canvas.set_global_composite_operation(Op::SourceOver);
        canvas.fill_rect(2, 2, 2, 2, Color::rgb(250, 0, 0)).unwrap();
        assert_eq!(canvas.pixel(0, 0).unwrap(), before);
    }
}
