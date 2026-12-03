// SPDX-License-Identifier: GPL-3.0-only
//! SVG 2.0 DOM Lowering & Hardware-Accelerated `Canvas2D` Command Stream
//! (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`) for SexOS / Kaleidoscope.
//!
//! Designed for vector-heavy web apps (Figma, Excalidraw, D3.js, and modern data-vis),
//! providing a pure-Rust, zero-dependency, GPU-ready command stream pipeline:
//! - **`Path2D` Engine** ([`Path2D`], [`PathOp`], [`FillRule`], [`Transform2D`], [`BBox`]):
//!   `move_to`, `line_to`, `quadratic_curve_to`, `bezier_curve_to`, `arc_to`, `ellipse`,
//!   `arc`, `rect`, `round_rect` (with W3C corner-radius clamping), `close_path`,
//!   `add_path` with affine transform, adaptive De Casteljau flattening, analytic tight
//!   bounding box, and exact `is_point_in_path` for both `NonZero` and `EvenOdd`.
//! - **Paint Styles & Compositing** ([`CanvasStyle`], [`LinearGradient`], [`RadialGradient`],
//!   [`ConicGradient`], [`CanvasPattern`], [`CompositeOp`], [`ImageBitmap`]):
//!   clamped linear-interpolated gradient stop evaluation (`sample_gradient`), Porter-Duff
//!   and CSS blend compositing operators, save/restore state stack, and validated zero-copy
//!   `ImageBitmap` sprite blitting.
//! - **SVG 2.0 Lowering** ([`Svg2Document`], [`Svg2Node`], [`Svg2Defs`], [`SvgClipPathDef`],
//!   [`SvgFilterDef`], [`SvgFilterPrimitive`]):
//!   lowers an SVG 2.0 DOM tree — including `viewBox` -> viewport transform, `<defs>`/`<use>`
//!   instantiation with cycle detection and `MAX_USE_DEPTH = 16`, `<clipPath>`, and `<filter>`
//!   (`FeGaussianBlur`, `FeColorMatrix`, `FeDropShadow`) — into a flat GPU-ready
//!   `Vec<Canvas2dCmd>` command stream.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::f64::consts::{FRAC_PI_2, PI, TAU};

/// Maximum `<use>` instantiation nesting depth before lowering refuses with an error.
pub const MAX_USE_DEPTH: usize = 16;
/// Maximum `Canvas2dContext` `save()`/`restore()` nesting depth.
pub const MAX_STATE_STACK: usize = 64;
/// Maximum single dimension (width or height) accepted for an [`ImageBitmap`].
pub const MAX_BITMAP_DIM: u32 = 16_384;
/// Default adaptive curve flattening tolerance in CSS pixels.
pub const DEFAULT_FLATTEN_TOLERANCE: f32 = 0.25;
/// Maximum recursive subdivision depth for adaptive curve flattening.
const MAX_FLATTEN_DEPTH: u8 = 12;
/// Cubic Bezier control-point factor for a quarter-circle arc: `4/3 * (sqrt(2) - 1)`.
const KAPPA_90: f32 = 0.552_284_75;

// ===========================================================================
// Pure `no_std` Math Helpers (Zero External Dependencies)
// ===========================================================================

#[inline]
fn abs_f32(x: f32) -> f32 { if x < 0.0 { -x } else { x } }
#[inline]
fn abs_f64(x: f64) -> f64 { if x < 0.0 { -x } else { x } }
#[inline]
fn min_f32(a: f32, b: f32) -> f32 { if a < b { a } else { b } }
#[inline]
fn max_f32(a: f32, b: f32) -> f32 { if a > b { a } else { b } }
#[inline]
fn clamp_f32(v: f32, lo: f32, hi: f32) -> f32 { if v < lo { lo } else if v > hi { hi } else { v } }

#[inline]
fn floor_f64(x: f64) -> f64 {
    let i = x as i64 as f64;
    if x < i { i - 1.0 } else { i }
}

#[inline]
fn floor_f32(x: f32) -> f32 { floor_f64(x as f64) as f32 }

#[inline]
fn round_u8(x: f32) -> u8 { (clamp_f32(x, 0.0, 255.0) + 0.5) as u8 }

/// Pure `no_std` IEEE-754 `f64` square root via bit-level initial guess + Newton-Raphson.
fn sqrt_f64(x: f64) -> f64 {
    if x <= 0.0 || !x.is_finite() {
        return if x == 0.0 { 0.0 } else { f64::NAN };
    }
    let guess_bits = (x.to_bits() >> 1) + (0x3ff0_0000_0000_0000_u64 >> 1);
    let mut y = f64::from_bits(guess_bits);
    for _ in 0..6 {
        y = 0.5 * (y + x / y);
    }
    y
}

#[inline]
fn sqrt_f32(x: f32) -> f32 { sqrt_f64(x as f64) as f32 }

/// Pure `no_std` `sin`/`cos` in `f64` using range reduction to `[-PI/2, PI/2]` and
/// Horner-form Taylor polynomials (error < 1e-12).
fn sin_cos_f64(angle: f64) -> (f64, f64) {
    if !angle.is_finite() {
        return (f64::NAN, f64::NAN);
    }
    let mut x = angle - floor_f64((angle + PI) / TAU) * TAU;
    let mut cos_sign = 1.0;
    if x > FRAC_PI_2 {
        x = PI - x;
        cos_sign = -1.0;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
        cos_sign = -1.0;
    }
    let x2 = x * x;
    let s = x * (1.0 - x2 / 6.0 * (1.0 - x2 / 20.0 * (1.0 - x2 / 42.0 * (1.0 - x2 / 72.0 * (1.0 - x2 / 110.0 * (1.0 - x2 / 156.0))))));
    let c = cos_sign * (1.0 - x2 / 2.0 * (1.0 - x2 / 12.0 * (1.0 - x2 / 30.0 * (1.0 - x2 / 56.0 * (1.0 - x2 / 90.0 * (1.0 - x2 / 132.0))))));
    (s, c)
}

#[inline]
fn sin_cos_f32(angle: f32) -> (f32, f32) {
    let (s, c) = sin_cos_f64(angle as f64);
    (s as f32, c as f32)
}

#[inline]
fn tan_f64(angle: f64) -> f64 {
    let (s, c) = sin_cos_f64(angle);
    s / c
}

/// Pure `no_std` `atan(z)` for `|z| <= 1` using half-angle reduction and Taylor series.
fn atan_unit_f64(z: f64) -> f64 {
    let u = z / (1.0 + sqrt_f64(1.0 + z * z));
    let u2 = u * u;
    let (mut term, mut sum, mut denom) = (u, u, 1.0);
    for _ in 0..10 {
        term = -term * u2;
        denom += 2.0;
        sum += term / denom;
    }
    2.0 * sum
}

/// Pure `no_std` `atan2(y, x)` in `f64`.
fn atan2_f64(y: f64, x: f64) -> f64 {
    if x == 0.0 {
        return if y > 0.0 { FRAC_PI_2 } else if y < 0.0 { -FRAC_PI_2 } else { 0.0 };
    }
    let (ax, ay) = (abs_f64(x), abs_f64(y));
    let base = if ay <= ax { atan_unit_f64(ay / ax) } else { FRAC_PI_2 - atan_unit_f64(ax / ay) };
    if x > 0.0 {
        if y >= 0.0 { base } else { -base }
    } else if y >= 0.0 {
        PI - base
    } else {
        -(PI - base)
    }
}

#[inline]
fn atan2_f32(y: f32, x: f32) -> f32 { atan2_f64(y as f64, x as f64) as f32 }

// ===========================================================================
// Errors
// ===========================================================================

/// Errors returned by `Path2D`, `ImageBitmap`, and `Canvas2dContext` operations.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasError {
    /// A radius parameter was negative or non-finite.
    InvalidRadius(f32),
    /// An `ImageBitmap` had zero or out-of-range dimensions.
    InvalidBitmapDimensions { width: u32, height: u32 },
    /// Attempted to draw from an `ImageBitmap` that has already been closed.
    BitmapClosed(u64),
    /// A sprite source or destination rectangle was invalid or out of bounds.
    InvalidBlitRect { bitmap_id: u64, src: SpriteRect, dst: SpriteRect },
    /// A gradient stop offset was outside `[0.0, 1.0]` or non-finite.
    InvalidColorStopOffset(f32),
}

/// Errors returned by SVG 2.0 DOM lowering into GPU `Canvas2dCmd` streams.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgLowerError {
    /// A `<use href="#id">` chain formed a cycle (direct or indirect).
    UseCycleDetected(String),
    /// `<use>` instantiation exceeded [`MAX_USE_DEPTH`].
    MaxUseDepthExceeded { depth: usize, max: usize },
    /// A `<use>`, `<clipPath>`, or `<filter>` referenced an undefined ID.
    UnresolvedReference(String),
    /// Underlying `Path2D` or `ImageBitmap` validation error during lowering.
    Canvas(CanvasError),
}

impl From<CanvasError> for SvgLowerError {
    fn from(err: CanvasError) -> Self { Self::Canvas(err) }
}

// ===========================================================================
// Geometry: Transform2D & Bounding Box
// ===========================================================================

/// Axis-aligned 2D bounding box in user-space coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BBox {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

impl BBox {
    pub const fn new(min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> Self {
        Self { min_x, min_y, max_x, max_y }
    }
    pub const fn from_point(x: f32, y: f32) -> Self {
        Self { min_x: x, min_y: y, max_x: x, max_y: y }
    }
    #[inline]
    pub fn expand_point(&mut self, x: f32, y: f32) {
        self.min_x = min_f32(self.min_x, x);
        self.min_y = min_f32(self.min_y, y);
        self.max_x = max_f32(self.max_x, x);
        self.max_y = max_f32(self.max_y, y);
    }
    pub fn union(&self, other: &BBox) -> BBox {
        BBox {
            min_x: min_f32(self.min_x, other.min_x),
            min_y: min_f32(self.min_y, other.min_y),
            max_x: max_f32(self.max_x, other.max_x),
            max_y: max_f32(self.max_y, other.max_y),
        }
    }
    #[inline]
    pub fn width(&self) -> f32 { max_f32(0.0, self.max_x - self.min_x) }
    #[inline]
    pub fn height(&self) -> f32 { max_f32(0.0, self.max_y - self.min_y) }
    #[inline]
    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.min_x && x <= self.max_x && y >= self.min_y && y <= self.max_y
    }
}

/// 2D affine transformation matrix `[a, b, c, d, e, f]` matching W3C `DOMMatrix` / Canvas2D:
/// `x' = a*x + c*y + e`, `y' = b*x + d*y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Transform2D {
    fn default() -> Self { Self::identity() }
}

impl Transform2D {
    pub const fn identity() -> Self { Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 } }
    pub const fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Self { Self { a, b, c, d, e, f } }
    pub const fn translate(tx: f32, ty: f32) -> Self { Self { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: tx, f: ty } }
    pub const fn scale(sx: f32, sy: f32) -> Self { Self { a: sx, b: 0.0, c: 0.0, d: sy, e: 0.0, f: 0.0 } }

    /// Clockwise rotation in screen coordinates (Y-down) by `radians`.
    pub fn rotate(radians: f32) -> Self {
        let (s, c) = sin_cos_f32(radians);
        Self { a: c, b: s, c: -s, d: c, e: 0.0, f: 0.0 }
    }

    /// Concatenates `self * other` (applies `other` first, then `self`).
    pub fn concat(&self, o: &Transform2D) -> Transform2D {
        Transform2D {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
        }
    }

    #[inline]
    pub fn transform_point(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// Returns the inverse transform, or `None` if singular.
    pub fn invert(&self) -> Option<Transform2D> {
        let det = self.a * self.d - self.b * self.c;
        if abs_f32(det) < 1e-12 || !det.is_finite() {
            return None;
        }
        let inv = 1.0 / det;
        Some(Transform2D {
            a: self.d * inv,
            b: -self.b * inv,
            c: -self.c * inv,
            d: self.a * inv,
            e: (self.c * self.f - self.d * self.e) * inv,
            f: (self.b * self.e - self.a * self.f) * inv,
        })
    }

    pub fn is_finite(&self) -> bool {
        self.a.is_finite() && self.b.is_finite() && self.c.is_finite()
            && self.d.is_finite() && self.e.is_finite() && self.f.is_finite()
    }
}

// ===========================================================================
// Path2D Engine
// ===========================================================================

/// Winding rule used for filling paths and hit-testing (`is_point_in_path`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    /// Non-zero winding rule (default per HTML5 Canvas2D & SVG 2.0).
    #[default]
    NonZero,
    /// Even-odd parity rule.
    EvenOdd,
}

/// Elliptical corner radius `(rx, ry)` for [`Path2D::round_rect`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerRadius {
    pub rx: f32,
    pub ry: f32,
}

impl CornerRadius {
    pub const ZERO: Self = Self { rx: 0.0, ry: 0.0 };
    pub const fn circular(r: f32) -> Self { Self { rx: r, ry: r } }
    pub const fn elliptical(rx: f32, ry: f32) -> Self { Self { rx, ry } }
}

/// Four corner radii for [`Path2D::round_rect`] in CSS order: `[tl, tr, br, bl]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CornerRadii {
    pub top_left: CornerRadius,
    pub top_right: CornerRadius,
    pub bottom_right: CornerRadius,
    pub bottom_left: CornerRadius,
}

impl CornerRadii {
    pub const fn uniform(r: f32) -> Self {
        let c = CornerRadius::circular(r);
        Self { top_left: c, top_right: c, bottom_right: c, bottom_left: c }
    }
    pub const fn from_circular(tl: f32, tr: f32, br: f32, bl: f32) -> Self {
        Self {
            top_left: CornerRadius::circular(tl),
            top_right: CornerRadius::circular(tr),
            bottom_right: CornerRadius::circular(br),
            bottom_left: CornerRadius::circular(bl),
        }
    }
    pub const fn new(
        top_left: CornerRadius,
        top_right: CornerRadius,
        bottom_right: CornerRadius,
        bottom_left: CornerRadius,
    ) -> Self {
        Self { top_left, top_right, bottom_right, bottom_left }
    }

    /// Clamps overlapping corner radii per W3C Canvas2D / CSS Backgrounds & Borders spec.
    pub fn clamped_for_rect(self, width: f32, height: f32) -> Result<Self, CanvasError> {
        for c in [self.top_left, self.top_right, self.bottom_right, self.bottom_left] {
            if !c.rx.is_finite() || c.rx < 0.0 { return Err(CanvasError::InvalidRadius(c.rx)); }
            if !c.ry.is_finite() || c.ry < 0.0 { return Err(CanvasError::InvalidRadius(c.ry)); }
        }
        let (w, h) = (abs_f32(width), abs_f32(height));
        let mut s = 1.0_f32;
        for (sum, limit) in [
            (self.top_left.rx + self.top_right.rx, w),
            (self.bottom_left.rx + self.bottom_right.rx, w),
            (self.top_left.ry + self.bottom_left.ry, h),
            (self.top_right.ry + self.bottom_right.ry, h),
        ] {
            if sum > 0.0 { s = min_f32(s, limit / sum); }
        }
        Ok(Self {
            top_left: CornerRadius::elliptical(self.top_left.rx * s, self.top_left.ry * s),
            top_right: CornerRadius::elliptical(self.top_right.rx * s, self.top_right.ry * s),
            bottom_right: CornerRadius::elliptical(self.bottom_right.rx * s, self.bottom_right.ry * s),
            bottom_left: CornerRadius::elliptical(self.bottom_left.rx * s, self.bottom_left.ry * s),
        })
    }
}

/// Canonical GPU-ready path segment operation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathOp {
    MoveTo { x: f32, y: f32 },
    LineTo { x: f32, y: f32 },
    QuadraticCurveTo { cpx: f32, cpy: f32, x: f32, y: f32 },
    BezierCurveTo { cp1x: f32, cp1y: f32, cp2x: f32, cp2y: f32, x: f32, y: f32 },
    ClosePath,
}

/// W3C `Path2D` vector path builder and geometry query engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path2D {
    ops: Vec<PathOp>,
    current: Option<(f32, f32)>,
    subpath_start: Option<(f32, f32)>,
}

impl Path2D {
    pub fn new() -> Self { Self::default() }
    pub fn ops(&self) -> &[PathOp] { &self.ops }
    pub fn is_empty(&self) -> bool { self.ops.is_empty() }

    pub fn clear(&mut self) {
        self.ops.clear();
        self.current = None;
        self.subpath_start = None;
    }

    pub fn move_to(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() { return; }
        self.ops.push(PathOp::MoveTo { x, y });
        self.current = Some((x, y));
        self.subpath_start = Some((x, y));
    }

    pub fn line_to(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() { return; }
        if self.current.is_none() { self.move_to(x, y); return; }
        self.ops.push(PathOp::LineTo { x, y });
        self.current = Some((x, y));
    }

    pub fn quadratic_curve_to(&mut self, cpx: f32, cpy: f32, x: f32, y: f32) {
        if !cpx.is_finite() || !cpy.is_finite() || !x.is_finite() || !y.is_finite() { return; }
        if self.current.is_none() { self.move_to(cpx, cpy); }
        self.ops.push(PathOp::QuadraticCurveTo { cpx, cpy, x, y });
        self.current = Some((x, y));
    }

    pub fn bezier_curve_to(&mut self, cp1x: f32, cp1y: f32, cp2x: f32, cp2y: f32, x: f32, y: f32) {
        if !cp1x.is_finite() || !cp1y.is_finite() || !cp2x.is_finite()
            || !cp2y.is_finite() || !x.is_finite() || !y.is_finite() { return; }
        if self.current.is_none() { self.move_to(cp1x, cp1y); }
        self.ops.push(PathOp::BezierCurveTo { cp1x, cp1y, cp2x, cp2y, x, y });
        self.current = Some((x, y));
    }

    /// Appends a circular arc tangent to `(current -> (x1, y1))` and `((x1, y1) -> (x2, y2))`.
    pub fn arc_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, radius: f32) -> Result<(), CanvasError> {
        if !radius.is_finite() || radius < 0.0 { return Err(CanvasError::InvalidRadius(radius)); }
        if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() { return Ok(()); }
        let (x0, y0) = match self.current {
            Some(p) => p,
            None => { self.move_to(x1, y1); return Ok(()); }
        };
        let (dx1, dy1) = ((x0 - x1) as f64, (y0 - y1) as f64);
        let (dx2, dy2) = ((x2 - x1) as f64, (y2 - y1) as f64);
        let (len1, len2) = (sqrt_f64(dx1 * dx1 + dy1 * dy1), sqrt_f64(dx2 * dx2 + dy2 * dy2));
        if radius == 0.0 || len1 < 1e-9 || len2 < 1e-9 { self.line_to(x1, y1); return Ok(()); }

        let (ux1, uy1, ux2, uy2) = (dx1 / len1, dy1 / len1, dx2 / len2, dy2 / len2);
        let cross = ux1 * uy2 - uy1 * ux2;
        if abs_f64(cross) < 1e-9 { self.line_to(x1, y1); return Ok(()); }

        let dot = (ux1 * ux2 + uy1 * uy2).clamp(-1.0, 1.0);
        let tan_half = tan_f64(atan2_f64(abs_f64(cross), dot) * 0.5);
        if abs_f64(tan_half) < 1e-9 { self.line_to(x1, y1); return Ok(()); }

        let r = radius as f64;
        let tdist = r / tan_half;
        let (t1x, t1y) = (x1 as f64 + ux1 * tdist, y1 as f64 + uy1 * tdist);
        let (t2x, t2y) = (x1 as f64 + ux2 * tdist, y1 as f64 + uy2 * tdist);
        let (bx, by) = (ux1 + ux2, uy1 + uy2);
        let blen = sqrt_f64(bx * bx + by * by);
        if blen < 1e-9 { self.line_to(x1, y1); return Ok(()); }

        let cdist = sqrt_f64(r * r + tdist * tdist);
        let (cx, cy) = (x1 as f64 + (bx / blen) * cdist, y1 as f64 + (by / blen) * cdist);
        let start_angle = atan2_f64(t1y - cy, t1x - cx) as f32;
        let end_angle = atan2_f64(t2y - cy, t2x - cx) as f32;

        self.line_to(t1x as f32, t1y as f32);
        self.ellipse(cx as f32, cy as f32, radius, radius, 0.0, start_angle, end_angle, cross > 0.0)
    }

    /// Appends an elliptical arc lowered into exact cubic Bezier segments (<= `PI / 2` each).
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        x: f32, y: f32, radius_x: f32, radius_y: f32,
        rotation: f32, start_angle: f32, end_angle: f32, counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        if !radius_x.is_finite() || radius_x < 0.0 { return Err(CanvasError::InvalidRadius(radius_x)); }
        if !radius_y.is_finite() || radius_y < 0.0 { return Err(CanvasError::InvalidRadius(radius_y)); }
        if !x.is_finite() || !y.is_finite() || !rotation.is_finite()
            || !start_angle.is_finite() || !end_angle.is_finite() { return Ok(()); }

        let (sin_r, cos_r) = sin_cos_f64(rotation as f64);
        let (rx, ry, cx, cy) = (radius_x as f64, radius_y as f64, x as f64, y as f64);
        let pt = |t: f64| {
            let (st, ct) = sin_cos_f64(t);
            let (lx, ly) = (rx * ct, ry * st);
            (cx + lx * cos_r - ly * sin_r, cy + lx * sin_r + ly * cos_r)
        };
        let tan = |t: f64| {
            let (st, ct) = sin_cos_f64(t);
            let (dlx, dly) = (-rx * st, ry * ct);
            (dlx * cos_r - dly * sin_r, dlx * sin_r + dly * cos_r)
        };

        let mut sweep = (end_angle as f64) - (start_angle as f64);
        if abs_f64(sweep) < 1e-12 {
            sweep = 0.0;
        } else if counterclockwise {
            if sweep <= -TAU { sweep = -TAU; } else {
                while sweep >= 0.0 { sweep -= TAU; }
                if sweep < -TAU { sweep = -TAU; }
            }
        } else if sweep >= TAU {
            sweep = TAU;
        } else {
            while sweep <= 0.0 { sweep += TAU; }
            if sweep > TAU { sweep = TAU; }
        }

        let (sx, sy) = pt(start_angle as f64);
        if self.current.is_none() { self.move_to(sx as f32, sy as f32); } else { self.line_to(sx as f32, sy as f32); }
        if abs_f64(sweep) < 1e-12 { return Ok(()); }

        let segs = ((abs_f64(sweep) / FRAC_PI_2) as usize).saturating_add(1).min(8);
        let delta = sweep / (segs as f64);
        let alpha = (4.0 / 3.0) * tan_f64(delta * 0.25);
        let mut theta = start_angle as f64;
        for _ in 0..segs {
            let next = theta + delta;
            let ((p0x, p0y), (t0x, t0y)) = (pt(theta), tan(theta));
            let ((p1x, p1y), (t1x, t1y)) = (pt(next), tan(next));
            self.bezier_curve_to(
                (p0x + alpha * t0x) as f32, (p0y + alpha * t0y) as f32,
                (p1x - alpha * t1x) as f32, (p1y - alpha * t1y) as f32,
                p1x as f32, p1y as f32,
            );
            theta = next;
        }
        Ok(())
    }

    pub fn arc(&mut self, x: f32, y: f32, r: f32, start: f32, end: f32, ccw: bool) -> Result<(), CanvasError> {
        self.ellipse(x, y, r, r, 0.0, start, end, ccw)
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() { return; }
        self.move_to(x, y);
        self.line_to(x + w, y);
        self.line_to(x + w, y + h);
        self.line_to(x, y + h);
        self.close_path();
    }

    /// Appends a rounded rectangle subpath with W3C corner-radius clamping.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radii: CornerRadii) -> Result<(), CanvasError> {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() { return Ok(()); }
        let (rx0, rw, mut r) = if w < 0.0 {
            (x + w, -w, CornerRadii::new(radii.top_right, radii.top_left, radii.bottom_left, radii.bottom_right))
        } else {
            (x, w, radii)
        };
        let (ry0, rh) = if h < 0.0 {
            r = CornerRadii::new(r.bottom_left, r.bottom_right, r.top_right, r.top_left);
            (y + h, -h)
        } else {
            (y, h)
        };
        let c = r.clamped_for_rect(rw, rh)?;
        let (tl, tr, br, bl) = (c.top_left, c.top_right, c.bottom_right, c.bottom_left);
        let (x0, y0, x1, y1) = (rx0, ry0, rx0 + rw, ry0 + rh);
        let k = 1.0 - KAPPA_90;

        self.move_to(x0 + tl.rx, y0);
        self.line_to(x1 - tr.rx, y0);
        if tr.rx > 0.0 || tr.ry > 0.0 {
            self.bezier_curve_to(x1 - tr.rx * k, y0, x1, y0 + tr.ry * k, x1, y0 + tr.ry);
        }
        self.line_to(x1, y1 - br.ry);
        if br.rx > 0.0 || br.ry > 0.0 {
            self.bezier_curve_to(x1, y1 - br.ry * k, x1 - br.rx * k, y1, x1 - br.rx, y1);
        }
        self.line_to(x0 + bl.rx, y1);
        if bl.rx > 0.0 || bl.ry > 0.0 {
            self.bezier_curve_to(x0 + bl.rx * k, y1, x0, y1 - bl.ry * k, x0, y1 - bl.ry);
        }
        self.line_to(x0, y0 + tl.ry);
        if tl.rx > 0.0 || tl.ry > 0.0 {
            self.bezier_curve_to(x0, y0 + tl.ry * k, x0 + tl.rx * k, y0, x0 + tl.rx, y0);
        }
        self.close_path();
        Ok(())
    }

    pub fn close_path(&mut self) {
        if let Some(start) = self.subpath_start {
            self.ops.push(PathOp::ClosePath);
            self.current = Some(start);
        }
    }

    /// Appends all operations from `other` into `self`, transformed by `transform` if provided.
    pub fn add_path(&mut self, other: &Path2D, transform: Option<Transform2D>) {
        let m = transform.unwrap_or_else(Transform2D::identity);
        if !m.is_finite() { return; }
        for &op in &other.ops {
            match op {
                PathOp::MoveTo { x, y } => { let (tx, ty) = m.transform_point(x, y); self.move_to(tx, ty); }
                PathOp::LineTo { x, y } => { let (tx, ty) = m.transform_point(x, y); self.line_to(tx, ty); }
                PathOp::QuadraticCurveTo { cpx, cpy, x, y } => {
                    let (tcpx, tcpy) = m.transform_point(cpx, cpy);
                    let (tx, ty) = m.transform_point(x, y);
                    self.quadratic_curve_to(tcpx, tcpy, tx, ty);
                }
                PathOp::BezierCurveTo { cp1x, cp1y, cp2x, cp2y, x, y } => {
                    let (t1x, t1y) = m.transform_point(cp1x, cp1y);
                    let (t2x, t2y) = m.transform_point(cp2x, cp2y);
                    let (tx, ty) = m.transform_point(x, y);
                    self.bezier_curve_to(t1x, t1y, t2x, t2y, tx, ty);
                }
                PathOp::ClosePath => self.close_path(),
            }
        }
    }

    /// Adaptively flattens all curves into polylines within `tolerance` user-space units.
    pub fn flatten(&self, tolerance: f32) -> Vec<Vec<(f32, f32)>> {
        let tol = max_f32(tolerance, 1e-4);
        let mut polylines: Vec<Vec<(f32, f32)>> = Vec::new();
        let mut poly: Vec<(f32, f32)> = Vec::new();
        let (mut cur, mut start) = ((0.0_f32, 0.0_f32), (0.0_f32, 0.0_f32));

        for &op in &self.ops {
            match op {
                PathOp::MoveTo { x, y } => {
                    if !poly.is_empty() { polylines.push(core::mem::take(&mut poly)); }
                    cur = (x, y);
                    start = (x, y);
                    poly.push(cur);
                }
                PathOp::LineTo { x, y } => {
                    if poly.is_empty() { poly.push(cur); }
                    cur = (x, y);
                    poly.push(cur);
                }
                PathOp::QuadraticCurveTo { cpx, cpy, x, y } => {
                    if poly.is_empty() { poly.push(cur); }
                    flatten_quad_recursive(cur, (cpx, cpy), (x, y), tol, 0, &mut poly);
                    cur = (x, y);
                }
                PathOp::BezierCurveTo { cp1x, cp1y, cp2x, cp2y, x, y } => {
                    if poly.is_empty() { poly.push(cur); }
                    flatten_cubic_recursive(cur, (cp1x, cp1y), (cp2x, cp2y), (x, y), tol, 0, &mut poly);
                    cur = (x, y);
                }
                PathOp::ClosePath => {
                    if !poly.is_empty() {
                        if poly.last().copied() != Some(start) { poly.push(start); }
                        polylines.push(core::mem::take(&mut poly));
                        cur = start;
                    }
                }
            }
        }
        if !poly.is_empty() { polylines.push(poly); }
        polylines
    }

    /// Computes the exact tight axis-aligned bounding box using analytic Bezier extrema.
    pub fn bounding_box(&self) -> Option<BBox> {
        let mut bbox: Option<BBox> = None;
        let mut include = |x: f32, y: f32| match &mut bbox {
            Some(b) => b.expand_point(x, y),
            None => bbox = Some(BBox::from_point(x, y)),
        };
        let (mut cur, mut start) = ((0.0_f32, 0.0_f32), (0.0_f32, 0.0_f32));

        for &op in &self.ops {
            match op {
                PathOp::MoveTo { x, y } => { cur = (x, y); start = (x, y); include(x, y); }
                PathOp::LineTo { x, y } => { cur = (x, y); include(x, y); }
                PathOp::QuadraticCurveTo { cpx, cpy, x, y } => {
                    include(x, y);
                    if let Some(t) = quad_extrema_1d(cur.0, cpx, x) {
                        include(eval_quad_1d(cur.0, cpx, x, t), eval_quad_1d(cur.1, cpy, y, t));
                    }
                    if let Some(t) = quad_extrema_1d(cur.1, cpy, y) {
                        include(eval_quad_1d(cur.0, cpx, x, t), eval_quad_1d(cur.1, cpy, y, t));
                    }
                    cur = (x, y);
                }
                PathOp::BezierCurveTo { cp1x, cp1y, cp2x, cp2y, x, y } => {
                    include(x, y);
                    for t in cubic_extrema_1d(cur.0, cp1x, cp2x, x) {
                        include(eval_cubic_1d(cur.0, cp1x, cp2x, x, t), eval_cubic_1d(cur.1, cp1y, cp2y, y, t));
                    }
                    for t in cubic_extrema_1d(cur.1, cp1y, cp2y, y) {
                        include(eval_cubic_1d(cur.0, cp1x, cp2x, x, t), eval_cubic_1d(cur.1, cp1y, cp2y, y, t));
                    }
                    cur = (x, y);
                }
                PathOp::ClosePath => { cur = start; }
            }
        }
        bbox
    }

    /// Exact point-in-path hit test supporting [`FillRule::NonZero`] and [`FillRule::EvenOdd`].
    pub fn is_point_in_path(&self, x: f32, y: f32, fill_rule: FillRule) -> bool {
        self.is_point_in_path_with_tolerance(x, y, fill_rule, DEFAULT_FLATTEN_TOLERANCE)
    }

    /// Point-in-path hit test with a custom curve flattening tolerance.
    pub fn is_point_in_path_with_tolerance(&self, x: f32, y: f32, fill_rule: FillRule, tol: f32) -> bool {
        if !x.is_finite() || !y.is_finite() { return false; }
        let Some(bbox) = self.bounding_box() else { return false; };
        if !bbox.contains_point(x, y) { return false; }

        let polylines = self.flatten(tol);
        let (mut winding, mut crossings) = (0_i32, 0_u32);
        for poly in &polylines {
            if poly.len() < 2 { continue; }
            let n = poly.len();
            let edge_count = if poly[0] == poly[n - 1] { n - 1 } else { n };
            for i in 0..edge_count {
                let ((x0, y0), (x1, y1)) = (poly[i], poly[(i + 1) % n]);
                match fill_rule {
                    FillRule::NonZero => {
                        if y0 <= y {
                            if y1 > y && is_left(x0, y0, x1, y1, x, y) > 0.0 { winding += 1; }
                        } else if y1 <= y && is_left(x0, y0, x1, y1, x, y) < 0.0 {
                            winding -= 1;
                        }
                    }
                    FillRule::EvenOdd => {
                        if (y0 > y) != (y1 > y) {
                            let x_int = x0 + (y - y0) * (x1 - x0) / (y1 - y0);
                            if x < x_int { crossings += 1; }
                        }
                    }
                }
            }
        }
        match fill_rule {
            FillRule::NonZero => winding != 0,
            FillRule::EvenOdd => (crossings & 1) == 1,
        }
    }
}

#[inline]
fn is_left(x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32) -> f32 {
    (x1 - x0) * (y - y0) - (x - x0) * (y1 - y0)
}

#[inline]
fn eval_quad_1d(p0: f32, p1: f32, p2: f32, t: f32) -> f32 {
    let mt = 1.0 - t;
    mt * mt * p0 + 2.0 * mt * t * p1 + t * t * p2
}

#[inline]
fn eval_cubic_1d(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let mt = 1.0 - t;
    mt * mt * mt * p0 + 3.0 * mt * mt * t * p1 + 3.0 * mt * t * t * p2 + t * t * t * p3
}

fn quad_extrema_1d(p0: f32, p1: f32, p2: f32) -> Option<f32> {
    let denom = p0 - 2.0 * p1 + p2;
    if abs_f32(denom) < 1e-12 { return None; }
    let t = (p0 - p1) / denom;
    if t > 0.0 && t < 1.0 { Some(t) } else { None }
}

fn cubic_extrema_1d(p0: f32, p1: f32, p2: f32, p3: f32) -> Vec<f32> {
    let mut roots = Vec::new();
    let a = -p0 + 3.0 * p1 - 3.0 * p2 + p3;
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let c = p1 - p0;
    if abs_f32(a) < 1e-12 {
        if abs_f32(b) > 1e-12 {
            let t = -c / b;
            if t > 0.0 && t < 1.0 { roots.push(t); }
        }
        return roots;
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 { return roots; }
    let sd = sqrt_f32(disc);
    let (t1, t2) = ((-b - sd) / (2.0 * a), (-b + sd) / (2.0 * a));
    if t1 > 0.0 && t1 < 1.0 { roots.push(t1); }
    if t2 > 0.0 && t2 < 1.0 && abs_f32(t2 - t1) > 1e-7 { roots.push(t2); }
    roots
}

fn flatten_quad_recursive(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), tol: f32, depth: u8, out: &mut Vec<(f32, f32)>) {
    let (dx, dy) = (0.5 * (p0.0 + p2.0) - p1.0, 0.5 * (p0.1 + p2.1) - p1.1);
    if 0.25 * (dx * dx + dy * dy) <= tol * tol || depth >= MAX_FLATTEN_DEPTH {
        out.push(p2);
        return;
    }
    let q0 = (0.5 * (p0.0 + p1.0), 0.5 * (p0.1 + p1.1));
    let q1 = (0.5 * (p1.0 + p2.0), 0.5 * (p1.1 + p2.1));
    let mid = (0.5 * (q0.0 + q1.0), 0.5 * (q0.1 + q1.1));
    flatten_quad_recursive(p0, q0, mid, tol, depth + 1, out);
    flatten_quad_recursive(mid, q1, p2, tol, depth + 1, out);
}

fn flatten_cubic_recursive(
    p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32),
    tol: f32, depth: u8, out: &mut Vec<(f32, f32)>,
) {
    let (ux, uy) = (3.0 * p1.0 - 2.0 * p0.0 - p3.0, 3.0 * p1.1 - 2.0 * p0.1 - p3.1);
    let (vx, vy) = (3.0 * p2.0 - 2.0 * p3.0 - p0.0, 3.0 * p2.1 - 2.0 * p3.1 - p0.1);
    if max_f32(ux * ux, vx * vx) + max_f32(uy * uy, vy * vy) <= 16.0 * tol * tol || depth >= MAX_FLATTEN_DEPTH {
        out.push(p3);
        return;
    }
    let m01 = (0.5 * (p0.0 + p1.0), 0.5 * (p0.1 + p1.1));
    let m12 = (0.5 * (p1.0 + p2.0), 0.5 * (p1.1 + p2.1));
    let m23 = (0.5 * (p2.0 + p3.0), 0.5 * (p2.1 + p3.1));
    let q0 = (0.5 * (m01.0 + m12.0), 0.5 * (m01.1 + m12.1));
    let q1 = (0.5 * (m12.0 + m23.0), 0.5 * (m12.1 + m23.1));
    let mid = (0.5 * (q0.0 + q1.0), 0.5 * (q0.1 + q1.1));
    flatten_cubic_recursive(p0, m01, q0, mid, tol, depth + 1, out);
    flatten_cubic_recursive(mid, q1, m23, p3, tol, depth + 1, out);
}

// ===========================================================================
// Paint Styles, Gradients, Compositing & ImageBitmap
// ===========================================================================

/// Straight-alpha 8-bit RGBA color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    pub const WHITE: Self = Self::new(255, 255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self { Self { r, g, b, a } }
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self { Self::new(r, g, b, 255) }

    /// Linearly interpolates each RGBA channel between `self` (`t = 0.0`) and `other` (`t = 1.0`).
    pub fn lerp(self, other: Rgba, t: f32) -> Rgba {
        let k = clamp_f32(t, 0.0, 1.0);
        let inv = 1.0 - k;
        Rgba {
            r: round_u8(self.r as f32 * inv + other.r as f32 * k),
            g: round_u8(self.g as f32 * inv + other.g as f32 * k),
            b: round_u8(self.b as f32 * inv + other.b as f32 * k),
            a: round_u8(self.a as f32 * inv + other.a as f32 * k),
        }
    }
}

/// Gradient stop at normalized position `offset` in `[0.0, 1.0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub offset: f32,
    pub color: Rgba,
}

impl ColorStop {
    pub fn new(offset: f32, color: Rgba) -> Result<Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::InvalidColorStopOffset(offset));
        }
        Ok(Self { offset, color })
    }
}

/// Gradient spread mode outside `[0.0, 1.0]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GradientSpread {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

/// Evaluates gradient [`ColorStop`]s at parameter `t` with clamping/spread and linear RGBA lerp.
pub fn sample_gradient_stops(stops: &[ColorStop], t: f32, spread: GradientSpread) -> Rgba {
    if stops.is_empty() { return Rgba::TRANSPARENT; }
    if stops.len() == 1 { return stops[0].color; }

    let u = if !t.is_finite() {
        0.0
    } else {
        match spread {
            GradientSpread::Pad => clamp_f32(t, 0.0, 1.0),
            GradientSpread::Repeat => clamp_f32(t - floor_f32(t), 0.0, 1.0),
            GradientSpread::Reflect => {
                let p = t - 2.0 * floor_f32(t * 0.5);
                clamp_f32(if p <= 1.0 { p } else { 2.0 - p }, 0.0, 1.0)
            }
        }
    };

    let mut sorted: Vec<ColorStop> = stops.to_vec();
    sorted.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    if u <= sorted[0].offset { return sorted[0].color; }
    let last = sorted[sorted.len() - 1];
    if u >= last.offset { return last.color; }

    for pair in sorted.windows(2) {
        let (s0, s1) = (pair[0], pair[1]);
        if u >= s0.offset && u <= s1.offset {
            let span = s1.offset - s0.offset;
            return if span <= 1e-7 { s1.color } else { s0.color.lerp(s1.color, (u - s0.offset) / span) };
        }
    }
    last.color
}

/// Linear gradient paint from `(x0, y0)` to `(x1, y1)`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    pub x0: f32, pub y0: f32, pub x1: f32, pub y1: f32,
    pub stops: Vec<ColorStop>,
    pub spread: GradientSpread,
}

impl LinearGradient {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1, stops: Vec::new(), spread: GradientSpread::Pad }
    }
    pub fn add_color_stop(&mut self, offset: f32, color: Rgba) -> Result<(), CanvasError> {
        self.stops.push(ColorStop::new(offset, color)?);
        self.stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(())
    }
    pub fn sample_gradient(&self, t: f32) -> Rgba { sample_gradient_stops(&self.stops, t, self.spread) }
    pub fn sample_at(&self, x: f32, y: f32) -> Rgba {
        let (dx, dy) = (self.x1 - self.x0, self.y1 - self.y0);
        let len_sq = dx * dx + dy * dy;
        if len_sq <= 1e-12 { return self.sample_gradient(0.0); }
        self.sample_gradient(((x - self.x0) * dx + (y - self.y0) * dy) / len_sq)
    }
}

/// Radial gradient paint from inner circle `(x0, y0, r0)` to outer circle `(x1, y1, r1)`.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
    pub x0: f32, pub y0: f32, pub r0: f32,
    pub x1: f32, pub y1: f32, pub r1: f32,
    pub stops: Vec<ColorStop>,
    pub spread: GradientSpread,
}

impl RadialGradient {
    pub fn new(x0: f32, y0: f32, r0: f32, x1: f32, y1: f32, r1: f32) -> Result<Self, CanvasError> {
        if !r0.is_finite() || r0 < 0.0 { return Err(CanvasError::InvalidRadius(r0)); }
        if !r1.is_finite() || r1 < 0.0 { return Err(CanvasError::InvalidRadius(r1)); }
        Ok(Self { x0, y0, r0, x1, y1, r1, stops: Vec::new(), spread: GradientSpread::Pad })
    }
    pub fn add_color_stop(&mut self, offset: f32, color: Rgba) -> Result<(), CanvasError> {
        self.stops.push(ColorStop::new(offset, color)?);
        self.stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(())
    }
    pub fn sample_gradient(&self, t: f32) -> Rgba { sample_gradient_stops(&self.stops, t, self.spread) }
    pub fn sample_at(&self, x: f32, y: f32) -> Rgba {
        let dist = sqrt_f32((x - self.x1) * (x - self.x1) + (y - self.y1) * (y - self.y1));
        let span = self.r1 - self.r0;
        if abs_f32(span) <= 1e-12 {
            return self.sample_gradient(if dist <= self.r0 { 0.0 } else { 1.0 });
        }
        self.sample_gradient((dist - self.r0) / span)
    }
}

/// Conic gradient paint centered at `(cx, cy)` starting at `start_angle` (radians).
#[derive(Clone, Debug, PartialEq)]
pub struct ConicGradient {
    pub start_angle: f32, pub cx: f32, pub cy: f32,
    pub stops: Vec<ColorStop>,
    pub spread: GradientSpread,
}

impl ConicGradient {
    pub fn new(start_angle: f32, cx: f32, cy: f32) -> Self {
        Self { start_angle, cx, cy, stops: Vec::new(), spread: GradientSpread::Pad }
    }
    pub fn add_color_stop(&mut self, offset: f32, color: Rgba) -> Result<(), CanvasError> {
        self.stops.push(ColorStop::new(offset, color)?);
        self.stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Ok(())
    }
    pub fn sample_gradient(&self, t: f32) -> Rgba { sample_gradient_stops(&self.stops, t, self.spread) }
    pub fn sample_at(&self, x: f32, y: f32) -> Rgba {
        let angle = atan2_f32(y - self.cy, x - self.cx) - self.start_angle;
        let tau = TAU as f32;
        self.sample_gradient((angle / tau) - floor_f32(angle / tau))
    }
}

/// Tiling repetition mode for [`CanvasPattern`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PatternRepetition { #[default] Repeat, RepeatX, RepeatY, NoRepeat }

/// Texture pattern paint referencing a GPU-backed [`ImageBitmap`] handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasPattern {
    pub bitmap_id: u64,
    pub repetition: PatternRepetition,
    pub transform: Transform2D,
}

/// Fill or stroke paint style for `Canvas2D` and SVG 2.0 primitives.
#[derive(Clone, Debug, PartialEq)]
pub enum CanvasStyle {
    Solid(Rgba),
    LinearGradient(LinearGradient),
    RadialGradient(RadialGradient),
    ConicGradient(ConicGradient),
    Pattern(CanvasPattern),
}

impl CanvasStyle {
    pub fn sample_gradient(&self, t: f32) -> Option<Rgba> {
        match self {
            CanvasStyle::Solid(c) => Some(*c),
            CanvasStyle::LinearGradient(g) => Some(g.sample_gradient(t)),
            CanvasStyle::RadialGradient(g) => Some(g.sample_gradient(t)),
            CanvasStyle::ConicGradient(g) => Some(g.sample_gradient(t)),
            CanvasStyle::Pattern(_) => None,
        }
    }
}

/// Porter-Duff compositing and CSS blend operators for hardware-accelerated `Canvas2D`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CompositeOp {
    #[default]
    SourceOver, SourceIn, SourceOut, SourceAtop,
    DestinationOver, DestinationIn, DestinationOut, DestinationAtop,
    Lighter, Copy, Xor,
    Multiply, Screen, Overlay, Darken, Lighten,
    ColorDodge, ColorBurn, HardLight, SoftLight, Difference, Exclusion,
}

impl CompositeOp {
    pub const fn is_porter_duff(self) -> bool {
        matches!(
            self,
            Self::SourceOver | Self::SourceIn | Self::SourceOut | Self::SourceAtop
                | Self::DestinationOver | Self::DestinationIn | Self::DestinationOut
                | Self::DestinationAtop | Self::Lighter | Self::Copy | Self::Xor
        )
    }
    pub const fn is_blend_mode(self) -> bool { !self.is_porter_duff() }

    pub fn from_css_name(name: &str) -> Option<Self> {
        match name {
            "source-over" => Some(Self::SourceOver),
            "source-in" => Some(Self::SourceIn),
            "source-out" => Some(Self::SourceOut),
            "source-atop" => Some(Self::SourceAtop),
            "destination-over" => Some(Self::DestinationOver),
            "destination-in" => Some(Self::DestinationIn),
            "destination-out" => Some(Self::DestinationOut),
            "destination-atop" => Some(Self::DestinationAtop),
            "lighter" => Some(Self::Lighter),
            "copy" => Some(Self::Copy),
            "xor" => Some(Self::Xor),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "overlay" => Some(Self::Overlay),
            "darken" => Some(Self::Darken),
            "lighten" => Some(Self::Lighten),
            "color-dodge" => Some(Self::ColorDodge),
            "color-burn" => Some(Self::ColorBurn),
            "hard-light" => Some(Self::HardLight),
            "soft-light" => Some(Self::SoftLight),
            "difference" => Some(Self::Difference),
            "exclusion" => Some(Self::Exclusion),
            _ => None,
        }
    }
}

/// GPU texture pixel format for [`ImageBitmap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PixelFormat { #[default] Rgba8Unorm, Bgra8Unorm, Rgba8UnormPremul }

/// Rectangle descriptor for sprite atlas source/destination blitting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteRect { pub x: f32, pub y: f32, pub width: f32, pub height: f32 }

impl SpriteRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self { Self { x, y, width, height } }
    pub fn is_valid_positive(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.width.is_finite()
            && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// Validated zero-copy GPU sprite blit descriptor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlitDescriptor { pub bitmap_id: u64, pub src_rect: SpriteRect, pub dst_rect: SpriteRect }

/// Hardware-backed decoded image handle for zero-copy `Canvas2D` sprite blitting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageBitmap {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    closed: bool,
}

impl ImageBitmap {
    pub fn new(id: u64, width: u32, height: u32, format: PixelFormat) -> Result<Self, CanvasError> {
        if width == 0 || height == 0 || width > MAX_BITMAP_DIM || height > MAX_BITMAP_DIM {
            return Err(CanvasError::InvalidBitmapDimensions { width, height });
        }
        Ok(Self { id, width, height, format, closed: false })
    }
    pub fn close(&mut self) { self.closed = true; }
    pub const fn is_closed(&self) -> bool { self.closed }
    pub fn full_rect(&self) -> SpriteRect { SpriteRect::new(0.0, 0.0, self.width as f32, self.height as f32) }

    /// Validates source & destination rectangles for zero-copy GPU texture blitting.
    pub fn validate_blit(&self, src: SpriteRect, dst: SpriteRect) -> Result<BlitDescriptor, CanvasError> {
        if self.closed { return Err(CanvasError::BitmapClosed(self.id)); }
        if !src.is_valid_positive() || !dst.is_valid_positive()
            || src.x < 0.0 || src.y < 0.0
            || src.x + src.width > self.width as f32
            || src.y + src.height > self.height as f32
        {
            return Err(CanvasError::InvalidBlitRect { bitmap_id: self.id, src, dst });
        }
        Ok(BlitDescriptor { bitmap_id: self.id, src_rect: src, dst_rect: dst })
    }
}

// ===========================================================================
// Canvas2D State Stack & GPU Command Stream
// ===========================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineCap { #[default] Butt, Round, Square }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineJoin { #[default] Miter, Round, Bevel }

#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    pub line_width: f32,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f32,
    pub line_dash: Vec<f32>,
    pub line_dash_offset: f32,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            line_width: 1.0, line_cap: LineCap::Butt, line_join: LineJoin::Miter,
            miter_limit: 10.0, line_dash: Vec::new(), line_dash_offset: 0.0,
        }
    }
}

/// Snapshot of mutable `Canvas2D` drawing state managed by `save()` / `restore()`.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas2dState {
    pub transform: Transform2D,
    pub fill_style: CanvasStyle,
    pub stroke_style: CanvasStyle,
    pub stroke: StrokeStyle,
    pub global_alpha: f32,
    pub composite_op: CompositeOp,
    pub clip_depth: usize,
}

impl Default for Canvas2dState {
    fn default() -> Self {
        Self {
            transform: Transform2D::identity(),
            fill_style: CanvasStyle::Solid(Rgba::BLACK),
            stroke_style: CanvasStyle::Solid(Rgba::BLACK),
            stroke: StrokeStyle::default(),
            global_alpha: 1.0,
            composite_op: CompositeOp::SourceOver,
            clip_depth: 0,
        }
    }
}

/// Flat hardware-accelerated `Canvas2D` / SVG 2.0 GPU command stream item.
#[derive(Clone, Debug, PartialEq)]
pub enum Canvas2dCmd {
    Save,
    Restore,
    SetTransform(Transform2D),
    SetGlobalAlpha(f32),
    SetCompositeOp(CompositeOp),
    FillPath {
        path: Path2D, style: CanvasStyle, fill_rule: FillRule,
        transform: Transform2D, global_alpha: f32, composite_op: CompositeOp,
    },
    StrokePath {
        path: Path2D, style: CanvasStyle, stroke: StrokeStyle,
        transform: Transform2D, global_alpha: f32, composite_op: CompositeOp,
    },
    PushClip { path: Path2D, fill_rule: FillRule, transform: Transform2D },
    PopClip,
    PushFilter { filter_id: String, primitives: Vec<SvgFilterPrimitive>, region: Option<BBox> },
    PopFilter,
    DrawImageBitmap {
        blit: BlitDescriptor, transform: Transform2D, global_alpha: f32, composite_op: CompositeOp,
    },
    ClearRect { rect: SpriteRect, transform: Transform2D },
}

/// Stateful `Canvas2D` command recorder with `save()`/`restore()` state stack.
#[derive(Clone, Debug)]
pub struct Canvas2dContext {
    width: f32,
    height: f32,
    state: Canvas2dState,
    stack: Vec<Canvas2dState>,
    commands: Vec<Canvas2dCmd>,
}

impl Canvas2dContext {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width: max_f32(0.0, width),
            height: max_f32(0.0, height),
            state: Canvas2dState::default(),
            stack: Vec::new(),
            commands: Vec::new(),
        }
    }

    pub fn width(&self) -> f32 { self.width }
    pub fn height(&self) -> f32 { self.height }
    pub fn state(&self) -> &Canvas2dState { &self.state }
    pub fn stack_depth(&self) -> usize { self.stack.len() }
    pub fn commands(&self) -> &[Canvas2dCmd] { &self.commands }
    pub fn take_commands(&mut self) -> Vec<Canvas2dCmd> { core::mem::take(&mut self.commands) }

    pub fn save(&mut self) {
        if self.stack.len() < MAX_STATE_STACK {
            self.stack.push(self.state.clone());
            self.commands.push(Canvas2dCmd::Save);
        }
    }

    pub fn restore(&mut self) {
        if let Some(prev) = self.stack.pop() {
            while self.state.clip_depth > prev.clip_depth {
                self.commands.push(Canvas2dCmd::PopClip);
                self.state.clip_depth -= 1;
            }
            self.state = prev;
            self.commands.push(Canvas2dCmd::Restore);
        }
    }

    pub fn set_transform(&mut self, t: Transform2D) {
        if t.is_finite() {
            self.state.transform = t;
            self.commands.push(Canvas2dCmd::SetTransform(t));
        }
    }

    pub fn transform(&mut self, other: Transform2D) {
        if other.is_finite() { self.set_transform(self.state.transform.concat(&other)); }
    }
    pub fn translate(&mut self, tx: f32, ty: f32) { self.transform(Transform2D::translate(tx, ty)); }
    pub fn scale(&mut self, sx: f32, sy: f32) { self.transform(Transform2D::scale(sx, sy)); }
    pub fn rotate(&mut self, radians: f32) { self.transform(Transform2D::rotate(radians)); }
    pub fn reset_transform(&mut self) { self.set_transform(Transform2D::identity()); }
    pub fn set_fill_style(&mut self, style: CanvasStyle) { self.state.fill_style = style; }
    pub fn set_stroke_style(&mut self, style: CanvasStyle) { self.state.stroke_style = style; }
    pub fn set_line_width(&mut self, w: f32) { if w.is_finite() && w > 0.0 { self.state.stroke.line_width = w; } }
    pub fn set_line_cap(&mut self, cap: LineCap) { self.state.stroke.line_cap = cap; }
    pub fn set_line_join(&mut self, join: LineJoin) { self.state.stroke.line_join = join; }

    pub fn set_global_alpha(&mut self, alpha: f32) {
        if alpha.is_finite() && (0.0..=1.0).contains(&alpha) {
            self.state.global_alpha = alpha;
            self.commands.push(Canvas2dCmd::SetGlobalAlpha(alpha));
        }
    }

    pub fn set_composite_op(&mut self, op: CompositeOp) {
        self.state.composite_op = op;
        self.commands.push(Canvas2dCmd::SetCompositeOp(op));
    }

    pub fn fill_path(&mut self, path: &Path2D, fill_rule: FillRule) {
        if path.is_empty() { return; }
        self.commands.push(Canvas2dCmd::FillPath {
            path: path.clone(), style: self.state.fill_style.clone(), fill_rule,
            transform: self.state.transform, global_alpha: self.state.global_alpha,
            composite_op: self.state.composite_op,
        });
    }

    pub fn stroke_path(&mut self, path: &Path2D) {
        if path.is_empty() { return; }
        self.commands.push(Canvas2dCmd::StrokePath {
            path: path.clone(), style: self.state.stroke_style.clone(),
            stroke: self.state.stroke.clone(), transform: self.state.transform,
            global_alpha: self.state.global_alpha, composite_op: self.state.composite_op,
        });
    }

    pub fn clip(&mut self, path: &Path2D, fill_rule: FillRule) {
        self.state.clip_depth += 1;
        self.commands.push(Canvas2dCmd::PushClip {
            path: path.clone(), fill_rule, transform: self.state.transform,
        });
    }

    pub fn draw_image(&mut self, bmp: &ImageBitmap, src: Option<SpriteRect>, dst: SpriteRect) -> Result<(), CanvasError> {
        let blit = bmp.validate_blit(src.unwrap_or_else(|| bmp.full_rect()), dst)?;
        self.commands.push(Canvas2dCmd::DrawImageBitmap {
            blit, transform: self.state.transform,
            global_alpha: self.state.global_alpha, composite_op: self.state.composite_op,
        });
        Ok(())
    }

    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let rect = SpriteRect::new(x, y, w, h);
        if rect.is_valid_positive() {
            self.commands.push(Canvas2dCmd::ClearRect { rect, transform: self.state.transform });
        }
    }
}

// ===========================================================================
// SVG 2.0 DOM & Lowering Engine
// ===========================================================================

/// SVG `viewBox="min-x min-y width height"`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgViewBox { pub min_x: f32, pub min_y: f32, pub width: f32, pub height: f32 }

impl SvgViewBox {
    pub const fn new(min_x: f32, min_y: f32, width: f32, height: f32) -> Self {
        Self { min_x, min_y, width, height }
    }
}

/// SVG `preserveAspectRatio` fit behavior for `viewBox` -> viewport mapping.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PreserveAspectRatio { None, #[default] Meet, Slice }

/// SVG 2.0 / Filter Effects Level 1 filter primitive.
#[derive(Clone, Debug, PartialEq)]
pub enum SvgFilterPrimitive {
    FeGaussianBlur { std_dev_x: f32, std_dev_y: f32 },
    FeColorMatrix { matrix: [f32; 20] },
    FeDropShadow {
        dx: f32, dy: f32, std_dev_x: f32, std_dev_y: f32,
        flood_color: Rgba, flood_opacity: f32,
    },
}

impl SvgFilterPrimitive {
    pub const fn identity_color_matrix() -> Self {
        Self::FeColorMatrix {
            matrix: [
                1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
            ],
        }
    }
    pub const fn grayscale_color_matrix() -> Self {
        Self::FeColorMatrix {
            matrix: [
                0.2126, 0.7152, 0.0722, 0.0, 0.0, 0.2126, 0.7152, 0.0722, 0.0, 0.0,
                0.2126, 0.7152, 0.0722, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0,
            ],
        }
    }
}

/// `<filter id="...">` definition stored in `<defs>`.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgFilterDef {
    pub id: String,
    pub primitives: Vec<SvgFilterPrimitive>,
    pub region: Option<BBox>,
}

/// `<clipPath id="...">` definition stored in `<defs>`.
#[derive(Clone, Debug, PartialEq)]
pub struct SvgClipPathDef {
    pub id: String,
    pub shapes: Vec<Path2D>,
    pub fill_rule: FillRule,
    pub transform: Transform2D,
}

/// Inheritable SVG 2.0 presentation attributes on an [`Svg2Node`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgStyle {
    pub fill: Option<CanvasStyle>,
    pub stroke: Option<CanvasStyle>,
    pub stroke_width: Option<f32>,
    pub stroke_linecap: Option<LineCap>,
    pub stroke_linejoin: Option<LineJoin>,
    pub fill_rule: Option<FillRule>,
    pub opacity: Option<f32>,
    pub composite_op: Option<CompositeOp>,
    pub clip_path_ref: Option<String>,
    pub filter_ref: Option<String>,
}

#[derive(Clone, Debug)]
struct ResolvedSvgStyle {
    fill: Option<CanvasStyle>,
    stroke: Option<CanvasStyle>,
    stroke_width: f32,
    stroke_linecap: LineCap,
    stroke_linejoin: LineJoin,
    fill_rule: FillRule,
    opacity: f32,
    composite_op: CompositeOp,
}

impl Default for ResolvedSvgStyle {
    fn default() -> Self {
        Self {
            fill: Some(CanvasStyle::Solid(Rgba::BLACK)),
            stroke: None, stroke_width: 1.0,
            stroke_linecap: LineCap::Butt, stroke_linejoin: LineJoin::Miter,
            fill_rule: FillRule::NonZero, opacity: 1.0, composite_op: CompositeOp::SourceOver,
        }
    }
}

impl ResolvedSvgStyle {
    fn apply(&self, o: &SvgStyle) -> Self {
        Self {
            fill: o.fill.clone().or_else(|| self.fill.clone()),
            stroke: o.stroke.clone().or_else(|| self.stroke.clone()),
            stroke_width: o.stroke_width.unwrap_or(self.stroke_width),
            stroke_linecap: o.stroke_linecap.unwrap_or(self.stroke_linecap),
            stroke_linejoin: o.stroke_linejoin.unwrap_or(self.stroke_linejoin),
            fill_rule: o.fill_rule.unwrap_or(self.fill_rule),
            opacity: clamp_f32(self.opacity * o.opacity.unwrap_or(1.0), 0.0, 1.0),
            composite_op: o.composite_op.unwrap_or(self.composite_op),
        }
    }
}

/// SVG 2.0 element variant.
#[derive(Clone, Debug, PartialEq)]
pub enum Svg2NodeKind {
    Group { children: Vec<Svg2Node> },
    Path { path: Path2D },
    Rect { x: f32, y: f32, width: f32, height: f32, rx: f32, ry: f32 },
    Circle { cx: f32, cy: f32, r: f32 },
    Ellipse { cx: f32, cy: f32, rx: f32, ry: f32 },
    Line { x1: f32, y1: f32, x2: f32, y2: f32 },
    Polyline { points: Vec<(f32, f32)> },
    Polygon { points: Vec<(f32, f32)> },
    Use { href: String, x: f32, y: f32 },
    Image { bitmap: ImageBitmap, x: f32, y: f32, width: f32, height: f32 },
}

/// An SVG 2.0 DOM node with optional `id`, local affine `transform`, and presentation `style`.
#[derive(Clone, Debug, PartialEq)]
pub struct Svg2Node {
    pub id: Option<String>,
    pub transform: Transform2D,
    pub style: SvgStyle,
    pub kind: Svg2NodeKind,
}

impl Svg2Node {
    pub fn new(kind: Svg2NodeKind) -> Self {
        Self { id: None, transform: Transform2D::identity(), style: SvgStyle::default(), kind }
    }
    pub fn with_id(mut self, id: impl Into<String>) -> Self { self.id = Some(id.into()); self }
    pub fn with_transform(mut self, t: Transform2D) -> Self { self.transform = t; self }
    pub fn with_style(mut self, style: SvgStyle) -> Self { self.style = style; self }
}

/// SVG `<defs>` registry holding reusable nodes, `<clipPath>`s, `<filter>`s, and paint styles.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Svg2Defs {
    pub nodes: BTreeMap<String, Svg2Node>,
    pub clip_paths: BTreeMap<String, SvgClipPathDef>,
    pub filters: BTreeMap<String, SvgFilterDef>,
    pub styles: BTreeMap<String, CanvasStyle>,
}

impl Svg2Defs {
    pub fn new() -> Self { Self::default() }
    pub fn add_node(&mut self, id: impl Into<String>, node: Svg2Node) { self.nodes.insert(id.into(), node); }
    pub fn add_clip_path(&mut self, def: SvgClipPathDef) { self.clip_paths.insert(def.id.clone(), def); }
    pub fn add_filter(&mut self, def: SvgFilterDef) { self.filters.insert(def.id.clone(), def); }
    pub fn add_style(&mut self, id: impl Into<String>, style: CanvasStyle) { self.styles.insert(id.into(), style); }
}

/// Top-level SVG 2.0 document ready to be lowered into a GPU `Vec<Canvas2dCmd>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Svg2Document {
    pub width: f32,
    pub height: f32,
    pub view_box: Option<SvgViewBox>,
    pub preserve_aspect_ratio: PreserveAspectRatio,
    pub defs: Svg2Defs,
    pub root_nodes: Vec<Svg2Node>,
}

impl Svg2Document {
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            width, height, view_box: None, preserve_aspect_ratio: PreserveAspectRatio::Meet,
            defs: Svg2Defs::new(), root_nodes: Vec::new(),
        }
    }

    /// Computes the `viewBox` -> `(width, height)` viewport affine transform matrix.
    pub fn viewbox_transform(&self) -> Transform2D {
        let Some(vb) = self.view_box.filter(|v| v.width > 0.0 && v.height > 0.0) else {
            return Transform2D::identity();
        };
        if self.width <= 0.0 || self.height <= 0.0 { return Transform2D::identity(); }
        let (sx, sy) = (self.width / vb.width, self.height / vb.height);
        match self.preserve_aspect_ratio {
            PreserveAspectRatio::None => {
                Transform2D::scale(sx, sy).concat(&Transform2D::translate(-vb.min_x, -vb.min_y))
            }
            PreserveAspectRatio::Meet | PreserveAspectRatio::Slice => {
                let s = if self.preserve_aspect_ratio == PreserveAspectRatio::Meet { min_f32(sx, sy) } else { max_f32(sx, sy) };
                let (tx, ty) = ((self.width - vb.width * s) * 0.5, (self.height - vb.height * s) * 0.5);
                Transform2D::translate(tx, ty)
                    .concat(&Transform2D::scale(s, s))
                    .concat(&Transform2D::translate(-vb.min_x, -vb.min_y))
            }
        }
    }

    /// Lowers this SVG 2.0 DOM tree into a flat GPU-ready `Vec<Canvas2dCmd>` command list.
    pub fn lower_to_commands(&self) -> Result<Vec<Canvas2dCmd>, SvgLowerError> {
        let mut id_index: BTreeMap<&str, &Svg2Node> = BTreeMap::new();
        for (id, node) in &self.defs.nodes { id_index.insert(id.as_str(), node); }
        for node in &self.root_nodes { index_node_ids(node, &mut id_index); }

        let mut cmds = Vec::new();
        let root_xform = self.viewbox_transform();
        let has_vb = self.view_box.is_some();
        if has_vb {
            cmds.push(Canvas2dCmd::Save);
            cmds.push(Canvas2dCmd::SetTransform(root_xform));
        }

        let base_style = ResolvedSvgStyle::default();
        let mut use_stack: Vec<&str> = Vec::new();
        for node in &self.root_nodes {
            self.lower_node(node, root_xform, &base_style, &id_index, &mut use_stack, &mut cmds)?;
        }

        if has_vb { cmds.push(Canvas2dCmd::Restore); }
        Ok(cmds)
    }

    fn lower_node<'a>(
        &'a self,
        node: &'a Svg2Node,
        parent_xform: Transform2D,
        parent_style: &ResolvedSvgStyle,
        id_index: &BTreeMap<&'a str, &'a Svg2Node>,
        use_stack: &mut Vec<&'a str>,
        cmds: &mut Vec<Canvas2dCmd>,
    ) -> Result<(), SvgLowerError> {
        let cur_xform = parent_xform.concat(&node.transform);
        let style = parent_style.apply(&node.style);

        let mut pushed_filter = false;
        if let Some(raw_ref) = node.style.filter_ref.as_deref() {
            let fid = normalize_svg_ref(raw_ref);
            let fdef = self.defs.filters.get(fid)
                .ok_or_else(|| SvgLowerError::UnresolvedReference(fid.to_string()))?;
            cmds.push(Canvas2dCmd::PushFilter {
                filter_id: fdef.id.clone(), primitives: fdef.primitives.clone(), region: fdef.region,
            });
            pushed_filter = true;
        }

        let mut pushed_clips = 0usize;
        if let Some(raw_ref) = node.style.clip_path_ref.as_deref() {
            let cid = normalize_svg_ref(raw_ref);
            let cdef = self.defs.clip_paths.get(cid)
                .ok_or_else(|| SvgLowerError::UnresolvedReference(cid.to_string()))?;
            let mut combined = Path2D::new();
            for shape in &cdef.shapes { combined.add_path(shape, None); }
            if !combined.is_empty() {
                cmds.push(Canvas2dCmd::PushClip {
                    path: combined, fill_rule: cdef.fill_rule, transform: cur_xform.concat(&cdef.transform),
                });
                pushed_clips += 1;
            }
        }

        let res = match &node.kind {
            Svg2NodeKind::Group { children } => {
                for child in children {
                    self.lower_node(child, cur_xform, &style, id_index, use_stack, cmds)?;
                }
                Ok(())
            }
            Svg2NodeKind::Use { href, x, y } => {
                let tid = normalize_svg_ref(href);
                if use_stack.iter().any(|&a| a == tid) {
                    return Err(SvgLowerError::UseCycleDetected(tid.to_string()));
                }
                if use_stack.len() >= MAX_USE_DEPTH {
                    return Err(SvgLowerError::MaxUseDepthExceeded { depth: use_stack.len() + 1, max: MAX_USE_DEPTH });
                }
                let target = *id_index.get(tid)
                    .ok_or_else(|| SvgLowerError::UnresolvedReference(tid.to_string()))?;
                use_stack.push(tid);
                let inner = self.lower_node(target, cur_xform.concat(&Transform2D::translate(*x, *y)), &style, id_index, use_stack, cmds);
                use_stack.pop();
                inner
            }
            Svg2NodeKind::Image { bitmap, x, y, width, height } => {
                let blit = bitmap.validate_blit(bitmap.full_rect(), SpriteRect::new(*x, *y, *width, *height))?;
                cmds.push(Canvas2dCmd::DrawImageBitmap {
                    blit, transform: cur_xform, global_alpha: style.opacity, composite_op: style.composite_op,
                });
                Ok(())
            }
            _ => {
                let path = shape_to_path(&node.kind)?;
                if !path.is_empty() {
                    if let Some(fill) = &style.fill {
                        cmds.push(Canvas2dCmd::FillPath {
                            path: path.clone(), style: fill.clone(), fill_rule: style.fill_rule,
                            transform: cur_xform, global_alpha: style.opacity, composite_op: style.composite_op,
                        });
                    }
                    if let Some(stroke_paint) = &style.stroke {
                        if style.stroke_width > 0.0 {
                            cmds.push(Canvas2dCmd::StrokePath {
                                path, style: stroke_paint.clone(),
                                stroke: StrokeStyle {
                                    line_width: style.stroke_width, line_cap: style.stroke_linecap,
                                    line_join: style.stroke_linejoin, ..StrokeStyle::default()
                                },
                                transform: cur_xform, global_alpha: style.opacity, composite_op: style.composite_op,
                            });
                        }
                    }
                }
                Ok(())
            }
        };

        for _ in 0..pushed_clips { cmds.push(Canvas2dCmd::PopClip); }
        if pushed_filter { cmds.push(Canvas2dCmd::PopFilter); }
        res
    }
}

fn index_node_ids<'a>(node: &'a Svg2Node, index: &mut BTreeMap<&'a str, &'a Svg2Node>) {
    if let Some(id) = node.id.as_deref() { index.entry(id).or_insert(node); }
    if let Svg2NodeKind::Group { children } = &node.kind {
        for child in children { index_node_ids(child, index); }
    }
}

fn normalize_svg_ref(raw: &str) -> &str {
    let t = raw.trim();
    let inner = t.strip_prefix("url(").map(|r| r.strip_suffix(')').unwrap_or(r).trim()).unwrap_or(t);
    let unquoted = inner.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(inner);
    unquoted.strip_prefix('#').unwrap_or(unquoted)
}

fn shape_to_path(kind: &Svg2NodeKind) -> Result<Path2D, CanvasError> {
    let mut p = Path2D::new();
    match kind {
        Svg2NodeKind::Path { path } => return Ok(path.clone()),
        Svg2NodeKind::Rect { x, y, width, height, rx, ry } => {
            if *rx > 0.0 || *ry > 0.0 {
                let c = CornerRadius::elliptical(if *rx > 0.0 { *rx } else { *ry }, if *ry > 0.0 { *ry } else { *rx });
                p.round_rect(*x, *y, *width, *height, CornerRadii::new(c, c, c, c))?;
            } else {
                p.rect(*x, *y, *width, *height);
            }
        }
        Svg2NodeKind::Circle { cx, cy, r } => { p.arc(*cx, *cy, *r, 0.0, TAU as f32, false)?; p.close_path(); }
        Svg2NodeKind::Ellipse { cx, cy, rx, ry } => { p.ellipse(*cx, *cy, *rx, *ry, 0.0, 0.0, TAU as f32, false)?; p.close_path(); }
        Svg2NodeKind::Line { x1, y1, x2, y2 } => { p.move_to(*x1, *y1); p.line_to(*x2, *y2); }
        Svg2NodeKind::Polyline { points } => {
            if let Some(&(x0, y0)) = points.first() {
                p.move_to(x0, y0);
                for &(x, y) in &points[1..] { p.line_to(x, y); }
            }
        }
        Svg2NodeKind::Polygon { points } => {
            if let Some(&(x0, y0)) = points.first() {
                p.move_to(x0, y0);
                for &(x, y) in &points[1..] { p.line_to(x, y); }
                p.close_path();
            }
        }
        Svg2NodeKind::Group { .. } | Svg2NodeKind::Use { .. } | Svg2NodeKind::Image { .. } => {}
    }
    Ok(p)
}

// ===========================================================================
// Unit Tests
// ===========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn approx_eq(a: f32, b: f32, eps: f32) -> bool { abs_f32(a - b) <= eps }

    #[test]
    fn test_round_rect_corner_radius_clamping_w3c() {
        let clamped = CornerRadii::uniform(60.0).clamped_for_rect(100.0, 40.0).unwrap();
        assert!(approx_eq(clamped.top_left.rx, 20.0, 1e-4));
        assert!(approx_eq(clamped.bottom_right.ry, 20.0, 1e-4));

        let asym = CornerRadii::from_circular(80.0, 40.0, 10.0, 10.0).clamped_for_rect(60.0, 100.0).unwrap();
        assert!(approx_eq(asym.top_left.rx, 40.0, 1e-4));
        assert!(approx_eq(asym.top_right.rx, 20.0, 1e-4));
        assert!(approx_eq(asym.bottom_right.rx, 5.0, 1e-4));
        assert_eq!(CornerRadii::uniform(-5.0).clamped_for_rect(100.0, 100.0), Err(CanvasError::InvalidRadius(-5.0)));

        let mut path = Path2D::new();
        path.round_rect(10.0, 20.0, 100.0, 40.0, CornerRadii::uniform(60.0)).unwrap();
        let bbox = path.bounding_box().unwrap();
        assert!(approx_eq(bbox.min_x, 10.0, 1e-3) && approx_eq(bbox.max_x, 110.0, 1e-3));
        assert!(approx_eq(bbox.min_y, 20.0, 1e-3) && approx_eq(bbox.max_y, 60.0, 1e-3));
        assert!(path.is_point_in_path(60.0, 40.0, FillRule::NonZero));
        assert!(!path.is_point_in_path(10.5, 20.5, FillRule::NonZero));
    }

    #[test]
    fn test_quadratic_and_cubic_bezier_flattening_and_tight_bbox() {
        let mut q = Path2D::new();
        q.move_to(0.0, 0.0);
        q.quadratic_curve_to(50.0, 100.0, 100.0, 0.0);
        let qbox = q.bounding_box().unwrap();
        assert!(approx_eq(qbox.min_x, 0.0, 1e-4) && approx_eq(qbox.max_x, 100.0, 1e-4));
        assert!(approx_eq(qbox.min_y, 0.0, 1e-4) && approx_eq(qbox.max_y, 50.0, 1e-4));
        let qflat = q.flatten(0.1);
        assert_eq!(qflat.len(), 1);
        assert!(qflat[0].len() > 8);
        assert_eq!(qflat[0].first().copied(), Some((0.0, 0.0)));
        assert_eq!(qflat[0].last().copied(), Some((100.0, 0.0)));

        let mut c = Path2D::new();
        c.move_to(0.0, 0.0);
        c.bezier_curve_to(0.0, 100.0, 100.0, 100.0, 100.0, 0.0);
        let cbox = c.bounding_box().unwrap();
        assert!(approx_eq(cbox.max_y, 75.0, 1e-4));
        assert!(c.flatten(0.1)[0].len() > 8);
    }

    #[test]
    fn test_is_point_in_path_nonzero_vs_evenodd_nested_squares() {
        let mut nested = Path2D::new();
        nested.rect(0.0, 0.0, 100.0, 100.0);
        nested.rect(25.0, 25.0, 50.0, 50.0);

        assert!(nested.is_point_in_path(10.0, 50.0, FillRule::NonZero));
        assert!(nested.is_point_in_path(10.0, 50.0, FillRule::EvenOdd));
        // Same-winding center: NonZero = inside, EvenOdd = hole!
        assert!(nested.is_point_in_path(50.0, 50.0, FillRule::NonZero));
        assert!(!nested.is_point_in_path(50.0, 50.0, FillRule::EvenOdd));
        assert!(!nested.is_point_in_path(120.0, 50.0, FillRule::NonZero));

        // Opposite-winding donut: hole under BOTH rules.
        let mut donut = Path2D::new();
        donut.arc(50.0, 50.0, 40.0, 0.0, TAU as f32, false).unwrap();
        donut.close_path();
        donut.arc(50.0, 50.0, 20.0, 0.0, -(TAU as f32), true).unwrap();
        donut.close_path();
        assert!(donut.is_point_in_path(80.0, 50.0, FillRule::NonZero));
        assert!(donut.is_point_in_path(80.0, 50.0, FillRule::EvenOdd));
        assert!(!donut.is_point_in_path(50.0, 50.0, FillRule::NonZero));
        assert!(!donut.is_point_in_path(50.0, 50.0, FillRule::EvenOdd));
    }

    #[test]
    fn test_path_add_path_with_transform_and_arc_to() {
        let mut unit_sq = Path2D::new();
        unit_sq.rect(0.0, 0.0, 10.0, 10.0);
        let mut combined = Path2D::new();
        combined.add_path(&unit_sq, Some(Transform2D::translate(50.0, 20.0).concat(&Transform2D::scale(2.0, 3.0))));
        let bbox = combined.bounding_box().unwrap();
        assert!(approx_eq(bbox.min_x, 50.0, 1e-4) && approx_eq(bbox.max_x, 70.0, 1e-4));
        assert!(approx_eq(bbox.min_y, 20.0, 1e-4) && approx_eq(bbox.max_y, 50.0, 1e-4));

        let mut corner = Path2D::new();
        corner.move_to(0.0, 0.0);
        corner.arc_to(100.0, 0.0, 100.0, 100.0, 20.0).unwrap();
        corner.line_to(100.0, 100.0);
        let cbox = corner.bounding_box().unwrap();
        assert!(approx_eq(cbox.max_x, 100.0, 1e-3) && approx_eq(cbox.max_y, 100.0, 1e-3));
    }

    #[test]
    fn test_linear_radial_conic_gradient_stop_interpolation() {
        let mut lin = LinearGradient::new(0.0, 0.0, 100.0, 0.0);
        lin.add_color_stop(0.0, Rgba::rgb(255, 0, 0)).unwrap();
        lin.add_color_stop(0.5, Rgba::rgb(0, 255, 0)).unwrap();
        lin.add_color_stop(1.0, Rgba::rgb(0, 0, 255)).unwrap();
        assert_eq!(lin.sample_gradient(-0.5), Rgba::rgb(255, 0, 0));
        assert_eq!(lin.sample_gradient(1.5), Rgba::rgb(0, 0, 255));
        assert_eq!(lin.sample_gradient(0.25), Rgba::rgb(128, 128, 0));
        assert_eq!(lin.sample_at(75.0, 0.0), Rgba::rgb(0, 128, 128));
        assert_eq!(lin.add_color_stop(1.2, Rgba::BLACK), Err(CanvasError::InvalidColorStopOffset(1.2)));

        let mut rad = RadialGradient::new(50.0, 50.0, 10.0, 50.0, 50.0, 50.0).unwrap();
        rad.add_color_stop(0.0, Rgba::new(255, 255, 255, 255)).unwrap();
        rad.add_color_stop(1.0, Rgba::new(0, 0, 0, 0)).unwrap();
        assert_eq!(rad.sample_at(80.0, 50.0), Rgba::new(128, 128, 128, 128));

        let mut conic = ConicGradient::new(0.0, 0.0, 0.0);
        conic.add_color_stop(0.0, Rgba::rgb(200, 0, 0)).unwrap();
        conic.add_color_stop(1.0, Rgba::rgb(0, 200, 0)).unwrap();
        assert_eq!(conic.sample_at(-10.0, 0.0), Rgba::rgb(100, 100, 0));
        assert_eq!(CanvasStyle::ConicGradient(conic).sample_gradient(0.5), Some(Rgba::rgb(100, 100, 0)));
    }

    #[test]
    fn test_canvas2d_composite_op_and_save_restore_state_stack() {
        let mut ctx = Canvas2dContext::new(800.0, 600.0);
        assert!(CompositeOp::SourceOver.is_porter_duff() && CompositeOp::SourceIn.is_porter_duff());
        assert!(CompositeOp::DestinationOut.is_porter_duff() && CompositeOp::Copy.is_porter_duff());
        assert!(CompositeOp::Multiply.is_blend_mode() && CompositeOp::Screen.is_blend_mode() && CompositeOp::Overlay.is_blend_mode());
        assert_eq!(CompositeOp::from_css_name("destination-out"), Some(CompositeOp::DestinationOut));
        assert_eq!(CompositeOp::from_css_name("overlay"), Some(CompositeOp::Overlay));

        ctx.save();
        ctx.translate(10.0, 20.0);
        ctx.set_global_alpha(0.5);
        ctx.set_composite_op(CompositeOp::Multiply);
        let mut clip_rect = Path2D::new();
        clip_rect.rect(0.0, 0.0, 50.0, 50.0);
        ctx.clip(&clip_rect, FillRule::NonZero);

        ctx.save();
        ctx.set_composite_op(CompositeOp::Screen);
        ctx.fill_path(&clip_rect, FillRule::NonZero);
        ctx.restore();
        assert_eq!(ctx.state().composite_op, CompositeOp::Multiply);
        assert_eq!(ctx.state().clip_depth, 1);

        ctx.restore();
        assert_eq!(ctx.state().composite_op, CompositeOp::SourceOver);
        assert_eq!(ctx.state().transform, Transform2D::identity());
        assert_eq!(ctx.state().clip_depth, 0);
        assert!(ctx.commands().contains(&Canvas2dCmd::PopClip));
    }

    #[test]
    fn test_image_bitmap_validation_and_zero_copy_sprite_blit() {
        assert!(ImageBitmap::new(1, 0, 64, PixelFormat::Rgba8Unorm).is_err());
        assert!(ImageBitmap::new(1, MAX_BITMAP_DIM + 1, 64, PixelFormat::Rgba8Unorm).is_err());

        let mut bmp = ImageBitmap::new(42, 256, 128, PixelFormat::Rgba8UnormPremul).unwrap();
        let mut ctx = Canvas2dContext::new(512.0, 512.0);
        let src = SpriteRect::new(32.0, 16.0, 64.0, 64.0);
        let dst = SpriteRect::new(100.0, 100.0, 128.0, 128.0);
        ctx.draw_image(&bmp, Some(src), dst).unwrap();
        assert!(matches!(
            ctx.commands()[0],
            Canvas2dCmd::DrawImageBitmap { blit: BlitDescriptor { bitmap_id: 42, .. }, .. }
        ));
        assert!(matches!(
            ctx.draw_image(&bmp, Some(SpriteRect::new(200.0, 0.0, 100.0, 64.0)), dst),
            Err(CanvasError::InvalidBlitRect { bitmap_id: 42, .. })
        ));
        bmp.close();
        assert_eq!(ctx.draw_image(&bmp, None, dst), Err(CanvasError::BitmapClosed(42)));
    }

    #[test]
    fn test_svg2_defs_use_resolution_and_viewbox_transform() {
        let mut doc = Svg2Document::new(200.0, 100.0);
        doc.view_box = Some(SvgViewBox::new(0.0, 0.0, 100.0, 50.0));
        doc.defs.add_node(
            "dot",
            Svg2Node::new(Svg2NodeKind::Circle { cx: 10.0, cy: 10.0, r: 5.0 })
                .with_style(SvgStyle { fill: Some(CanvasStyle::Solid(Rgba::rgb(255, 0, 128))), ..SvgStyle::default() }),
        );
        doc.root_nodes.push(Svg2Node::new(Svg2NodeKind::Use { href: "#dot".to_string(), x: 15.0, y: 5.0 }));
        doc.root_nodes.push(Svg2Node::new(Svg2NodeKind::Use { href: "#dot".to_string(), x: 40.0, y: 20.0 }));

        let cmds = doc.lower_to_commands().unwrap();
        let fills: Vec<_> = cmds.iter().filter(|c| matches!(c, Canvas2dCmd::FillPath { .. })).collect();
        assert_eq!(fills.len(), 2);
        if let Canvas2dCmd::FillPath { transform, .. } = fills[0] {
            assert!(approx_eq(transform.a, 2.0, 1e-4) && approx_eq(transform.d, 2.0, 1e-4));
            assert!(approx_eq(transform.e, 30.0, 1e-4) && approx_eq(transform.f, 10.0, 1e-4));
        }
    }

    #[test]
    fn test_svg2_use_cycle_detection_and_max_depth_refusal() {
        let mut cycle_doc = Svg2Document::new(100.0, 100.0);
        cycle_doc.defs.add_node("a", Svg2Node::new(Svg2NodeKind::Use { href: "#b".to_string(), x: 0.0, y: 0.0 }));
        cycle_doc.defs.add_node("b", Svg2Node::new(Svg2NodeKind::Use { href: "#a".to_string(), x: 0.0, y: 0.0 }));
        cycle_doc.root_nodes.push(Svg2Node::new(Svg2NodeKind::Use { href: "#a".to_string(), x: 0.0, y: 0.0 }));
        assert_eq!(cycle_doc.lower_to_commands(), Err(SvgLowerError::UseCycleDetected("a".to_string())));

        let mut deep_doc = Svg2Document::new(100.0, 100.0);
        for i in 0..=MAX_USE_DEPTH {
            deep_doc.defs.add_node(
                alloc::format!("n{}", i),
                Svg2Node::new(Svg2NodeKind::Use { href: alloc::format!("#n{}", i + 1), x: 1.0, y: 0.0 }),
            );
        }
        deep_doc.defs.add_node(
            alloc::format!("n{}", MAX_USE_DEPTH + 1),
            Svg2Node::new(Svg2NodeKind::Rect { x: 0.0, y: 0.0, width: 5.0, height: 5.0, rx: 0.0, ry: 0.0 }),
        );
        deep_doc.root_nodes.push(Svg2Node::new(Svg2NodeKind::Use { href: "#n0".to_string(), x: 0.0, y: 0.0 }));
        assert_eq!(
            deep_doc.lower_to_commands(),
            Err(SvgLowerError::MaxUseDepthExceeded { depth: MAX_USE_DEPTH + 1, max: MAX_USE_DEPTH })
        );
    }

    #[test]
    fn test_svg2_clip_path_and_filter_primitives_emission() {
        let mut doc = Svg2Document::new(400.0, 300.0);
        let mut clip_shape = Path2D::new();
        clip_shape.rect(10.0, 10.0, 180.0, 120.0);
        doc.defs.add_clip_path(SvgClipPathDef {
            id: "clip1".to_string(), shapes: vec![clip_shape],
            fill_rule: FillRule::EvenOdd, transform: Transform2D::identity(),
        });
        doc.defs.add_filter(SvgFilterDef {
            id: "fx1".to_string(),
            primitives: vec![
                SvgFilterPrimitive::FeGaussianBlur { std_dev_x: 4.0, std_dev_y: 4.0 },
                SvgFilterPrimitive::grayscale_color_matrix(),
                SvgFilterPrimitive::FeDropShadow {
                    dx: 3.0, dy: 5.0, std_dev_x: 2.0, std_dev_y: 2.0,
                    flood_color: Rgba::BLACK, flood_opacity: 0.4,
                },
            ],
            region: Some(BBox::new(0.0, 0.0, 220.0, 160.0)),
        });
        doc.root_nodes.push(
            Svg2Node::new(Svg2NodeKind::Rect { x: 20.0, y: 20.0, width: 100.0, height: 60.0, rx: 8.0, ry: 8.0 })
                .with_style(SvgStyle {
                    fill: Some(CanvasStyle::Solid(Rgba::rgb(30, 144, 255))),
                    stroke: Some(CanvasStyle::Solid(Rgba::WHITE)),
                    stroke_width: Some(2.0),
                    clip_path_ref: Some("url(#clip1)".to_string()),
                    filter_ref: Some("url(#fx1)".to_string()),
                    ..SvgStyle::default()
                }),
        );

        let cmds = doc.lower_to_commands().unwrap();
        assert_eq!(cmds.len(), 6);
        assert!(matches!(&cmds[0], Canvas2dCmd::PushFilter { filter_id, primitives, .. } if filter_id == "fx1" && primitives.len() == 3));
        assert!(matches!(cmds[1], Canvas2dCmd::PushClip { fill_rule: FillRule::EvenOdd, .. }));
        assert!(matches!(cmds[2], Canvas2dCmd::FillPath { .. }));
        assert!(matches!(cmds[3], Canvas2dCmd::StrokePath { .. }));
        assert_eq!(cmds[4], Canvas2dCmd::PopClip);
        assert_eq!(cmds[5], Canvas2dCmd::PopFilter);
    }

    #[test]
    fn test_svg2_group_style_inheritance_and_transform_composition() {
        let mut doc = Svg2Document::new(300.0, 200.0);
        let child = Svg2Node::new(Svg2NodeKind::Polygon { points: vec![(0.0, 0.0), (20.0, 0.0), (10.0, 20.0)] })
            .with_transform(Transform2D::translate(5.0, 10.0))
            .with_style(SvgStyle { opacity: Some(0.5), ..SvgStyle::default() });
        doc.root_nodes.push(
            Svg2Node::new(Svg2NodeKind::Group { children: vec![child] })
                .with_transform(Transform2D::scale(2.0, 2.0))
                .with_style(SvgStyle {
                    fill: Some(CanvasStyle::Solid(Rgba::rgb(10, 200, 80))),
                    opacity: Some(0.5), composite_op: Some(CompositeOp::Overlay), ..SvgStyle::default()
                }),
        );
        let cmds = doc.lower_to_commands().unwrap();
        assert_eq!(cmds.len(), 1);
        match &cmds[0] {
            Canvas2dCmd::FillPath { style, transform, global_alpha, composite_op, .. } => {
                assert_eq!(*style, CanvasStyle::Solid(Rgba::rgb(10, 200, 80)));
                assert!(approx_eq(*global_alpha, 0.25, 1e-5));
                assert_eq!(*composite_op, CompositeOp::Overlay);
                assert!(approx_eq(transform.e, 10.0, 1e-4) && approx_eq(transform.f, 20.0, 1e-4));
            }
            other => panic!("expected FillPath, got {:?}", other),
        }
    }

    #[test]
    fn test_gradient_spread_modes_repeat_and_reflect() {
        let mut g = LinearGradient::new(0.0, 0.0, 100.0, 0.0);
        g.add_color_stop(0.0, Rgba::rgb(0, 0, 0)).unwrap();
        g.add_color_stop(1.0, Rgba::rgb(200, 200, 200)).unwrap();
        g.spread = GradientSpread::Repeat;
        assert_eq!(g.sample_gradient(1.25), Rgba::rgb(50, 50, 50));
        g.spread = GradientSpread::Reflect;
        assert_eq!(g.sample_gradient(1.25), Rgba::rgb(150, 150, 150));
    }
}
