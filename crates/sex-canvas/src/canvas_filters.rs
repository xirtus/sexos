// SPDX-License-Identifier: GPL-3.0-only
//! HTML5 Canvas2D CSS filter chain parser and `#![no_std]` + `alloc` pixel
//! pipeline for SexOS premultiplied `0xAARRGGBB` buffers.
//!
//! Implements W3C Filter Effects Level 1 primitives:
//! - [`parse_css_filter_list`] parses whitespace-separated CSS filter functions
//!   (`blur`, `brightness`, `contrast`, `grayscale`, `saturate`, `sepia`,
//!   `hue-rotate`, `invert`, `opacity`, `drop-shadow`) and `"none"`.
//! - [`ColorMatrix`] fuses consecutive per-pixel color transforms
//!   (`Brightness`, `Contrast`, `Grayscale`, `Saturate`, `Sepia`, `HueRotate`,
//!   `Invert`, `Opacity`) into a single 3×3 matrix + RGB bias + alpha scale.
//! - [`gaussian_blur`] performs separable 1D Gaussian convolution (exact kernel
//!   for `sigma <= 16.0`, 3-pass separable box-blur approximation for larger
//!   radii) directly in premultiplied `0xAARRGGBB` space.
//! - [`apply_filter_chain`] executes an arbitrary slice of [`CanvasFilter`]s
//!   in-place, including offset blurred drop-shadow compositing.

use alloc::vec;
use alloc::vec::Vec;
use core::f32::consts::PI;
use libm::{ceilf, cosf, expf, floorf, sinf, sqrtf};

use crate::Color;

/// Maximum `sigma` that uses an exact separable Gaussian kernel before
/// switching to the O(1)-per-pixel 3-pass separable box blur approximation.
const EXACT_GAUSSIAN_MAX_SIGMA: f32 = 16.0;

/// Errors returned by [`parse_css_filter_list`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterParseError {
    /// An unknown CSS filter function name was encountered.
    UnknownFunction { offset: usize },
    /// Expected `'('` after a filter function name.
    ExpectedOpenParen { offset: usize },
    /// Missing closing `')'` for a filter function call.
    UnclosedParen { offset: usize },
    /// An argument could not be parsed as a valid number, percentage, length,
    /// angle, or color.
    InvalidArgument { offset: usize },
    /// A filter received a negative value where only non-negative values are
    /// valid (e.g. `blur(-2px)`, `brightness(-1)`).
    NegativeValue { offset: usize },
    /// Unexpected trailing tokens inside a filter's argument list.
    TrailingTokens { offset: usize },
}

/// A single parsed HTML5 Canvas2D / CSS Filter Effects Level 1 filter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasFilter {
    /// Gaussian blur with standard deviation in pixels (`blur(5px)`).
    Blur(f32),
    /// Linear brightness multiplier (`brightness(1.2)` / `brightness(120%)`).
    Brightness(f32),
    /// Linear contrast multiplier (`contrast(1.5)` / `contrast(150%)`).
    Contrast(f32),
    /// Grayscale amount in `[0.0, 1.0]` (`grayscale(100%)`).
    Grayscale(f32),
    /// Saturation multiplier (`saturate(200%)`).
    Saturate(f32),
    /// Sepia tone amount in `[0.0, 1.0]` (`sepia(80%)`).
    Sepia(f32),
    /// Hue rotation angle in degrees (`hue-rotate(90deg)`).
    HueRotate(f32),
    /// Inversion amount in `[0.0, 1.0]` (`invert(100%)`).
    Invert(f32),
    /// Alpha opacity multiplier in `[0.0, 1.0]` (`opacity(50%)`).
    Opacity(f32),
    /// Offset blurred drop shadow (`drop-shadow(dx dy blur color)`).
    DropShadow {
        offset_x: f32,
        offset_y: f32,
        blur_radius: f32,
        color: Color,
    },
}

/// Fused 3×3 RGB color matrix + additive bias + scalar alpha multiplier.
///
/// Operates on unpremultiplied `[0.0, 1.0]` RGB channels:
///
/// ```text
/// r' = m[0]*r + m[1]*g + m[2]*b + bias[0]
/// g' = m[3]*r + m[4]*g + m[5]*b + bias[1]
/// b' = m[6]*r + m[7]*g + m[8]*b + bias[2]
/// a' = a * alpha_scale
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorMatrix {
    /// Row-major 3×3 RGB transform matrix.
    pub m: [f32; 9],
    /// Additive RGB bias in `[0.0, 1.0]` normalized channel space.
    pub bias: [f32; 3],
    /// Scalar multiplier applied to the alpha channel.
    pub alpha_scale: f32,
}

impl Default for ColorMatrix {
    #[inline]
    fn default() -> Self {
        Self::identity()
    }
}

impl ColorMatrix {
    /// The identity color matrix (no-op).
    #[inline]
    pub const fn identity() -> Self {
        Self {
            m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            bias: [0.0, 0.0, 0.0],
            alpha_scale: 1.0,
        }
    }

    /// Returns `true` if this matrix is within `1e-5` of the identity.
    pub fn is_identity(&self) -> bool {
        const EPS: f32 = 1.0e-5;
        let id = Self::identity();
        for i in 0..9 {
            if libm::fabsf(self.m[i] - id.m[i]) > EPS {
                return false;
            }
        }
        for i in 0..3 {
            if libm::fabsf(self.bias[i]) > EPS {
                return false;
            }
        }
        libm::fabsf(self.alpha_scale - 1.0) <= EPS
    }

    /// True if this matrix maps every input in `[0, 1]` into `[0, 1]` on every channel,
    /// so the clamp after it never changes a value and fusing it with the next matrix
    /// gives the same result as applying both.
    pub fn never_clips(&self) -> bool {
        const EPS: f32 = 1e-6;
        let rows_ok = (0..3).all(|row| {
            let coeffs = &self.m[row * 3..row * 3 + 3];
            let lo: f32 = coeffs.iter().filter(|c| **c < 0.0).sum::<f32>() + self.bias[row];
            let hi: f32 = coeffs.iter().filter(|c| **c > 0.0).sum::<f32>() + self.bias[row];
            lo >= -EPS && hi <= 1.0 + EPS
        });
        rows_ok && self.alpha_scale >= 0.0 && self.alpha_scale <= 1.0 + EPS
    }

    /// Composes `self` followed by `next` (`next(self(rgb))`).
    pub fn compose(&self, next: &ColorMatrix) -> ColorMatrix {
        let a = &self.m;
        let b = &next.m;
        let mut m = [0.0f32; 9];
        for row in 0..3 {
            for col in 0..3 {
                m[row * 3 + col] = b[row * 3] * a[col]
                    + b[row * 3 + 1] * a[3 + col]
                    + b[row * 3 + 2] * a[6 + col];
            }
        }
        let bias = [
            b[0] * self.bias[0] + b[1] * self.bias[1] + b[2] * self.bias[2] + next.bias[0],
            b[3] * self.bias[0] + b[4] * self.bias[1] + b[5] * self.bias[2] + next.bias[1],
            b[6] * self.bias[0] + b[7] * self.bias[1] + b[8] * self.bias[2] + next.bias[2],
        ];
        ColorMatrix {
            m,
            bias,
            alpha_scale: self.alpha_scale * next.alpha_scale,
        }
    }

    /// Converts a per-pixel color [`CanvasFilter`] into its [`ColorMatrix`].
    /// Returns `None` for spatial filters (`Blur`, `DropShadow`).
    pub fn from_filter(filter: CanvasFilter) -> Option<Self> {
        match filter {
            CanvasFilter::Brightness(amount) => {
                let s = amount.max(0.0);
                Some(Self {
                    m: [s, 0.0, 0.0, 0.0, s, 0.0, 0.0, 0.0, s],
                    bias: [0.0, 0.0, 0.0],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Contrast(amount) => {
                let c = amount.max(0.0);
                let b = 0.5 * (1.0 - c);
                Some(Self {
                    m: [c, 0.0, 0.0, 0.0, c, 0.0, 0.0, 0.0, c],
                    bias: [b, b, b],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Grayscale(amount) => {
                let k = 1.0 - amount.clamp(0.0, 1.0);
                Some(Self {
                    m: [
                        0.2126 + 0.7874 * k,
                        0.7152 - 0.7152 * k,
                        0.0722 - 0.0722 * k,
                        0.2126 - 0.2126 * k,
                        0.7152 + 0.2848 * k,
                        0.0722 - 0.0722 * k,
                        0.2126 - 0.2126 * k,
                        0.7152 - 0.7152 * k,
                        0.0722 + 0.9278 * k,
                    ],
                    bias: [0.0, 0.0, 0.0],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Saturate(amount) => {
                let s = amount.max(0.0);
                Some(Self {
                    m: [
                        0.213 + 0.787 * s,
                        0.715 - 0.715 * s,
                        0.072 - 0.072 * s,
                        0.213 - 0.213 * s,
                        0.715 + 0.285 * s,
                        0.072 - 0.072 * s,
                        0.213 - 0.213 * s,
                        0.715 - 0.715 * s,
                        0.072 + 0.928 * s,
                    ],
                    bias: [0.0, 0.0, 0.0],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Sepia(amount) => {
                let k = 1.0 - amount.clamp(0.0, 1.0);
                Some(Self {
                    m: [
                        0.393 + 0.607 * k,
                        0.769 - 0.769 * k,
                        0.189 - 0.189 * k,
                        0.349 - 0.349 * k,
                        0.686 + 0.314 * k,
                        0.168 - 0.168 * k,
                        0.272 - 0.272 * k,
                        0.534 - 0.534 * k,
                        0.131 + 0.869 * k,
                    ],
                    bias: [0.0, 0.0, 0.0],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::HueRotate(degrees) => {
                let rad = degrees * (PI / 180.0);
                let c = cosf(rad);
                let s = sinf(rad);
                Some(Self {
                    m: [
                        0.213 + c * 0.787 - s * 0.213,
                        0.715 - c * 0.715 - s * 0.715,
                        0.072 - c * 0.072 + s * 0.928,
                        0.213 - c * 0.213 + s * 0.143,
                        0.715 + c * 0.285 + s * 0.140,
                        0.072 - c * 0.072 - s * 0.283,
                        0.213 - c * 0.213 - s * 0.787,
                        0.715 - c * 0.715 + s * 0.715,
                        0.072 + c * 0.928 + s * 0.072,
                    ],
                    bias: [0.0, 0.0, 0.0],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Invert(amount) => {
                let t = amount.clamp(0.0, 1.0);
                let scale = 1.0 - 2.0 * t;
                Some(Self {
                    m: [scale, 0.0, 0.0, 0.0, scale, 0.0, 0.0, 0.0, scale],
                    bias: [t, t, t],
                    alpha_scale: 1.0,
                })
            }
            CanvasFilter::Opacity(amount) => Some(Self {
                m: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                bias: [0.0, 0.0, 0.0],
                alpha_scale: amount.clamp(0.0, 1.0),
            }),
            CanvasFilter::Blur(_) | CanvasFilter::DropShadow { .. } => None,
        }
    }

    /// Applies this matrix to a single premultiplied `0xAARRGGBB` pixel.
    #[inline]
    pub fn apply_pixel(&self, px: u32) -> u32 {
        let a_u8 = (px >> 24) & 0xFF;
        if a_u8 == 0 {
            return 0;
        }
        let a = a_u8 as f32 * (1.0 / 255.0);
        let inv_a = 1.0 / a;
        let r = (((px >> 16) & 0xFF) as f32 * (1.0 / 255.0) * inv_a).clamp(0.0, 1.0);
        let g = (((px >> 8) & 0xFF) as f32 * (1.0 / 255.0) * inv_a).clamp(0.0, 1.0);
        let b = ((px & 0xFF) as f32 * (1.0 / 255.0) * inv_a).clamp(0.0, 1.0);

        let nr = (self.m[0] * r + self.m[1] * g + self.m[2] * b + self.bias[0]).clamp(0.0, 1.0);
        let ng = (self.m[3] * r + self.m[4] * g + self.m[5] * b + self.bias[1]).clamp(0.0, 1.0);
        let nb = (self.m[6] * r + self.m[7] * g + self.m[8] * b + self.bias[2]).clamp(0.0, 1.0);
        let na = (a * self.alpha_scale).clamp(0.0, 1.0);

        let oa = (na * 255.0 + 0.5) as u32;
        if oa == 0 {
            return 0;
        }
        let or = (nr * na * 255.0 + 0.5) as u32;
        let og = (ng * na * 255.0 + 0.5) as u32;
        let ob = (nb * na * 255.0 + 0.5) as u32;
        (oa.min(255) << 24) | (or.min(oa) << 16) | (og.min(oa) << 8) | ob.min(oa)
    }

    /// Applies this matrix in-place to an entire premultiplied pixel buffer.
    pub fn apply_buffer(&self, buf: &mut [u32]) {
        if self.is_identity() {
            return;
        }
        for px in buf.iter_mut() {
            *px = self.apply_pixel(*px);
        }
    }
}

// ---------------------------------------------------------------------------
// CSS filter string parser
// ---------------------------------------------------------------------------

#[inline]
fn is_wsp(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C)
}

#[inline]
fn eq_ignore_ascii_case(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_wsp(&mut self) {
        while self.pos < self.bytes.len() && is_wsp(self.bytes[self.pos]) {
            self.pos += 1;
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn read_ident(&mut self) -> &'a str {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        &self.src[start..self.pos]
    }

    /// Reads the balanced content inside `(...)`, handling nested parens such
    /// as `drop-shadow(2px 4px 6px rgba(0, 0, 0, 0.5))`.
    fn read_paren_body(&mut self) -> Result<(&'a str, usize), FilterParseError> {
        if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'(' {
            return Err(FilterParseError::ExpectedOpenParen { offset: self.pos });
        }
        self.pos += 1;
        let body_start = self.pos;
        let mut depth: u32 = 1;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        let body = &self.src[body_start..self.pos];
                        self.pos += 1;
                        return Ok((body, body_start));
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        Err(FilterParseError::UnclosedParen {
            offset: body_start.saturating_sub(1),
        })
    }
}

/// Parses a finite `f32` prefix and returns `(value, remainder_slice)`.
fn parse_f32_prefix(s: &str) -> Option<(f32, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            i += 1;
        }
    }
    if !has_digit {
        return None;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let exp_start = i;
        i += 1;
        if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
            i += 1;
        }
        let mut exp_digits = false;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            exp_digits = true;
            i += 1;
        }
        if !exp_digits {
            i = exp_start;
        }
    }
    let val = s[..i].parse::<f32>().ok()?;
    if !val.is_finite() {
        return None;
    }
    Some((val, &s[i..]))
}

fn parse_number_or_percentage(
    body: &str,
    offset: usize,
    default_if_empty: f32,
) -> Result<f32, FilterParseError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(default_if_empty);
    }
    let (val, rest) = parse_f32_prefix(trimmed).ok_or(FilterParseError::InvalidArgument { offset })?;
    let unit = rest.trim();
    let result = if unit.is_empty() {
        val
    } else if unit == "%" {
        val * 0.01
    } else {
        return Err(FilterParseError::InvalidArgument { offset });
    };
    if result < 0.0 {
        return Err(FilterParseError::NegativeValue { offset });
    }
    Ok(result)
}

fn parse_length_px(token: &str, offset: usize) -> Result<f32, FilterParseError> {
    let (val, rest) = parse_f32_prefix(token).ok_or(FilterParseError::InvalidArgument { offset })?;
    if rest.is_empty() {
        if val == 0.0 {
            return Ok(0.0);
        }
        return Err(FilterParseError::InvalidArgument { offset });
    }
    if eq_ignore_ascii_case(rest, "px") {
        Ok(val)
    } else {
        Err(FilterParseError::InvalidArgument { offset })
    }
}

fn parse_angle_deg(body: &str, offset: usize) -> Result<f32, FilterParseError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(0.0);
    }
    let (val, rest) = parse_f32_prefix(trimmed).ok_or(FilterParseError::InvalidArgument { offset })?;
    let unit = rest.trim();
    if unit.is_empty() {
        if val == 0.0 {
            return Ok(0.0);
        }
        return Err(FilterParseError::InvalidArgument { offset });
    }
    if eq_ignore_ascii_case(unit, "deg") {
        Ok(val)
    } else if eq_ignore_ascii_case(unit, "rad") {
        Ok(val * (180.0 / PI))
    } else if eq_ignore_ascii_case(unit, "grad") {
        Ok(val * 0.9)
    } else if eq_ignore_ascii_case(unit, "turn") {
        Ok(val * 360.0)
    } else {
        Err(FilterParseError::InvalidArgument { offset })
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some((hex_nibble(hi)? << 4) | hex_nibble(lo)?)
}

fn parse_css_color(token: &str) -> Option<Color> {
    let s = token.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let b = hex.as_bytes();
        return match b.len() {
            3 => {
                let r = hex_nibble(b[0])? * 17;
                let g = hex_nibble(b[1])? * 17;
                let bl = hex_nibble(b[2])? * 17;
                Some(Color::rgb(r, g, bl))
            }
            4 => {
                let r = hex_nibble(b[0])? * 17;
                let g = hex_nibble(b[1])? * 17;
                let bl = hex_nibble(b[2])? * 17;
                let a = hex_nibble(b[3])? * 17;
                Some(Color::rgba(r, g, bl, a))
            }
            6 => Some(Color::rgb(
                hex_byte(b[0], b[1])?,
                hex_byte(b[2], b[3])?,
                hex_byte(b[4], b[5])?,
            )),
            8 => Some(Color::rgba(
                hex_byte(b[0], b[1])?,
                hex_byte(b[2], b[3])?,
                hex_byte(b[4], b[5])?,
                hex_byte(b[6], b[7])?,
            )),
            _ => None,
        };
    }

    if let Some(open) = s.find('(') {
        if !s.ends_with(')') {
            return None;
        }
        let func = s[..open].trim();
        let inner = &s[open + 1..s.len() - 1];
        if eq_ignore_ascii_case(func, "rgb") || eq_ignore_ascii_case(func, "rgba") {
            let mut parts: Vec<&str> = Vec::new();
            for chunk in inner.split(|c: char| c == ',' || c == '/' || c.is_ascii_whitespace()) {
                let t = chunk.trim();
                if !t.is_empty() {
                    parts.push(t);
                }
            }
            if parts.len() != 3 && parts.len() != 4 {
                return None;
            }
            let parse_chan = |tok: &str| -> Option<u8> {
                let (v, rest) = parse_f32_prefix(tok)?;
                let scaled = if rest == "%" {
                    v * 2.55
                } else if rest.is_empty() {
                    v
                } else {
                    return None;
                };
                Some((scaled.clamp(0.0, 255.0) + 0.5) as u8)
            };
            let r = parse_chan(parts[0])?;
            let g = parse_chan(parts[1])?;
            let b = parse_chan(parts[2])?;
            let a = if parts.len() == 4 {
                let (v, rest) = parse_f32_prefix(parts[3])?;
                let norm = if rest == "%" {
                    v * 0.01
                } else if rest.is_empty() {
                    v
                } else {
                    return None;
                };
                (norm.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
            } else {
                255
            };
            return Some(Color::rgba(r, g, b, a));
        }
        return None;
    }

    if eq_ignore_ascii_case(s, "transparent") {
        Some(Color::TRANSPARENT)
    } else if eq_ignore_ascii_case(s, "black") {
        Some(Color::BLACK)
    } else if eq_ignore_ascii_case(s, "white") {
        Some(Color::WHITE)
    } else if eq_ignore_ascii_case(s, "red") {
        Some(Color::rgb(255, 0, 0))
    } else if eq_ignore_ascii_case(s, "green") {
        Some(Color::rgb(0, 128, 0))
    } else if eq_ignore_ascii_case(s, "lime") {
        Some(Color::rgb(0, 255, 0))
    } else if eq_ignore_ascii_case(s, "blue") {
        Some(Color::rgb(0, 0, 255))
    } else if eq_ignore_ascii_case(s, "yellow") {
        Some(Color::rgb(255, 255, 0))
    } else if eq_ignore_ascii_case(s, "cyan") || eq_ignore_ascii_case(s, "aqua") {
        Some(Color::rgb(0, 255, 255))
    } else if eq_ignore_ascii_case(s, "magenta") || eq_ignore_ascii_case(s, "fuchsia") {
        Some(Color::rgb(255, 0, 255))
    } else if eq_ignore_ascii_case(s, "gray") || eq_ignore_ascii_case(s, "grey") {
        Some(Color::rgb(128, 128, 128))
    } else if eq_ignore_ascii_case(s, "orange") {
        Some(Color::rgb(255, 165, 0))
    } else if eq_ignore_ascii_case(s, "purple") {
        Some(Color::rgb(128, 0, 128))
    } else {
        None
    }
}

/// Splits a `drop-shadow(...)` argument list into top-level whitespace-delimited
/// tokens while keeping parenthesized color functions (`rgba(...)`) intact.
fn split_top_level_tokens(s: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && is_wsp(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut depth: u32 = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => depth = depth.saturating_sub(1),
                b if is_wsp(b) && depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        tokens.push(&s[start..i]);
    }
    tokens
}

fn parse_drop_shadow(body: &str, offset: usize) -> Result<CanvasFilter, FilterParseError> {
    let tokens = split_top_level_tokens(body);
    if tokens.len() < 2 || tokens.len() > 4 {
        return Err(FilterParseError::InvalidArgument { offset });
    }

    let mut lengths: Vec<f32> = Vec::new();
    let mut color: Option<Color> = None;

    for tok in tokens {
        if let Ok(len) = parse_length_px(tok, offset) {
            lengths.push(len);
        } else if color.is_none() {
            if let Some(c) = parse_css_color(tok) {
                color = Some(c);
            } else {
                return Err(FilterParseError::InvalidArgument { offset });
            }
        } else {
            return Err(FilterParseError::TrailingTokens { offset });
        }
    }

    if lengths.len() < 2 || lengths.len() > 3 {
        return Err(FilterParseError::InvalidArgument { offset });
    }
    let blur_radius = if lengths.len() == 3 { lengths[2] } else { 0.0 };
    if blur_radius < 0.0 {
        return Err(FilterParseError::NegativeValue { offset });
    }

    Ok(CanvasFilter::DropShadow {
        offset_x: lengths[0],
        offset_y: lengths[1],
        blur_radius,
        color: color.unwrap_or(Color::BLACK),
    })
}

/// Parses an HTML5 Canvas2D CSS `ctx.filter` string into an ordered chain of
/// [`CanvasFilter`]s.
///
/// Returns an empty `Vec` for `"none"` or empty/whitespace-only input.
pub fn parse_css_filter_list(input: &str) -> Result<Vec<CanvasFilter>, FilterParseError> {
    let mut p = Parser::new(input);
    p.skip_wsp();
    if p.is_eof() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    while !p.is_eof() {
        p.skip_wsp();
        if p.is_eof() {
            break;
        }
        let fn_offset = p.pos;
        let name = p.read_ident();
        if name.is_empty() {
            return Err(FilterParseError::UnknownFunction { offset: fn_offset });
        }
        if eq_ignore_ascii_case(name, "none") && out.is_empty() {
            p.skip_wsp();
            if p.is_eof() {
                return Ok(Vec::new());
            }
            return Err(FilterParseError::TrailingTokens { offset: p.pos });
        }

        let (body, body_offset) = p.read_paren_body()?;
        let filter = if eq_ignore_ascii_case(name, "blur") {
            let trimmed = body.trim();
            let sigma = if trimmed.is_empty() {
                0.0
            } else {
                parse_length_px(trimmed, body_offset)?
            };
            if sigma < 0.0 {
                return Err(FilterParseError::NegativeValue { offset: body_offset });
            }
            CanvasFilter::Blur(sigma)
        } else if eq_ignore_ascii_case(name, "brightness") {
            CanvasFilter::Brightness(parse_number_or_percentage(body, body_offset, 1.0)?)
        } else if eq_ignore_ascii_case(name, "contrast") {
            CanvasFilter::Contrast(parse_number_or_percentage(body, body_offset, 1.0)?)
        } else if eq_ignore_ascii_case(name, "grayscale") {
            CanvasFilter::Grayscale(parse_number_or_percentage(body, body_offset, 1.0)?.min(1.0))
        } else if eq_ignore_ascii_case(name, "saturate") {
            CanvasFilter::Saturate(parse_number_or_percentage(body, body_offset, 1.0)?)
        } else if eq_ignore_ascii_case(name, "sepia") {
            CanvasFilter::Sepia(parse_number_or_percentage(body, body_offset, 1.0)?.min(1.0))
        } else if eq_ignore_ascii_case(name, "hue-rotate") {
            CanvasFilter::HueRotate(parse_angle_deg(body, body_offset)?)
        } else if eq_ignore_ascii_case(name, "invert") {
            CanvasFilter::Invert(parse_number_or_percentage(body, body_offset, 1.0)?.min(1.0))
        } else if eq_ignore_ascii_case(name, "opacity") {
            CanvasFilter::Opacity(parse_number_or_percentage(body, body_offset, 1.0)?.min(1.0))
        } else if eq_ignore_ascii_case(name, "drop-shadow") {
            parse_drop_shadow(body, body_offset)?
        } else {
            return Err(FilterParseError::UnknownFunction { offset: fn_offset });
        };
        out.push(filter);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Separable Gaussian & 3-pass Box Blur
// ---------------------------------------------------------------------------

#[inline]
fn build_gaussian_kernel(sigma: f32) -> Vec<f32> {
    let radius = ceilf(3.0 * sigma).max(1.0) as usize;
    let len = radius * 2 + 1;
    let mut kernel = vec![0.0f32; len];
    let inv_two_sigma2 = 1.0 / (2.0 * sigma * sigma);
    let mut sum = 0.0f32;
    for (i, slot) in kernel.iter_mut().enumerate() {
        let x = i as f32 - radius as f32;
        let w = expf(-(x * x) * inv_two_sigma2);
        *slot = w;
        sum += w;
    }
    let inv_sum = 1.0 / sum;
    for w in kernel.iter_mut() {
        *w *= inv_sum;
    }
    kernel
}

#[derive(Clone, Copy)]
enum EdgeMode {
    Clamp,
    Zero,
}

fn gaussian_blur_exact(
    buf: &mut [u32],
    width: usize,
    height: usize,
    sigma: f32,
    edge: EdgeMode,
) {
    let kernel = build_gaussian_kernel(sigma);
    let radius = kernel.len() / 2;
    let mut tmp = vec![0u32; width * height];

    // Horizontal pass
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut a = 0.0f32;
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            for (k, &w) in kernel.iter().enumerate() {
                let sx = x as isize + k as isize - radius as isize;
                let px = match edge {
                    EdgeMode::Clamp => {
                        let cx = sx.clamp(0, (width - 1) as isize) as usize;
                        buf[row + cx]
                    }
                    EdgeMode::Zero => {
                        if sx < 0 || sx >= width as isize {
                            0
                        } else {
                            buf[row + sx as usize]
                        }
                    }
                };
                a += ((px >> 24) & 0xFF) as f32 * w;
                r += ((px >> 16) & 0xFF) as f32 * w;
                g += ((px >> 8) & 0xFF) as f32 * w;
                b += (px & 0xFF) as f32 * w;
            }
            let oa = (a.clamp(0.0, 255.0) + 0.5) as u32;
            let or = (r.clamp(0.0, 255.0) + 0.5) as u32;
            let og = (g.clamp(0.0, 255.0) + 0.5) as u32;
            let ob = (b.clamp(0.0, 255.0) + 0.5) as u32;
            tmp[row + x] = (oa << 24) | (or.min(oa) << 16) | (og.min(oa) << 8) | ob.min(oa);
        }
    }

    // Vertical pass
    for y in 0..height {
        let row = y * width;
        for x in 0..width {
            let mut a = 0.0f32;
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            for (k, &w) in kernel.iter().enumerate() {
                let sy = y as isize + k as isize - radius as isize;
                let px = match edge {
                    EdgeMode::Clamp => {
                        let cy = sy.clamp(0, (height - 1) as isize) as usize;
                        tmp[cy * width + x]
                    }
                    EdgeMode::Zero => {
                        if sy < 0 || sy >= height as isize {
                            0
                        } else {
                            tmp[sy as usize * width + x]
                        }
                    }
                };
                a += ((px >> 24) & 0xFF) as f32 * w;
                r += ((px >> 16) & 0xFF) as f32 * w;
                g += ((px >> 8) & 0xFF) as f32 * w;
                b += (px & 0xFF) as f32 * w;
            }
            let oa = (a.clamp(0.0, 255.0) + 0.5) as u32;
            let or = (r.clamp(0.0, 255.0) + 0.5) as u32;
            let og = (g.clamp(0.0, 255.0) + 0.5) as u32;
            let ob = (b.clamp(0.0, 255.0) + 0.5) as u32;
            buf[row + x] = (oa << 24) | (or.min(oa) << 16) | (og.min(oa) << 8) | ob.min(oa);
        }
    }
}

fn box_blur_pass(
    src: &[u32],
    dst: &mut [u32],
    width: usize,
    height: usize,
    radius: usize,
    edge: EdgeMode,
) {
    let mut tmp = vec![0u32; width * height];
    let diam = (radius * 2 + 1) as u32;
    let half = diam / 2;
    let r_i = radius as isize;

    // Horizontal sliding window
    for y in 0..height {
        let row = y * width;
        let sample_h = |ix: isize| -> u32 {
            match edge {
                EdgeMode::Clamp => src[row + ix.clamp(0, (width - 1) as isize) as usize],
                EdgeMode::Zero => {
                    if ix < 0 || ix >= width as isize {
                        0
                    } else {
                        src[row + ix as usize]
                    }
                }
            }
        };
        let (mut sa, mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32, 0u32);
        for k in -r_i..=r_i {
            let px = sample_h(k);
            sa += (px >> 24) & 0xFF;
            sr += (px >> 16) & 0xFF;
            sg += (px >> 8) & 0xFF;
            sb += px & 0xFF;
        }
        for x in 0..width {
            let oa = ((sa + half) / diam).min(255);
            let or = ((sr + half) / diam).min(oa);
            let og = ((sg + half) / diam).min(oa);
            let ob = ((sb + half) / diam).min(oa);
            tmp[row + x] = (oa << 24) | (or << 16) | (og << 8) | ob;

            let out_px = sample_h(x as isize - r_i);
            let in_px = sample_h(x as isize + r_i + 1);
            sa = sa + ((in_px >> 24) & 0xFF) - ((out_px >> 24) & 0xFF);
            sr = sr + ((in_px >> 16) & 0xFF) - ((out_px >> 16) & 0xFF);
            sg = sg + ((in_px >> 8) & 0xFF) - ((out_px >> 8) & 0xFF);
            sb = sb + (in_px & 0xFF) - (out_px & 0xFF);
        }
    }

    // Vertical sliding window
    for x in 0..width {
        let sample_v = |iy: isize| -> u32 {
            match edge {
                EdgeMode::Clamp => tmp[iy.clamp(0, (height - 1) as isize) as usize * width + x],
                EdgeMode::Zero => {
                    if iy < 0 || iy >= height as isize {
                        0
                    } else {
                        tmp[iy as usize * width + x]
                    }
                }
            }
        };
        let (mut sa, mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32, 0u32);
        for k in -r_i..=r_i {
            let px = sample_v(k);
            sa += (px >> 24) & 0xFF;
            sr += (px >> 16) & 0xFF;
            sg += (px >> 8) & 0xFF;
            sb += px & 0xFF;
        }
        for y in 0..height {
            let oa = ((sa + half) / diam).min(255);
            let or = ((sr + half) / diam).min(oa);
            let og = ((sg + half) / diam).min(oa);
            let ob = ((sb + half) / diam).min(oa);
            dst[y * width + x] = (oa << 24) | (or << 16) | (og << 8) | ob;

            let out_px = sample_v(y as isize - r_i);
            let in_px = sample_v(y as isize + r_i + 1);
            sa = sa + ((in_px >> 24) & 0xFF) - ((out_px >> 24) & 0xFF);
            sr = sr + ((in_px >> 16) & 0xFF) - ((out_px >> 16) & 0xFF);
            sg = sg + ((in_px >> 8) & 0xFF) - ((out_px >> 8) & 0xFF);
            sb = sb + (in_px & 0xFF) - (out_px & 0xFF);
        }
    }
}

fn gaussian_blur_box3(buf: &mut [u32], width: usize, height: usize, sigma: f32, edge: EdgeMode) {
    // 3-pass box blur radius approximating Gaussian std dev `sigma`:
    // W_ideal = sqrt(12 * sigma^2 / 3 + 1) = sqrt(4 * sigma^2 + 1).
    let w_ideal = sqrtf(4.0 * sigma * sigma + 1.0);
    let mut wl = floorf(w_ideal) as usize;
    if wl % 2 == 0 {
        wl = wl.saturating_sub(1);
    }
    let radius = (wl / 2).max(1);
    let mut scratch = vec![0u32; width * height];
    box_blur_pass(buf, &mut scratch, width, height, radius, edge);
    box_blur_pass(&scratch, buf, width, height, radius, edge);
    box_blur_pass(buf, &mut scratch, width, height, radius, edge);
    buf[..width * height].copy_from_slice(&scratch);
}

fn gaussian_blur_with_edge(
    buf: &mut [u32],
    width: usize,
    height: usize,
    sigma: f32,
    edge: EdgeMode,
) {
    if width == 0 || height == 0 || buf.len() < width * height || !(sigma > 0.0) {
        return;
    }
    if sigma <= EXACT_GAUSSIAN_MAX_SIGMA {
        gaussian_blur_exact(buf, width, height, sigma, edge);
    } else {
        gaussian_blur_box3(buf, width, height, sigma, edge);
    }
}

/// Applies a separable Gaussian blur with standard deviation `sigma` (pixels)
/// to a premultiplied `0xAARRGGBB` pixel buffer in-place.
pub fn gaussian_blur(buf: &mut [u32], width: usize, height: usize, sigma: f32) {
    gaussian_blur_with_edge(buf, width, height, sigma, EdgeMode::Clamp);
}

// ---------------------------------------------------------------------------
// Drop-shadow compositing
// ---------------------------------------------------------------------------

#[inline]
fn source_over_premul(src: u32, dst: u32) -> u32 {
    let sa = (src >> 24) & 0xFF;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let inv_a = 255 - sa;
    let oa = (sa + (((dst >> 24) & 0xFF) * inv_a + 127) / 255).min(255);
    let or = (((src >> 16) & 0xFF) + (((dst >> 16) & 0xFF) * inv_a + 127) / 255).min(oa);
    let og = (((src >> 8) & 0xFF) + (((dst >> 8) & 0xFF) * inv_a + 127) / 255).min(oa);
    let ob = ((src & 0xFF) + ((dst & 0xFF) * inv_a + 127) / 255).min(oa);
    (oa << 24) | (or << 16) | (og << 8) | ob
}

fn apply_drop_shadow(
    buf: &mut [u32],
    width: usize,
    height: usize,
    offset_x: f32,
    offset_y: f32,
    blur_radius: f32,
    color: Color,
) {
    let len = width * height;
    if len == 0 || buf.len() < len || color.a() == 0 {
        return;
    }
    let dx = floorf(offset_x + 0.5) as isize;
    let dy = floorf(offset_y + 0.5) as isize;

    // 1. Offset source alpha into shadow buffer (stored in alpha byte).
    let mut shadow = vec![0u32; len];
    for y in 0..height {
        let sy = y as isize - dy;
        if sy < 0 || sy >= height as isize {
            continue;
        }
        let srow = sy as usize * width;
        let drow = y * width;
        for x in 0..width {
            let sx = x as isize - dx;
            if sx < 0 || sx >= width as isize {
                continue;
            }
            let a = (buf[srow + sx as usize] >> 24) & 0xFF;
            shadow[drow + x] = a << 24;
        }
    }

    // 2. Blur the shadow alpha mask with zero-padding outside bounds.
    if blur_radius > 0.0 {
        gaussian_blur_with_edge(&mut shadow, width, height, blur_radius, EdgeMode::Zero);
    }

    // 3. Tint blurred shadow mask and composite original image OVER shadow.
    let ca = color.a() as u32;
    let cr = color.r() as u32;
    let cg = color.g() as u32;
    let cb = color.b() as u32;

    for i in 0..len {
        let mask_a = (shadow[i] >> 24) & 0xFF;
        let sh_px = if mask_a == 0 {
            0
        } else {
            let sa = (mask_a * ca + 127) / 255;
            let sr = (cr * sa + 127) / 255;
            let sg = (cg * sa + 127) / 255;
            let sb = (cb * sa + 127) / 255;
            (sa << 24) | (sr << 16) | (sg << 8) | sb
        };
        buf[i] = source_over_premul(buf[i], sh_px);
    }
}

// ---------------------------------------------------------------------------
// Filter chain execution
// ---------------------------------------------------------------------------

/// Applies an ordered slice of [`CanvasFilter`]s in-place to a premultiplied
/// `0xAARRGGBB` pixel buffer of dimensions `width × height`.
///
/// Consecutive color-matrix filters (`Brightness`, `Contrast`, `Grayscale`,
/// `Saturate`, `Sepia`, `HueRotate`, `Invert`, `Opacity`) are automatically
/// fused into a single [`ColorMatrix`] pass.
pub fn apply_filter_chain(
    buf: &mut [u32],
    width: usize,
    height: usize,
    filters: &[CanvasFilter],
) {
    let Some(len) = width.checked_mul(height) else {
        return;
    };
    if len == 0 || buf.len() < len || filters.is_empty() {
        return;
    }
    let slice = &mut buf[..len];
    let mut pending: Option<ColorMatrix> = None;

    for &filter in filters {
        if let Some(mat) = ColorMatrix::from_filter(filter) {
            pending = Some(match pending {
                // Fusing would skip the clamp between the two passes, which changes the
                // result whenever the first one can leave `[0, 1]` (e.g. brightness(2)
                // then brightness(0.5)); apply it on its own in that case.
                Some(acc) if !acc.never_clips() => {
                    acc.apply_buffer(slice);
                    mat
                }
                Some(acc) => acc.compose(&mat),
                None => mat,
            });
        } else {
            if let Some(mat) = pending.take() {
                mat.apply_buffer(slice);
            }
            match filter {
                CanvasFilter::Blur(sigma) => {
                    if sigma > 0.0 {
                        gaussian_blur(slice, width, height, sigma);
                    }
                }
                CanvasFilter::DropShadow {
                    offset_x,
                    offset_y,
                    blur_radius,
                    color,
                } => {
                    apply_drop_shadow(slice, width, height, offset_x, offset_y, blur_radius, color);
                }
                _ => {}
            }
        }
    }

    if let Some(mat) = pending.take() {
        mat.apply_buffer(slice);
    }
}

/// Convenience helper: parses a CSS filter string and applies it in-place.
pub fn apply_css_filter(
    buf: &mut [u32],
    width: usize,
    height: usize,
    css: &str,
) -> Result<(), FilterParseError> {
    let filters = parse_css_filter_list(css)?;
    apply_filter_chain(buf, width, height, &filters);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_css_filter_list_handles_all_functions_and_units() {
        let parsed = parse_css_filter_list(
            "blur(4px) brightness(150%) contrast(0.8) grayscale(50%) saturate(2) \
             sepia(25%) hue-rotate(0.5turn) invert(100%) opacity(0.75) \
             drop-shadow(3px -2px 5px rgba(10, 20, 30, 0.5))",
        )
        .expect("valid filter list");

        assert_eq!(parsed.len(), 10);
        assert_eq!(parsed[0], CanvasFilter::Blur(4.0));
        assert_eq!(parsed[1], CanvasFilter::Brightness(1.5));
        assert_eq!(parsed[2], CanvasFilter::Contrast(0.8));
        assert_eq!(parsed[3], CanvasFilter::Grayscale(0.5));
        assert_eq!(parsed[4], CanvasFilter::Saturate(2.0));
        assert_eq!(parsed[5], CanvasFilter::Sepia(0.25));
        match parsed[6] {
            CanvasFilter::HueRotate(deg) => assert!((deg - 180.0).abs() < 1e-4),
            other => panic!("expected HueRotate, got {other:?}"),
        }
        assert_eq!(parsed[7], CanvasFilter::Invert(1.0));
        assert_eq!(parsed[8], CanvasFilter::Opacity(0.75));
        assert_eq!(
            parsed[9],
            CanvasFilter::DropShadow {
                offset_x: 3.0,
                offset_y: -2.0,
                blur_radius: 5.0,
                color: Color::rgba(10, 20, 30, 128),
            }
        );

        assert!(parse_css_filter_list("none").unwrap().is_empty());
        assert!(parse_css_filter_list("   ").unwrap().is_empty());
    }

    #[test]
    fn parse_css_filter_list_rejects_malformed_and_negative_inputs() {
        assert!(matches!(
            parse_css_filter_list("blur(-2px)"),
            Err(FilterParseError::NegativeValue { .. })
        ));
        assert!(matches!(
            parse_css_filter_list("brightness(-0.5)"),
            Err(FilterParseError::NegativeValue { .. })
        ));
        assert!(matches!(
            parse_css_filter_list("bogus(1px)"),
            Err(FilterParseError::UnknownFunction { .. })
        ));
        assert!(matches!(
            parse_css_filter_list("blur(2px"),
            Err(FilterParseError::UnclosedParen { .. })
        ));
        assert!(matches!(
            parse_css_filter_list("drop-shadow(1px 2px -3px #000)"),
            Err(FilterParseError::NegativeValue { .. })
        ));
    }

    #[test]
    fn color_matrix_identities_and_fusion() {
        let identities = [
            CanvasFilter::Brightness(1.0),
            CanvasFilter::Contrast(1.0),
            CanvasFilter::Grayscale(0.0),
            CanvasFilter::Saturate(1.0),
            CanvasFilter::Sepia(0.0),
            CanvasFilter::HueRotate(0.0),
            CanvasFilter::HueRotate(360.0),
            CanvasFilter::Invert(0.0),
            CanvasFilter::Opacity(1.0),
        ];
        for f in identities {
            let m = ColorMatrix::from_filter(f).unwrap();
            assert!(m.is_identity(), "expected identity for {f:?}, got {m:?}");
        }

        // Double invert(100%) fuses back to identity.
        let inv = ColorMatrix::from_filter(CanvasFilter::Invert(1.0)).unwrap();
        assert!(inv.compose(&inv).is_identity());

        // Hue-rotate 120deg three times approximates identity within W3C
        // 3-decimal-place matrix precision (~1.5e-3) and round-trips 8-bit RGB.
        let h120 = ColorMatrix::from_filter(CanvasFilter::HueRotate(120.0)).unwrap();
        let h360 = h120.compose(&h120).compose(&h120);
        let id = ColorMatrix::identity();
        for i in 0..9 {
            assert!(
                (h360.m[i] - id.m[i]).abs() < 2.0e-3,
                "3x120deg hue-rotate m[{i}] = {}",
                h360.m[i]
            );
        }
        let sample = Color::rgb(180, 90, 45).premultiplied();
        let roundtrip = h360.apply_pixel(sample);
        for shift in [0, 8, 16, 24] {
            let a = ((sample >> shift) & 0xFF) as u8;
            let b = ((roundtrip >> shift) & 0xFF) as u8;
            assert!(a.abs_diff(b) <= 1, "hue-rotate 3x120 roundtrip drift: {a} vs {b}");
        }

        // Brightness(2.0) + Brightness(0.5) fuses to identity.
        let b2 = ColorMatrix::from_filter(CanvasFilter::Brightness(2.0)).unwrap();
        let b05 = ColorMatrix::from_filter(CanvasFilter::Brightness(0.5)).unwrap();
        assert!(b2.compose(&b05).is_identity());

        // Grayscale(1.0) on pure red produces Rec.709 luma (~54) across R=G=B.
        let mut buf = [Color::rgb(255, 0, 0).premultiplied()];
        apply_filter_chain(&mut buf, 1, 1, &[CanvasFilter::Grayscale(1.0)]);
        let r = (buf[0] >> 16) & 0xFF;
        let g = (buf[0] >> 8) & 0xFF;
        let b = buf[0] & 0xFF;
        assert_eq!(r, g);
        assert_eq!(g, b);
        assert!((53..=55).contains(&r), "expected ~54 luma, got {r}");
    }

    #[test]
    fn gaussian_blur_smooths_step_edge_monotonically_and_preserves_solid() {
        // 1. Solid buffer remains identical under blur.
        let solid_px = Color::rgb(40, 120, 200).premultiplied();
        let mut solid = vec![solid_px; 16 * 16];
        apply_filter_chain(&mut solid, 16, 16, &[CanvasFilter::Blur(2.5)]);
        assert!(solid.iter().all(|&p| p == solid_px));

        // 2. Vertical step edge (left black, right white) blurs monotonically.
        let (w, h) = (32, 16);
        let mut img = vec![0xFF00_0000u32; w * h];
        for y in 0..h {
            for x in 16..w {
                img[y * w + x] = 0xFFFF_FFFF;
            }
        }
        apply_filter_chain(&mut img, w, h, &[CanvasFilter::Blur(3.0)]);
        let mid = 8 * w;
        for x in 1..w {
            let prev = img[mid + x - 1] & 0xFF;
            let curr = img[mid + x] & 0xFF;
            assert!(
                curr >= prev,
                "blur must be monotonic across step edge: x={x} prev={prev} curr={curr}"
            );
        }
        // Transition should be smooth (neither all-0 nor all-255 near x=16).
        let at_edge = img[mid + 15] & 0xFF;
        assert!((60..=180).contains(&at_edge), "unexpected edge value {at_edge}");

        // 3. Large-radius 3-pass separable box blur (sigma > 16) also preserves
        //    uniform color and stays monotonic across a step edge.
        let mut big = vec![0xFF00_0000u32; 64 * 8];
        for y in 0..8 {
            for x in 32..64 {
                big[y * 64 + x] = 0xFFFF_FFFF;
            }
        }
        apply_filter_chain(&mut big, 64, 8, &[CanvasFilter::Blur(20.0)]);
        for x in 1..64 {
            assert!(
                (big[4 * 64 + x] & 0xFF) >= (big[4 * 64 + x - 1] & 0xFF),
                "3-pass box blur must be monotonic at x={x}"
            );
        }
    }

    #[test]
    fn drop_shadow_offsets_blurs_and_keeps_foreground_on_top() {
        let (w, h) = (32, 32);
        let mut img = vec![0u32; w * h];
        let fg = Color::rgb(255, 0, 0).premultiplied();
        for y in 8..16 {
            for x in 8..16 {
                img[y * w + x] = fg;
            }
        }
        apply_css_filter(&mut img, w, h, "drop-shadow(4px 4px 2px #0000ff)").unwrap();

        // Foreground interior stays opaque red.
        assert_eq!(img[12 * w + 12], fg);
        // Offset shadow region (outside fg, e.g. x=17, y=17) has blue shadow alpha.
        let sh = img[17 * w + 17];
        assert!((sh >> 24) > 0, "expected shadow alpha at (17,17), got {sh:08x}");
        assert!((sh & 0xFF) > 0, "expected blue shadow channel, got {sh:08x}");
        assert_eq!((sh >> 16) & 0xFF, 0, "shadow should not contain red");
        // Far corner remains transparent.
        assert_eq!(img[0], 0);
    }

    #[test]
    fn chain_keeps_the_clamp_between_matrix_filters() {
        // brightness(2) saturates 200 to 255, then brightness(0.5) gives ~128, not 200.
        let mut buf = [0xFF_C8_40_10u32];
        apply_filter_chain(&mut buf, 1, 1, &[CanvasFilter::Brightness(2.0), CanvasFilter::Brightness(0.5)]);
        let r = (buf[0] >> 16) & 0xFF;
        assert!((126..=129).contains(&r), "r={r}");
        assert_eq!((buf[0] >> 8) & 0xFF, 0x40);
        // A chain whose first matrix stays in range is still fused with the same result.
        let mut fused = [0xFF_C8_40_10u32];
        let mut separate = fused;
        apply_filter_chain(&mut fused, 1, 1, &[CanvasFilter::Brightness(0.5), CanvasFilter::Brightness(1.5)]);
        apply_filter_chain(&mut separate, 1, 1, &[CanvasFilter::Brightness(0.5)]);
        apply_filter_chain(&mut separate, 1, 1, &[CanvasFilter::Brightness(1.5)]);
        for shift in [0, 8, 16, 24] {
            let (a, b) = ((fused[0] >> shift) & 0xFF, (separate[0] >> shift) & 0xFF);
            assert!(a.abs_diff(b) <= 1, "shift {shift}: {a} vs {b}");
        }
    }
}
