// SPDX-License-Identifier: GPL-3.0-only
//! Modern CSS & DOM primitives for Kaleidoscope (`#![no_std]` + `alloc`):
//! - Inherited CSS custom properties ([`VarScope`]) with `var(--x, fallback)` expansion and cycle detection.
//! - 2D/3D CSS [`Transform`] matrix composer (`translate`, `scale`, `rotate`, `skew`, `matrix`, `matrix3d`, `perspective`).
//! - `@keyframes` cubic-bezier / linear / steps interpolation evaluator ([`Keyframes::eval_keyframes`], [`eval_keyframes`]).
//! - Lightweight DOM [`IntersectionObserver`] and [`ResizeObserver`] for modern SPAs and lazy-loaded media.

use crate::dom::NodeId;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_2, PI, TAU};

// ---------------------------------------------------------------------------
// no_std f32 math helpers
// ---------------------------------------------------------------------------

#[inline]
fn f32_abs(x: f32) -> f32 {
    if x < 0.0 { -x } else { x }
}

#[inline]
fn f32_min(a: f32, b: f32) -> f32 {
    if a < b { a } else { b }
}

#[inline]
fn f32_max(a: f32, b: f32) -> f32 {
    if a > b { a } else { b }
}

#[inline]
fn f32_clamp(x: f32, lo: f32, hi: f32) -> f32 {
    f32_max(lo, f32_min(hi, x))
}

#[inline]
fn f32_floor(x: f32) -> f32 {
    let i = x as i64 as f32;
    if x < i { i - 1.0 } else { i }
}

/// Accurate `no_std` sine using range reduction to `[-PI/2, PI/2]` and 9th-order Taylor polynomial.
pub fn sin_f32(mut x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    // Reduce to [-PI, PI]
    let k = f32_floor((x + PI) / TAU);
    x -= k * TAU;
    // Reflect to [-PI/2, PI/2]
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.0 / 6.0
            + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362880.0)))))
}

/// Accurate `no_std` cosine.
#[inline]
pub fn cos_f32(x: f32) -> f32 {
    sin_f32(x + FRAC_PI_2)
}

/// Accurate `no_std` tangent.
#[inline]
pub fn tan_f32(x: f32) -> f32 {
    let c = cos_f32(x);
    if f32_abs(c) < 1e-7 { 0.0 } else { sin_f32(x) / c }
}

// ===========================================================================
// 1. Inherited CSS Custom Properties (`VarScope`) with Cycle Detection
// ===========================================================================

/// Maximum nested `var()` expansion depth before treating as invalid.
const MAX_VAR_DEPTH: usize = 64;

/// Fast inherited CSS custom property table (`--name: value`).
///
/// Child scopes share their parent via `Rc<VarScope>` (O(1) inheritance without copying
/// ancestor maps) while shadowing only locally overridden custom properties.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VarScope {
    vars: BTreeMap<String, String>,
    parent: Option<Rc<VarScope>>,
}

impl VarScope {
    /// Creates an empty root custom property scope.
    pub fn new() -> Self {
        Self { vars: BTreeMap::new(), parent: None }
    }

    /// Creates a child scope inheriting from a shared parent scope in O(1).
    pub fn with_parent(parent: Rc<VarScope>) -> Self {
        Self { vars: BTreeMap::new(), parent: Some(parent) }
    }

    /// Derives a child scope inheriting from `self`.
    pub fn derive_child(&self) -> Self {
        if self.vars.is_empty() {
            Self { vars: BTreeMap::new(), parent: self.parent.clone() }
        } else {
            Self { vars: BTreeMap::new(), parent: Some(Rc::new(self.clone())) }
        }
    }

    /// Sets a custom property on this scope. Names without a `--` prefix are ignored.
    pub fn set(&mut self, name: &str, value: &str) {
        let k = name.trim();
        if k.starts_with("--") {
            self.vars.insert(k.to_string(), value.trim().to_string());
        }
    }

    /// Looks up the raw (unexpanded) value of a custom property along the inheritance chain.
    pub fn get_raw(&self, name: &str) -> Option<&str> {
        if let Some(v) = self.vars.get(name) {
            return Some(v.as_str());
        }
        let mut cur = self.parent.as_deref();
        while let Some(scope) = cur {
            if let Some(v) = scope.vars.get(name) {
                return Some(v.as_str());
            }
            cur = scope.parent.as_deref();
        }
        None
    }

    /// Resolves a CSS value string containing zero or more `var(--name[, fallback])` calls.
    ///
    /// Returns `None` if any `var()` references an undefined or cyclic custom property
    /// without a valid fallback (guaranteed-invalid at computed-value time per CSS spec).
    pub fn resolve(&self, value: &str) -> Option<String> {
        let mut visiting = Vec::new();
        self.expand_str(value, &mut visiting, 0)
    }

    /// Resolves a custom property by name directly (equivalent to resolving `var(<name>)`).
    pub fn resolve_var(&self, name: &str) -> Option<String> {
        let mut visiting = Vec::new();
        self.resolve_ident(name.trim(), &mut visiting, 0)
    }

    fn resolve_ident(
        &self,
        name: &str,
        visiting: &mut Vec<String>,
        depth: usize,
    ) -> Option<String> {
        if depth >= MAX_VAR_DEPTH || !name.starts_with("--") {
            return None;
        }
        // Cycle check: if `name` is already on the active resolution stack, it is cyclic!
        if visiting.iter().any(|v| v == name) {
            return None;
        }
        let raw = self.get_raw(name)?;
        visiting.push(name.to_string());
        let resolved = self.expand_str(raw, visiting, depth + 1);
        visiting.pop();
        resolved
    }

    fn expand_str(
        &self,
        input: &str,
        visiting: &mut Vec<String>,
        depth: usize,
    ) -> Option<String> {
        if depth >= MAX_VAR_DEPTH {
            return None;
        }
        let bytes = input.as_bytes();
        let mut out = String::with_capacity(input.len());
        let mut i = 0;

        while i < bytes.len() {
            if starts_with_var_ci(&input[i..]) {
                let open_paren = i + 3;
                let close_paren = find_matching_paren(input, open_paren)?;
                let inner = &input[open_paren + 1..close_paren];
                let (name, fallback) = split_var_args(inner);
                let name = name.trim();
                if !name.starts_with("--") {
                    return None;
                }
                if let Some(val) = self.resolve_ident(name, visiting, depth + 1) {
                    out.push_str(&val);
                } else if let Some(fb) = fallback {
                    let expanded_fb = self.expand_str(fb.trim(), visiting, depth + 1)?;
                    out.push_str(&expanded_fb);
                } else {
                    return None;
                }
                i = close_paren + 1;
            } else {
                // Copy one UTF-8 character safely.
                let ch = input[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        Some(out)
    }
}

fn starts_with_var_ci(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 4
        && b[0].eq_ignore_ascii_case(&b'v')
        && b[1].eq_ignore_ascii_case(&b'a')
        && b[2].eq_ignore_ascii_case(&b'r')
        && b[3] == b'('
}

fn find_matching_paren(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = open_idx;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits `var(--name, fallback)` on the first top-level comma (respecting nested parens).
fn split_var_args(inner: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    for (idx, b) in inner.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return (&inner[..idx], Some(&inner[idx + 1..])),
            _ => {}
        }
    }
    (inner, None)
}

// ===========================================================================
// 2. 2D/3D CSS `Transform` Composer
// ===========================================================================

/// An individual CSS transform function.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TransformOp {
    Translate(f32, f32),
    Translate3d(f32, f32, f32),
    Scale(f32, f32),
    Scale3d(f32, f32, f32),
    /// 2D rotation around Z axis in radians.
    Rotate(f32),
    /// 3D rotation around X axis in radians.
    RotateX(f32),
    /// 3D rotation around Y axis in radians.
    RotateY(f32),
    /// 3D rotation around Z axis in radians.
    RotateZ(f32),
    /// 2D skew `(ax, ay)` in radians.
    Skew(f32, f32),
    /// 2D skewX in radians.
    SkewX(f32),
    /// 2D skewY in radians.
    SkewY(f32),
    /// 2D affine matrix `matrix(a, b, c, d, e, f)`.
    Matrix2d(f32, f32, f32, f32, f32, f32),
    /// 3D homogeneous column-major 4x4 matrix `matrix3d(m0..m15)`.
    Matrix3d([f32; 16]),
    /// Perspective projection distance `d` (`> 0`).
    Perspective(f32),
}

/// A composed 4x4 column-major homogeneous CSS transform matrix.
///
/// Column `c`, row `r` is stored at `m[c * 4 + r]`, matching CSS `matrix3d()` and OpenGL/WebGL.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub m: [f32; 16],
}

impl Default for Transform {
    fn default() -> Self {
        Self::identity()
    }
}

impl Transform {
    /// Identity 4x4 transform matrix.
    pub const fn identity() -> Self {
        Self {
            m: [
                1.0, 0.0, 0.0, 0.0, // col 0
                0.0, 1.0, 0.0, 0.0, // col 1
                0.0, 0.0, 1.0, 0.0, // col 2
                0.0, 0.0, 0.0, 1.0, // col 3
            ],
        }
    }

    /// Converts a single [`TransformOp`] into a 4x4 [`Transform`].
    pub fn from_op(op: TransformOp) -> Self {
        match op {
            TransformOp::Translate(tx, ty) => Self::from_op(TransformOp::Translate3d(tx, ty, 0.0)),
            TransformOp::Translate3d(tx, ty, tz) => Self {
                m: [
                    1.0, 0.0, 0.0, 0.0,
                    0.0, 1.0, 0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    tx,  ty,  tz,  1.0,
                ],
            },
            TransformOp::Scale(sx, sy) => Self::from_op(TransformOp::Scale3d(sx, sy, 1.0)),
            TransformOp::Scale3d(sx, sy, sz) => Self {
                m: [
                    sx,  0.0, 0.0, 0.0,
                    0.0, sy,  0.0, 0.0,
                    0.0, 0.0, sz,  0.0,
                    0.0, 0.0, 0.0, 1.0,
                ],
            },
            TransformOp::Rotate(rad) | TransformOp::RotateZ(rad) => {
                let c = cos_f32(rad);
                let s = sin_f32(rad);
                Self {
                    m: [
                        c,   s,   0.0, 0.0,
                        -s,  c,   0.0, 0.0,
                        0.0, 0.0, 1.0, 0.0,
                        0.0, 0.0, 0.0, 1.0,
                    ],
                }
            }
            TransformOp::RotateX(rad) => {
                let c = cos_f32(rad);
                let s = sin_f32(rad);
                Self {
                    m: [
                        1.0, 0.0, 0.0, 0.0,
                        0.0, c,   s,   0.0,
                        0.0, -s,  c,   0.0,
                        0.0, 0.0, 0.0, 1.0,
                    ],
                }
            }
            TransformOp::RotateY(rad) => {
                let c = cos_f32(rad);
                let s = sin_f32(rad);
                Self {
                    m: [
                        c,   0.0, -s,  0.0,
                        0.0, 1.0, 0.0, 0.0,
                        s,   0.0, c,   0.0,
                        0.0, 0.0, 0.0, 1.0,
                    ],
                }
            }
            TransformOp::Skew(ax, ay) => Self {
                m: [
                    1.0,         tan_f32(ay), 0.0, 0.0,
                    tan_f32(ax), 1.0,         0.0, 0.0,
                    0.0,         0.0,         1.0, 0.0,
                    0.0,         0.0,         0.0, 1.0,
                ],
            },
            TransformOp::SkewX(ax) => Self::from_op(TransformOp::Skew(ax, 0.0)),
            TransformOp::SkewY(ay) => Self::from_op(TransformOp::Skew(0.0, ay)),
            TransformOp::Matrix2d(a, b, c, d, e, f) => Self {
                m: [
                    a,   b,   0.0, 0.0,
                    c,   d,   0.0, 0.0,
                    0.0, 0.0, 1.0, 0.0,
                    e,   f,   0.0, 1.0,
                ],
            },
            TransformOp::Matrix3d(m) => Self { m },
            TransformOp::Perspective(d) => {
                let inv = if d > 0.0 { -1.0 / d } else { 0.0 };
                Self {
                    m: [
                        1.0, 0.0, 0.0, 0.0,
                        0.0, 1.0, 0.0, 0.0,
                        0.0, 0.0, 1.0, inv,
                        0.0, 0.0, 0.0, 1.0,
                    ],
                }
            }
        }
    }

    /// Matrix multiplication `self * rhs` (column-major).
    pub fn mul(&self, rhs: &Self) -> Self {
        let mut out = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += self.m[k * 4 + row] * rhs.m[col * 4 + k];
                }
                out[col * 4 + row] = sum;
            }
        }
        Self { m: out }
    }

    /// Composes a slice of [`TransformOp`] left-to-right per the CSS Transforms spec:
    /// `M = M_0 * M_1 * ... * M_{n-1}`.
    pub fn compose(ops: &[TransformOp]) -> Self {
        let mut acc = Self::identity();
        for &op in ops {
            acc = acc.mul(&Self::from_op(op));
        }
        acc
    }

    /// Transforms a 2D point `(x, y)` (with `z = 0, w = 1`) and performs perspective divide if needed.
    pub fn transform_point_2d(&self, x: f32, y: f32) -> (f32, f32) {
        let (rx, ry, _) = self.transform_point_3d(x, y, 0.0);
        (rx, ry)
    }

    /// Transforms a 3D point `(x, y, z)` (with `w = 1`) and applies homogeneous perspective divide.
    pub fn transform_point_3d(&self, x: f32, y: f32, z: f32) -> (f32, f32, f32) {
        let rx = self.m[0] * x + self.m[4] * y + self.m[8] * z + self.m[12];
        let ry = self.m[1] * x + self.m[5] * y + self.m[9] * z + self.m[13];
        let rz = self.m[2] * x + self.m[6] * y + self.m[10] * z + self.m[14];
        let rw = self.m[3] * x + self.m[7] * y + self.m[11] * z + self.m[15];
        if f32_abs(rw) > 1e-7 && f32_abs(rw - 1.0) > 1e-7 {
            (rx / rw, ry / rw, rz / rw)
        } else {
            (rx, ry, rz)
        }
    }

    /// Returns true if this matrix represents a purely 2D affine transform.
    pub fn is_2d(&self) -> bool {
        const EPS: f32 = 1e-6;
        f32_abs(self.m[2]) < EPS
            && f32_abs(self.m[3]) < EPS
            && f32_abs(self.m[6]) < EPS
            && f32_abs(self.m[7]) < EPS
            && f32_abs(self.m[8]) < EPS
            && f32_abs(self.m[9]) < EPS
            && f32_abs(self.m[10] - 1.0) < EPS
            && f32_abs(self.m[11]) < EPS
            && f32_abs(self.m[14]) < EPS
            && f32_abs(self.m[15] - 1.0) < EPS
    }

    /// Parses a CSS `transform` property value (e.g. `"translate(10px, 20px) rotate(90deg) scale(2)"`).
    pub fn parse(css: &str) -> Option<Self> {
        let trimmed = css.trim();
        if trimmed.eq_ignore_ascii_case("none") || trimmed.is_empty() {
            return Some(Self::identity());
        }
        let mut ops = Vec::new();
        let bytes = trimmed.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let name_start = i;
            while i < bytes.len() && bytes[i] != b'(' && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let name = &trimmed[name_start..i];
            if i >= bytes.len() || bytes[i] != b'(' {
                return None;
            }
            let close = find_matching_paren(trimmed, i)?;
            let args_str = &trimmed[i + 1..close];
            let op = parse_transform_op(name, args_str)?;
            ops.push(op);
            i = close + 1;
        }
        Some(Self::compose(&ops))
    }
}

fn parse_angle_rad(s: &str) -> Option<f32> {
    let t = s.trim();
    if let Some(n) = strip_suffix_ci(t, "deg") {
        return n.trim().parse::<f32>().ok().map(|d| d * (PI / 180.0));
    }
    if let Some(n) = strip_suffix_ci(t, "rad") {
        return n.trim().parse::<f32>().ok();
    }
    if let Some(n) = strip_suffix_ci(t, "turn") {
        return n.trim().parse::<f32>().ok().map(|v| v * TAU);
    }
    if let Some(n) = strip_suffix_ci(t, "grad") {
        return n.trim().parse::<f32>().ok().map(|g| g * (PI / 200.0));
    }
    t.parse::<f32>().ok().filter(|&v| v == 0.0)
}

fn parse_length_px(s: &str) -> Option<f32> {
    let t = s.trim();
    if let Some(n) = strip_suffix_ci(t, "px") {
        return n.trim().parse::<f32>().ok();
    }
    t.parse::<f32>().ok()
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let idx = s.len() - suffix.len();
    if s[idx..].eq_ignore_ascii_case(suffix) { Some(&s[..idx]) } else { None }
}

fn parse_transform_op(name: &str, args_str: &str) -> Option<TransformOp> {
    let args: Vec<&str> = args_str.split(',').map(|a| a.trim()).filter(|a| !a.is_empty()).collect();
    if name.eq_ignore_ascii_case("translate") {
        let x = parse_length_px(*args.first()?)?;
        let y = args.get(1).and_then(|s| parse_length_px(s)).unwrap_or(0.0);
        Some(TransformOp::Translate(x, y))
    } else if name.eq_ignore_ascii_case("translateX") {
        Some(TransformOp::Translate(parse_length_px(*args.first()?)?, 0.0))
    } else if name.eq_ignore_ascii_case("translateY") {
        Some(TransformOp::Translate(0.0, parse_length_px(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("translate3d") && args.len() == 3 {
        Some(TransformOp::Translate3d(
            parse_length_px(args[0])?,
            parse_length_px(args[1])?,
            parse_length_px(args[2])?,
        ))
    } else if name.eq_ignore_ascii_case("scale") {
        let sx = args.first()?.parse::<f32>().ok()?;
        let sy = args.get(1).and_then(|s| s.parse::<f32>().ok()).unwrap_or(sx);
        Some(TransformOp::Scale(sx, sy))
    } else if name.eq_ignore_ascii_case("scaleX") {
        Some(TransformOp::Scale(args.first()?.parse::<f32>().ok()?, 1.0))
    } else if name.eq_ignore_ascii_case("scaleY") {
        Some(TransformOp::Scale(1.0, args.first()?.parse::<f32>().ok()?))
    } else if name.eq_ignore_ascii_case("scale3d") && args.len() == 3 {
        Some(TransformOp::Scale3d(
            args[0].parse().ok()?,
            args[1].parse().ok()?,
            args[2].parse().ok()?,
        ))
    } else if name.eq_ignore_ascii_case("rotate") || name.eq_ignore_ascii_case("rotateZ") {
        Some(TransformOp::Rotate(parse_angle_rad(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("rotateX") {
        Some(TransformOp::RotateX(parse_angle_rad(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("rotateY") {
        Some(TransformOp::RotateY(parse_angle_rad(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("skew") {
        let ax = parse_angle_rad(*args.first()?)?;
        let ay = args.get(1).and_then(|s| parse_angle_rad(s)).unwrap_or(0.0);
        Some(TransformOp::Skew(ax, ay))
    } else if name.eq_ignore_ascii_case("skewX") {
        Some(TransformOp::SkewX(parse_angle_rad(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("skewY") {
        Some(TransformOp::SkewY(parse_angle_rad(*args.first()?)?))
    } else if name.eq_ignore_ascii_case("matrix") && args.len() == 6 {
        Some(TransformOp::Matrix2d(
            args[0].parse().ok()?,
            args[1].parse().ok()?,
            args[2].parse().ok()?,
            args[3].parse().ok()?,
            args[4].parse().ok()?,
            args[5].parse().ok()?,
        ))
    } else if name.eq_ignore_ascii_case("matrix3d") && args.len() == 16 {
        let mut m = [0.0f32; 16];
        for (dst, src) in m.iter_mut().zip(args.iter()) {
            *dst = src.parse().ok()?;
        }
        Some(TransformOp::Matrix3d(m))
    } else if name.eq_ignore_ascii_case("perspective") {
        Some(TransformOp::Perspective(parse_length_px(*args.first()?)?))
    } else {
        None
    }
}

// ===========================================================================
// 3. `@keyframes` Cubic-Bezier / Linear Interpolation Evaluator
// ===========================================================================

/// Step jump mode for `steps(n, ...)` timing functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepPosition {
    JumpStart,
    JumpEnd,
}

/// CSS animation easing function.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TimingFunction {
    #[default]
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// `cubic-bezier(x1, y1, x2, y2)` with `x1, x2 in [0, 1]`.
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, StepPosition),
}

impl TimingFunction {
    /// Evaluates the easing curve at normalized progress `t in [0.0, 1.0]`.
    pub fn sample(self, t: f32) -> f32 {
        let t = f32_clamp(t, 0.0, 1.0);
        match self {
            TimingFunction::Linear => t,
            TimingFunction::Ease => eval_cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            TimingFunction::EaseIn => eval_cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            TimingFunction::EaseOut => eval_cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            TimingFunction::EaseInOut => eval_cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            TimingFunction::CubicBezier(x1, y1, x2, y2) => eval_cubic_bezier(x1, y1, x2, y2, t),
            TimingFunction::Steps(n, pos) => {
                if n == 0 {
                    return t;
                }
                let nf = n as f32;
                let step = match pos {
                    StepPosition::JumpStart => f32_floor(t * nf) + 1.0,
                    StepPosition::JumpEnd => f32_floor(t * nf),
                };
                f32_clamp(step / nf, 0.0, 1.0)
            }
        }
    }
}

/// Evaluates a CSS `cubic-bezier(x1, y1, x2, y2)` curve at input time `t in [0, 1]`.
///
/// Uses Newton-Raphson iterations with bisection fallback to solve $B_x(u) = t$, then
/// returns $B_y(u)$.
pub fn eval_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let sample_x = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * x1 + 3.0 * inv * u * u * x2 + u * u * u
    };
    let sample_dx = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * x1 + 6.0 * inv * u * (x2 - x1) + 3.0 * u * u * (1.0 - x2)
    };
    let sample_y = |u: f32| -> f32 {
        let inv = 1.0 - u;
        3.0 * inv * inv * u * y1 + 3.0 * inv * u * u * y2 + u * u * u
    };

    // Newton-Raphson initial solve
    let mut u = t;
    for _ in 0..8 {
        let err = sample_x(u) - t;
        if f32_abs(err) < 1e-6 {
            return sample_y(u);
        }
        let d = sample_dx(u);
        if f32_abs(d) < 1e-6 {
            break;
        }
        u = f32_clamp(u - err / d, 0.0, 1.0);
    }

    // Bisection fallback for steep/flat regions
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    u = t;
    for _ in 0..24 {
        let x = sample_x(u);
        if f32_abs(x - t) < 1e-6 {
            break;
        }
        if x < t {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    sample_y(u)
}

/// Interpolatable property value at a `@keyframes` stop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyframeValue {
    /// Scalar float (e.g. `opacity`, `scale`, `rotate`, pixel length).
    Number(f32),
    /// 2D vector (e.g. `translate(x, y)`).
    Pair(f32, f32),
    /// RGBA color `(r, g, b, a)`.
    Color(u8, u8, u8, u8),
    /// 4x4 transform matrix (component-wise linear interpolation).
    Matrix(Transform),
}

impl KeyframeValue {
    /// Linearly interpolates between `self` and `other` by factor `p`.
    pub fn lerp(self, other: Self, p: f32) -> Self {
        match (self, other) {
            (KeyframeValue::Number(a), KeyframeValue::Number(b)) => {
                KeyframeValue::Number(a + (b - a) * p)
            }
            (KeyframeValue::Pair(ax, ay), KeyframeValue::Pair(bx, by)) => {
                KeyframeValue::Pair(ax + (bx - ax) * p, ay + (by - ay) * p)
            }
            (KeyframeValue::Color(r0, g0, b0, a0), KeyframeValue::Color(r1, g1, b1, a1)) => {
                let mix = |u: u8, v: u8| -> u8 {
                    let val = (u as f32) + ((v as f32) - (u as f32)) * p;
                    f32_clamp(val + 0.5, 0.0, 255.0) as u8
                };
                KeyframeValue::Color(mix(r0, r1), mix(g0, g1), mix(b0, b1), mix(a0, a1))
            }
            (KeyframeValue::Matrix(a), KeyframeValue::Matrix(b)) => {
                let mut m = [0.0f32; 16];
                for i in 0..16 {
                    m[i] = a.m[i] + (b.m[i] - a.m[i]) * p;
                }
                KeyframeValue::Matrix(Transform { m })
            }
            // Mismatched variants fall back to step switch at p >= 0.5.
            (a, b) => {
                if p < 0.5 { a } else { b }
            }
        }
    }
}

/// A single stop inside a `@keyframes` track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyframeStop {
    /// Normalized offset in `[0.0, 1.0]` (`0%` = `0.0`, `100%` = `1.0`).
    pub offset: f32,
    /// Property value at this stop.
    pub value: KeyframeValue,
    /// Optional per-segment easing function applied from this stop to the next stop.
    pub timing: Option<TimingFunction>,
}

/// A named `@keyframes` animation track.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframes {
    pub name: String,
    pub stops: Vec<KeyframeStop>,
    pub default_timing: TimingFunction,
}

impl Keyframes {
    /// Creates a new `@keyframes` track, sorting stops by `offset`.
    pub fn new(name: &str, mut stops: Vec<KeyframeStop>, default_timing: TimingFunction) -> Self {
        stops.sort_by(|a, b| a.offset.partial_cmp(&b.offset).unwrap_or(core::cmp::Ordering::Equal));
        Self { name: name.to_string(), stops, default_timing }
    }

    /// Evaluates the keyframes at normalized time `t in [0.0, 1.0]`.
    pub fn eval_keyframes(&self, t: f32) -> Option<KeyframeValue> {
        eval_keyframes(self, t)
    }
}

/// Evaluates a [`Keyframes`] track at normalized progress `t` (clamped to `[0.0, 1.0]`).
pub fn eval_keyframes(keyframes: &Keyframes, t: f32) -> Option<KeyframeValue> {
    if keyframes.stops.is_empty() {
        return None;
    }
    let t = f32_clamp(t, 0.0, 1.0);
    if keyframes.stops.len() == 1 || t <= keyframes.stops[0].offset {
        return Some(keyframes.stops[0].value);
    }
    let last = keyframes.stops.last()?;
    if t >= last.offset {
        return Some(last.value);
    }
    for win in keyframes.stops.windows(2) {
        let a = win[0];
        let b = win[1];
        if t >= a.offset && t <= b.offset {
            let span = b.offset - a.offset;
            let local_t = if span <= 1e-7 { 1.0 } else { (t - a.offset) / span };
            let timing = a.timing.unwrap_or(keyframes.default_timing);
            let eased = timing.sample(local_t);
            return Some(a.value.lerp(b.value, eased));
        }
    }
    Some(last.value)
}

// ===========================================================================
// 4. DOM `IntersectionObserver` & `ResizeObserver`
// ===========================================================================

/// Axis-aligned rectangle in CSS pixels (`DOMRect`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DomRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl DomRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    #[inline]
    pub fn right(&self) -> f32 {
        self.x + f32_max(self.width, 0.0)
    }

    #[inline]
    pub fn bottom(&self) -> f32 {
        self.y + f32_max(self.height, 0.0)
    }

    #[inline]
    pub fn area(&self) -> f32 {
        f32_max(self.width, 0.0) * f32_max(self.height, 0.0)
    }

    /// Expands (or shrinks if negative) the rect by `[top, right, bottom, left]` margins.
    pub fn expand(&self, margin: [f32; 4]) -> Self {
        let [top, right, bottom, left] = margin;
        Self {
            x: self.x - left,
            y: self.y - top,
            width: f32_max(self.width + left + right, 0.0),
            height: f32_max(self.height + top + bottom, 0.0),
        }
    }

    /// Computes the intersection rectangle with `other`, returning `None` if disjoint.
    ///
    /// Note: per the W3C IntersectionObserver spec, edge-touching rects (`x1 == x2` or
    /// `y1 == y2`) are considered intersecting with a zero-area intersection rect.
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = f32_max(self.x, other.x);
        let y0 = f32_max(self.y, other.y);
        let x1 = f32_min(self.right(), other.right());
        let y1 = f32_min(self.bottom(), other.bottom());
        if x1 >= x0 && y1 >= y0 {
            Some(Self::new(x0, y0, x1 - x0, y1 - y0))
        } else {
            None
        }
    }
}

/// Entry emitted by [`IntersectionObserver`] when an observed element crosses a threshold.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntersectionEntry {
    pub target: NodeId,
    pub bounding_client_rect: DomRect,
    pub root_bounds: DomRect,
    pub intersection_rect: DomRect,
    pub intersection_ratio: f32,
    pub is_intersecting: bool,
    pub time_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PrevIntersection {
    is_intersecting: bool,
    /// Index of the threshold bucket (0..=thresholds.len()).
    bucket: usize,
}

/// Lightweight W3C `IntersectionObserver` for viewport visibility & lazy-loading triggers.
#[derive(Clone, Debug)]
pub struct IntersectionObserver {
    root_rect: DomRect,
    root_margin: [f32; 4],
    thresholds: Vec<f32>,
    observed: BTreeMap<NodeId, Option<PrevIntersection>>,
}

impl IntersectionObserver {
    /// Creates an observer for `root_rect` with `thresholds` in `[0.0, 1.0]` (defaults to `[0.0]`).
    pub fn new(root_rect: DomRect, mut thresholds: Vec<f32>) -> Self {
        if thresholds.is_empty() {
            thresholds.push(0.0);
        } else {
            for t in &mut thresholds {
                *t = f32_clamp(*t, 0.0, 1.0);
            }
            thresholds
                .sort_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
            thresholds.dedup();
        }
        Self {
            root_rect,
            root_margin: [0.0; 4],
            thresholds,
            observed: BTreeMap::new(),
        }
    }

    /// Sets `[top, right, bottom, left]` root margin in CSS pixels (e.g. preload margin for lazy images).
    pub fn with_root_margin(mut self, top: f32, right: f32, bottom: f32, left: f32) -> Self {
        self.root_margin = [top, right, bottom, left];
        self
    }

    /// Updates the viewport / root rectangle (e.g. after scroll or resize).
    pub fn set_root_rect(&mut self, root_rect: DomRect) {
        self.root_rect = root_rect;
    }

    /// Begins observing `target`.
    pub fn observe(&mut self, target: NodeId) {
        self.observed.entry(target).or_insert(None);
    }

    /// Stops observing `target`.
    pub fn unobserve(&mut self, target: NodeId) {
        self.observed.remove(&target);
    }

    /// Stops observing all targets.
    pub fn disconnect(&mut self) {
        self.observed.clear();
    }

    /// Evaluates all observed targets against the current layout rects, returning entries
    /// for initial observations and any threshold crossings (upward or downward).
    pub fn evaluate<F>(&mut self, lookup_rect: F, time_ms: u64) -> Vec<IntersectionEntry>
    where
        F: Fn(NodeId) -> Option<DomRect>,
    {
        let root_bounds = self.root_rect.expand(self.root_margin);
        let mut entries = Vec::new();

        for (&target, prev_slot) in self.observed.iter_mut() {
            let Some(target_rect) = lookup_rect(target) else {
                continue;
            };
            let (is_intersecting, intersection_rect, ratio) =
                match target_rect.intersect(&root_bounds) {
                    Some(ir) => {
                        let target_area = target_rect.area();
                        let ratio = if target_area > 0.0 {
                            f32_clamp(ir.area() / target_area, 0.0, 1.0)
                        } else {
                            // Zero-area target inside root has ratio 1.0 per spec.
                            1.0
                        };
                        (true, ir, ratio)
                    }
                    None => (false, DomRect::default(), 0.0),
                };

            let bucket = threshold_bucket(&self.thresholds, is_intersecting, ratio);
            let cur = PrevIntersection { is_intersecting, bucket };
            let should_emit = match *prev_slot {
                None => true,
                Some(prev) => prev != cur,
            };
            if should_emit {
                *prev_slot = Some(cur);
                entries.push(IntersectionEntry {
                    target,
                    bounding_client_rect: target_rect,
                    root_bounds,
                    intersection_rect,
                    intersection_ratio: ratio,
                    is_intersecting,
                    time_ms,
                });
            }
        }
        entries
    }

    /// Convenience helper accepting a slice of `(NodeId, DomRect)` pairs.
    pub fn update_rects(&mut self, rects: &[(NodeId, DomRect)], time_ms: u64) -> Vec<IntersectionEntry> {
        self.evaluate(
            |id| rects.iter().find(|&&(n, _)| n == id).map(|&(_, r)| r),
            time_ms,
        )
    }
}

/// Computes the threshold bucket for `(is_intersecting, ratio)`.
fn threshold_bucket(thresholds: &[f32], is_intersecting: bool, ratio: f32) -> usize {
    if !is_intersecting {
        return 0;
    }
    let mut bucket = 0usize;
    for &t in thresholds {
        if t == 0.0 {
            // Threshold 0.0 is crossed as soon as the target is intersecting.
            bucket += 1;
        } else if ratio >= t - 1e-6 {
            bucket += 1;
        }
    }
    bucket
}

/// Content & border box dimensions tracked by [`ResizeObserver`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ResizeBox {
    pub content_width: f32,
    pub content_height: f32,
    pub border_width: f32,
    pub border_height: f32,
}

impl ResizeBox {
    /// Creates a `ResizeBox` where content and border dimensions match.
    pub const fn content_only(width: f32, height: f32) -> Self {
        Self {
            content_width: width,
            content_height: height,
            border_width: width,
            border_height: height,
        }
    }

    fn differs(&self, other: &Self) -> bool {
        const EPS: f32 = 1e-4;
        f32_abs(self.content_width - other.content_width) > EPS
            || f32_abs(self.content_height - other.content_height) > EPS
            || f32_abs(self.border_width - other.border_width) > EPS
            || f32_abs(self.border_height - other.border_height) > EPS
    }
}

/// Entry emitted by [`ResizeObserver`] when an observed element's box size changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResizeObserverEntry {
    pub target: NodeId,
    pub content_rect: DomRect,
    pub border_box: (f32, f32),
}

/// Lightweight W3C `ResizeObserver` change detector for responsive SPA components.
#[derive(Clone, Debug, Default)]
pub struct ResizeObserver {
    observed: BTreeMap<NodeId, Option<ResizeBox>>,
}

impl ResizeObserver {
    pub fn new() -> Self {
        Self { observed: BTreeMap::new() }
    }

    /// Begins observing `target`.
    pub fn observe(&mut self, target: NodeId) {
        self.observed.entry(target).or_insert(None);
    }

    /// Stops observing `target`.
    pub fn unobserve(&mut self, target: NodeId) {
        self.observed.remove(&target);
    }

    /// Stops observing all targets.
    pub fn disconnect(&mut self) {
        self.observed.clear();
    }

    /// Evaluates observed targets against current box dimensions, emitting entries on initial
    /// observation and whenever content or border box dimensions change.
    pub fn evaluate<F>(&mut self, lookup_box: F) -> Vec<ResizeObserverEntry>
    where
        F: Fn(NodeId) -> Option<ResizeBox>,
    {
        let mut entries = Vec::new();
        for (&target, last_slot) in self.observed.iter_mut() {
            let Some(cur) = lookup_box(target) else {
                continue;
            };
            let changed = match *last_slot {
                None => true,
                Some(prev) => prev.differs(&cur),
            };
            if changed {
                *last_slot = Some(cur);
                entries.push(ResizeObserverEntry {
                    target,
                    content_rect: DomRect::new(0.0, 0.0, cur.content_width, cur.content_height),
                    border_box: (cur.border_width, cur.border_height),
                });
            }
        }
        entries
    }

    /// Convenience helper accepting a slice of `(NodeId, ResizeBox)` pairs.
    pub fn update_boxes(&mut self, boxes: &[(NodeId, ResizeBox)]) -> Vec<ResizeObserverEntry> {
        self.evaluate(|id| boxes.iter().find(|&&(n, _)| n == id).map(|&(_, b)| b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn approx(a: f32, b: f32) -> bool {
        f32_abs(a - b) < 1e-3
    }

    // --- VarScope tests ---

    #[test]
    fn var_scope_inheritance_fallback_and_nested_parens() {
        let mut root = VarScope::new();
        root.set("--brand", "#3366ff");
        root.set("--pad", "12px");

        let mut child = root.derive_child();
        child.set("--accent", "var(--brand)");
        child.set("--pad", "24px"); // shadow parent

        assert_eq!(child.resolve("var(--accent)").as_deref(), Some("#3366ff"));
        assert_eq!(
            child.resolve("padding: var(--pad) var(--missing, rgba(0, 0, 0, 0.5))").as_deref(),
            Some("padding: 24px rgba(0, 0, 0, 0.5)")
        );
        // Nested fallback chain
        assert_eq!(
            child.resolve("var(--nope, var(--also-nope, var(--brand)))").as_deref(),
            Some("#3366ff")
        );
        // Undefined without fallback -> None (invalid)
        assert_eq!(child.resolve("var(--undefined)"), None);
    }

    #[test]
    fn var_scope_detects_cycles_and_uses_fallback() {
        let mut scope = VarScope::new();
        scope.set("--a", "var(--b)");
        scope.set("--b", "var(--a)");
        scope.set("--self", "var(--self)");
        scope.set("--x", "var(--y)");
        scope.set("--y", "var(--z)");
        scope.set("--z", "var(--x)");

        // Mutual cycle -> invalid (None) without fallback, fallback when provided!
        assert_eq!(scope.resolve("var(--a)"), None);
        assert_eq!(scope.resolve("var(--a, 16px)").as_deref(), Some("16px"));
        // Self-cycle
        assert_eq!(scope.resolve("var(--self)"), None);
        assert_eq!(scope.resolve("var(--self, auto)").as_deref(), Some("auto"));
        // 3-way cycle
        assert_eq!(scope.resolve("var(--x)"), None);
        assert_eq!(scope.resolve("var(--x, red)").as_deref(), Some("red"));
    }

    // --- Transform tests ---

    #[test]
    fn transform_2d_composition_and_parse() {
        // translate(10, 20) * rotate(90deg) * scale(2, 3) applied to (1, 0):
        // 1. scale(2, 3) -> (2, 0)
        // 2. rotate(90deg) -> (0, 2)
        // 3. translate(10, 20) -> (10, 22)
        let t = Transform::compose(&[
            TransformOp::Translate(10.0, 20.0),
            TransformOp::Rotate(FRAC_PI_2),
            TransformOp::Scale(2.0, 3.0),
        ]);
        assert!(t.is_2d());
        let (x, y) = t.transform_point_2d(1.0, 0.0);
        assert!(approx(x, 10.0) && approx(y, 22.0), "got ({x}, {y})");

        let parsed = Transform::parse("translate(10px, 20px) rotate(90deg) scale(2, 3)").unwrap();
        let (px, py) = parsed.transform_point_2d(1.0, 0.0);
        assert!(approx(px, 10.0) && approx(py, 22.0), "parsed got ({px}, {py})");
    }

    #[test]
    fn transform_skew_matrix_and_3d_perspective() {
        // SkewX(45deg) maps (0, 10) -> (10, 10)
        let skew = Transform::parse("skewX(45deg)").unwrap();
        let (sx, sy) = skew.transform_point_2d(0.0, 10.0);
        assert!(approx(sx, 10.0) && approx(sy, 10.0));

        // 2D matrix(2, 0, 0, 2, 5, 7) maps (3, 4) -> (11, 15)
        let mat = Transform::parse("matrix(2, 0, 0, 2, 5, 7)").unwrap();
        let (mx, my) = mat.transform_point_2d(3.0, 4.0);
        assert!(approx(mx, 11.0) && approx(my, 15.0));

        // 3D perspective(100px) with translate3d(0, 0, -100px): w = 1 - (-100)/100 = 2.0 -> scales x,y by 0.5
        let p3d = Transform::compose(&[
            TransformOp::Perspective(100.0),
            TransformOp::Translate3d(0.0, 0.0, -100.0),
        ]);
        assert!(!p3d.is_2d());
        let (px, py, _) = p3d.transform_point_3d(40.0, 20.0, 0.0);
        assert!(approx(px, 20.0) && approx(py, 10.0), "got ({px}, {py})");
    }

    // --- Keyframes tests ---

    #[test]
    fn keyframes_linear_and_cubic_bezier_evaluation() {
        let kf = Keyframes::new(
            "fadeSlide",
            vec![
                KeyframeStop { offset: 0.0, value: KeyframeValue::Number(0.0), timing: None },
                KeyframeStop {
                    offset: 0.5,
                    value: KeyframeValue::Number(100.0),
                    timing: Some(TimingFunction::CubicBezier(0.0, 0.0, 1.0, 1.0)),
                },
                KeyframeStop { offset: 1.0, value: KeyframeValue::Number(200.0), timing: None },
            ],
            TimingFunction::Linear,
        );

        assert_eq!(eval_keyframes(&kf, 0.0), Some(KeyframeValue::Number(0.0)));
        if let Some(KeyframeValue::Number(v)) = eval_keyframes(&kf, 0.25) {
            assert!(approx(v, 50.0));
        } else {
            panic!("expected Number");
        }
        if let Some(KeyframeValue::Number(v)) = kf.eval_keyframes(0.75) {
            assert!(approx(v, 150.0));
        } else {
            panic!("expected Number");
        }

        // Ease-in (0.42, 0, 1, 1) at t=0.5 should be < 0.5 (slow start)
        let ease_in_mid = TimingFunction::EaseIn.sample(0.5);
        assert!(ease_in_mid > 0.2 && ease_in_mid < 0.4, "ease_in(0.5) = {ease_in_mid}");

        // Ease-out (0, 0, 0.58, 1) at t=0.5 should be > 0.5 (fast start)
        let ease_out_mid = TimingFunction::EaseOut.sample(0.5);
        assert!(ease_out_mid > 0.6 && ease_out_mid < 0.8, "ease_out(0.5) = {ease_out_mid}");

        // Color interpolation
        let color_kf = Keyframes::new(
            "tint",
            vec![
                KeyframeStop { offset: 0.0, value: KeyframeValue::Color(0, 100, 200, 255), timing: None },
                KeyframeStop { offset: 1.0, value: KeyframeValue::Color(100, 200, 0, 55), timing: None },
            ],
            TimingFunction::Linear,
        );
        assert_eq!(eval_keyframes(&color_kf, 0.5), Some(KeyframeValue::Color(50, 150, 100, 155)));
    }

    // --- IntersectionObserver & ResizeObserver tests ---

    #[test]
    fn intersection_observer_tracks_overlap_ratio_and_threshold_crossings() {
        let viewport = DomRect::new(0.0, 0.0, 800.0, 600.0);
        let mut obs = IntersectionObserver::new(viewport, vec![0.0, 0.5, 1.0]);
        obs.observe(42);

        // 1. Initially offscreen below viewport (y = 700, height = 100)
        let e1 = obs.update_rects(&[(42, DomRect::new(0.0, 700.0, 100.0, 100.0))], 10);
        assert_eq!(e1.len(), 1);
        assert!(!e1[0].is_intersecting);
        assert!(approx(e1[0].intersection_ratio, 0.0));

        // 2. Still offscreen -> no duplicate event!
        let e2 = obs.update_rects(&[(42, DomRect::new(0.0, 650.0, 100.0, 100.0))], 20);
        assert!(e2.is_empty());

        // 3. Scroll up: 25% visible (y = 575, height = 100 -> 25px inside 600px viewport) -> crosses 0.0!
        let e3 = obs.update_rects(&[(42, DomRect::new(0.0, 575.0, 100.0, 100.0))], 30);
        assert_eq!(e3.len(), 1);
        assert!(e3[0].is_intersecting);
        assert!(approx(e3[0].intersection_ratio, 0.25));

        // 4. 40% visible -> same bucket (between 0.0 and 0.5), no event!
        let e4 = obs.update_rects(&[(42, DomRect::new(0.0, 560.0, 100.0, 100.0))], 40);
        assert!(e4.is_empty());

        // 5. 60% visible -> crosses 0.5 threshold!
        let e5 = obs.update_rects(&[(42, DomRect::new(0.0, 540.0, 100.0, 100.0))], 50);
        assert_eq!(e5.len(), 1);
        assert!(approx(e5[0].intersection_ratio, 0.60));

        // 6. 100% visible -> crosses 1.0 threshold!
        let e6 = obs.update_rects(&[(42, DomRect::new(0.0, 400.0, 100.0, 100.0))], 60);
        assert_eq!(e6.len(), 1);
        assert!(approx(e6[0].intersection_ratio, 1.0));

        // 7. Scroll back out -> crosses downward and flips is_intersecting to false!
        let e7 = obs.update_rects(&[(42, DomRect::new(0.0, -200.0, 100.0, 100.0))], 70);
        assert_eq!(e7.len(), 1);
        assert!(!e7[0].is_intersecting);
        assert!(approx(e7[0].intersection_ratio, 0.0));
    }

    #[test]
    fn intersection_observer_root_margin_pretriggers_lazy_images() {
        let viewport = DomRect::new(0.0, 0.0, 800.0, 600.0);
        // 200px bottom preload margin -> effective root bottom is 800px
        let mut obs = IntersectionObserver::new(viewport, vec![0.0]).with_root_margin(0.0, 0.0, 200.0, 0.0);
        obs.observe(99);

        // Image at y = 750 is outside 600px viewport, but inside 800px expanded root!
        let entries = obs.update_rects(&[(99, DomRect::new(0.0, 750.0, 100.0, 100.0))], 100);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_intersecting);
        assert!(approx(entries[0].intersection_ratio, 0.5));
    }

    #[test]
    fn resize_observer_emits_only_on_initial_and_size_change() {
        let mut ro = ResizeObserver::new();
        ro.observe(7);
        ro.observe(8);

        // Initial observation fires for both nodes.
        let r1 = ro.update_boxes(&[
            (7, ResizeBox::content_only(300.0, 200.0)),
            (8, ResizeBox::content_only(100.0, 50.0)),
        ]);
        assert_eq!(r1.len(), 2);

        // Unchanged dimensions -> no events.
        let r2 = ro.update_boxes(&[
            (7, ResizeBox::content_only(300.0, 200.0)),
            (8, ResizeBox::content_only(100.0, 50.0)),
        ]);
        assert!(r2.is_empty());

        // Only node 7 resizes -> single event for node 7.
        let r3 = ro.update_boxes(&[
            (7, ResizeBox::content_only(320.0, 200.0)),
            (8, ResizeBox::content_only(100.0, 50.0)),
        ]);
        assert_eq!(r3.len(), 1);
        assert_eq!(r3[0].target, 7);
        assert!(approx(r3[0].content_rect.width, 320.0));
    }
}
