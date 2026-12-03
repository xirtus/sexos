// SPDX-License-Identifier: GPL-3.0-only
//! W3C SVG 1.1 / 2.0 `d="..."` path data parser, elliptical arc to cubic Bezier
//! converter (W3C SVG Appendix F.6.5 / F.6.6), and direct AA scanline
//! rasterization via [`FastPath`] / [`Canvas2DFast`].
//!
//! Designed for `#![no_std]` + `alloc` environments: zero panics on arbitrary
//! malformed input, compact SVG flag & number tokenization (`a5 5 0 0110 0`,
//! `10-20`, `.5.5`), and double-precision arc parameterization (`libm`) before
//! emitting [`FastPath::cubic_to`] segments.

use core::f64::consts::{FRAC_PI_2, PI, TAU};
use libm::{acos, ceil, cos, fabs, sin, sqrt, tan};

use crate::path_fast::{
    fill_path, Affine2D, Canvas2DFast, FastPath, FillMode, PaintSource, Point2D,
    DEFAULT_FLATNESS_TOLERANCE,
};

/// Errors returned by [`parse_svg_path_d`] when encountering malformed SVG path
/// data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvgPathError {
    /// A path command other than `M`/`m` appeared before any initial moveto.
    MissingInitialMoveTo { offset: usize },
    /// An unrecognized command or unexpected byte was encountered.
    UnexpectedToken { offset: usize, byte: u8 },
    /// The input ended before a required coordinate or flag was read.
    UnexpectedEof { offset: usize },
    /// A numeric token could not be parsed as a finite `f32`.
    InvalidNumber { offset: usize },
    /// An elliptical arc flag was not `'0'` or `'1'`.
    InvalidFlag { offset: usize, byte: u8 },
}

#[inline]
fn is_wsp(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C)
}

#[inline]
fn is_command_byte(b: u8) -> bool {
    matches!(
        b,
        b'M' | b'm'
            | b'L'
            | b'l'
            | b'H'
            | b'h'
            | b'V'
            | b'v'
            | b'C'
            | b'c'
            | b'S'
            | b's'
            | b'Q'
            | b'q'
            | b'T'
            | b't'
            | b'A'
            | b'a'
            | b'Z'
            | b'z'
    )
}

#[inline]
fn is_number_start(b: u8) -> bool {
    b.is_ascii_digit() || b == b'+' || b == b'-' || b == b'.'
}

struct SvgCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> SvgCursor<'a> {
    #[inline]
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn skip_wsp(&mut self) {
        while let Some(b) = self.peek() {
            if is_wsp(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Skips whitespace and at most one comma, returning `true` if a comma was
    /// consumed.
    #[inline]
    fn skip_comma_wsp(&mut self) -> bool {
        self.skip_wsp();
        let saw_comma = if self.peek() == Some(b',') {
            self.pos += 1;
            self.skip_wsp();
            true
        } else {
            false
        };
        saw_comma
    }

    /// Parses a single SVG arc flag (`'0'` or `'1'`), supporting compact
    /// notation without trailing separators (e.g. `a5 5 0 0110 0`).
    fn parse_flag(&mut self) -> Result<bool, SvgPathError> {
        self.skip_comma_wsp();
        let start = self.pos;
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.pos += 1;
                Ok(true)
            }
            Some(b) => Err(SvgPathError::InvalidFlag {
                offset: start,
                byte: b,
            }),
            None => Err(SvgPathError::UnexpectedEof { offset: start }),
        }
    }

    /// Parses an SVG number (`[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?`)
    /// with support for compact adjacent tokens (`10-20`, `.5.5`, `1.2.3`).
    fn parse_number(&mut self, allow_leading_comma: bool) -> Result<f32, SvgPathError> {
        if allow_leading_comma {
            self.skip_comma_wsp();
        } else {
            self.skip_wsp();
        }

        let start = self.pos;
        let Some(first) = self.peek() else {
            return Err(SvgPathError::UnexpectedEof { offset: start });
        };
        if !is_number_start(first) {
            return Err(SvgPathError::InvalidNumber { offset: start });
        }

        // Optional leading sign.
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.pos += 1;
        }

        let mut has_digits = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                has_digits = true;
                self.pos += 1;
            } else {
                break;
            }
        }

        // Optional fractional part.
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    has_digits = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }

        if !has_digits {
            return Err(SvgPathError::InvalidNumber { offset: start });
        }

        // Optional exponent part.
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut has_exp_digits = false;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    has_exp_digits = true;
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if !has_exp_digits {
                return Err(SvgPathError::InvalidNumber { offset: start });
            }
        }

        let slice = &self.bytes[start..self.pos];
        let text = core::str::from_utf8(slice)
            .map_err(|_| SvgPathError::InvalidNumber { offset: start })?;
        let val = text
            .parse::<f32>()
            .map_err(|_| SvgPathError::InvalidNumber { offset: start })?;
        if !val.is_finite() {
            return Err(SvgPathError::InvalidNumber { offset: start });
        }
        Ok(val)
    }

    #[inline]
    fn parse_pair(&mut self, allow_leading_comma: bool) -> Result<(f32, f32), SvgPathError> {
        let x = self.parse_number(allow_leading_comma)?;
        let y = self.parse_number(true)?;
        Ok((x, y))
    }
}

/// Computes the signed angle between 2D vectors `u` and `v` per W3C SVG F.6.5.4.
#[inline]
fn vector_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let len = sqrt((ux * ux + uy * uy) * (vx * vx + vy * vy));
    if len <= 1.0e-15 {
        return 0.0;
    }
    let cos_a = (dot / len).clamp(-1.0, 1.0);
    let angle = acos(cos_a);
    if ux * vy - uy * vx < 0.0 {
        -angle
    } else {
        angle
    }
}

/// Converts a single SVG elliptical arc from `start` to `end` into 1..=4 cubic
/// Bezier segments appended to `path`, following W3C SVG 1.1/2.0 Appendix
/// F.6.5 and F.6.6 (endpoint-to-center parameterization & out-of-range radii
/// correction).
#[allow(clippy::too_many_arguments)]
pub fn arc_to_cubics(
    start: Point2D,
    rx_in: f32,
    ry_in: f32,
    x_axis_rotation_deg: f32,
    large_arc: bool,
    sweep: bool,
    end: Point2D,
    path: &mut FastPath,
) {
    let x1 = start.x as f64;
    let y1 = start.y as f64;
    let x2 = end.x as f64;
    let y2 = end.y as f64;

    // F.6.2: If endpoints are identical, omit the elliptical arc entirely.
    if fabs(x1 - x2) <= 1.0e-7 && fabs(y1 - y2) <= 1.0e-7 {
        return;
    }

    // F.6.6.1: Ensure radii are non-zero and positive.
    let mut rx = fabs(rx_in as f64);
    let mut ry = fabs(ry_in as f64);
    if rx <= 1.0e-7 || ry <= 1.0e-7 {
        path.line_to(end.x, end.y);
        return;
    }

    let phi = (x_axis_rotation_deg as f64) * (PI / 180.0);
    let cos_phi = cos(phi);
    let sin_phi = sin(phi);

    // F.6.5.1: Compute (x1', y1').
    let dx2 = 0.5 * (x1 - x2);
    let dy2 = 0.5 * (y1 - y2);
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // F.6.6.2 & F.6.6.3: Ensure radii are large enough to reach both endpoints.
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;
    let mut rx_sq = rx * rx;
    let mut ry_sq = ry * ry;

    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let scale = sqrt(lambda);
        rx *= scale;
        ry *= scale;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }

    // F.6.5.2: Compute center (cx', cy').
    let denom = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let num = rx_sq * ry_sq - denom;
    let radicand = if denom > 1.0e-15 {
        (num / denom).max(0.0)
    } else {
        0.0
    };
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coef = sign * sqrt(radicand);
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * -(ry * x1p / rx);

    // F.6.5.3: Compute center (cx, cy) in original coordinates.
    let mx = 0.5 * (x1 + x2);
    let my = 0.5 * (y1 + y2);
    let cx = cos_phi * cxp - sin_phi * cyp + mx;
    let cy = sin_phi * cxp + cos_phi * cyp + my;

    // F.6.5.4 - F.6.5.6: Compute start angle theta1 and sweep dtheta.
    let vx = (x1p - cxp) / rx;
    let vy = (y1p - cyp) / ry;
    let wx = (-x1p - cxp) / rx;
    let wy = (-y1p - cyp) / ry;

    let theta1 = vector_angle(1.0, 0.0, vx, vy);
    let mut dtheta = vector_angle(vx, vy, wx, wy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    // Subdivide into segments of at most 90 degrees so each cubic Bezier
    // approximates the elliptical arc with < 2.7e-4 radial error.
    let segments = (ceil(fabs(dtheta) / FRAC_PI_2) as usize).clamp(1, 8);
    let delta = dtheta / (segments as f64);
    let alpha = (4.0 / 3.0) * tan(0.25 * delta);

    let map_unit = |ux: f64, uy: f64| -> Point2D {
        let ex = rx * ux;
        let ey = ry * uy;
        Point2D::new(
            (cos_phi * ex - sin_phi * ey + cx) as f32,
            (sin_phi * ex + cos_phi * ey + cy) as f32,
        )
    };

    for i in 0..segments {
        let t1 = theta1 + (i as f64) * delta;
        let t2 = t1 + delta;

        let cos1 = cos(t1);
        let sin1 = sin(t1);
        let cos2 = cos(t2);
        let sin2 = sin(t2);

        let c1 = map_unit(cos1 - alpha * sin1, sin1 + alpha * cos1);
        let c2 = map_unit(cos2 + alpha * sin2, sin2 - alpha * cos2);
        let p2 = if i + 1 == segments {
            end
        } else {
            map_unit(cos2, sin2)
        };
        path.cubic_to(c1.x, c1.y, c2.x, c2.y, p2.x, p2.y);
    }
}

/// Parses a W3C SVG 1.1 / 2.0 path `d="..."` attribute string directly into a
/// [`FastPath`] ready for flattening and anti-aliased scanline rasterization.
///
/// Supports all SVG path commands (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`,
/// `Q/q`, `T/t`, `A/a`, `Z/z`), implicit command repetition (including `M->L`
/// and `m->l`), compact number/flag tokenization (`a5 5 0 0110 0`, `10-20`),
/// and smooth control-point reflection.
pub fn parse_svg_path_d(d: &str) -> Result<FastPath, SvgPathError> {
    let mut cur = SvgCursor::new(d);
    let mut path = FastPath::new();

    let mut pos = Point2D::new(0.0, 0.0);
    let mut subpath_start = Point2D::new(0.0, 0.0);
    let mut last_cubic_ctrl: Option<Point2D> = None;
    let mut last_quad_ctrl: Option<Point2D> = None;
    let mut has_moveto = false;

    loop {
        cur.skip_wsp();
        let Some(cmd_byte) = cur.peek() else {
            break;
        };

        if !is_command_byte(cmd_byte) {
            return Err(SvgPathError::UnexpectedToken {
                offset: cur.pos,
                byte: cmd_byte,
            });
        }

        if !has_moveto && !matches!(cmd_byte, b'M' | b'm') {
            return Err(SvgPathError::MissingInitialMoveTo { offset: cur.pos });
        }

        cur.pos += 1;

        if matches!(cmd_byte, b'Z' | b'z') {
            path.close_path();
            pos = subpath_start;
            last_cubic_ctrl = None;
            last_quad_ctrl = None;
            continue;
        }

        let mut active_cmd = cmd_byte;
        let mut first_tuple = true;

        loop {
            let allow_comma = !first_tuple;
            match active_cmd {
                b'M' | b'm' => {
                    let (x, y) = cur.parse_pair(allow_comma)?;
                    let target = if active_cmd == b'm' && has_moveto {
                        Point2D::new(pos.x + x, pos.y + y)
                    } else {
                        Point2D::new(x, y)
                    };
                    path.move_to(target.x, target.y);
                    pos = target;
                    subpath_start = target;
                    has_moveto = true;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                    // Per W3C SVG 1.1/2.0: subsequent pairs after M/m are implicit L/l.
                    active_cmd = if active_cmd == b'M' { b'L' } else { b'l' };
                }
                b'L' | b'l' => {
                    let (x, y) = cur.parse_pair(allow_comma)?;
                    let target = if active_cmd == b'l' {
                        Point2D::new(pos.x + x, pos.y + y)
                    } else {
                        Point2D::new(x, y)
                    };
                    path.line_to(target.x, target.y);
                    pos = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'H' | b'h' => {
                    let x = cur.parse_number(allow_comma)?;
                    let target = if active_cmd == b'h' {
                        Point2D::new(pos.x + x, pos.y)
                    } else {
                        Point2D::new(x, pos.y)
                    };
                    path.line_to(target.x, target.y);
                    pos = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'V' | b'v' => {
                    let y = cur.parse_number(allow_comma)?;
                    let target = if active_cmd == b'v' {
                        Point2D::new(pos.x, pos.y + y)
                    } else {
                        Point2D::new(pos.x, y)
                    };
                    path.line_to(target.x, target.y);
                    pos = target;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'C' | b'c' => {
                    let (x1, y1) = cur.parse_pair(allow_comma)?;
                    let (x2, y2) = cur.parse_pair(true)?;
                    let (x, y) = cur.parse_pair(true)?;
                    let (c1, c2, end) = if active_cmd == b'c' {
                        (
                            Point2D::new(pos.x + x1, pos.y + y1),
                            Point2D::new(pos.x + x2, pos.y + y2),
                            Point2D::new(pos.x + x, pos.y + y),
                        )
                    } else {
                        (
                            Point2D::new(x1, y1),
                            Point2D::new(x2, y2),
                            Point2D::new(x, y),
                        )
                    };
                    path.cubic_to(c1.x, c1.y, c2.x, c2.y, end.x, end.y);
                    pos = end;
                    last_cubic_ctrl = Some(c2);
                    last_quad_ctrl = None;
                }
                b'S' | b's' => {
                    let (x2, y2) = cur.parse_pair(allow_comma)?;
                    let (x, y) = cur.parse_pair(true)?;
                    let c1 = match last_cubic_ctrl {
                        Some(prev) => Point2D::new(2.0 * pos.x - prev.x, 2.0 * pos.y - prev.y),
                        None => pos,
                    };
                    let (c2, end) = if active_cmd == b's' {
                        (
                            Point2D::new(pos.x + x2, pos.y + y2),
                            Point2D::new(pos.x + x, pos.y + y),
                        )
                    } else {
                        (Point2D::new(x2, y2), Point2D::new(x, y))
                    };
                    path.cubic_to(c1.x, c1.y, c2.x, c2.y, end.x, end.y);
                    pos = end;
                    last_cubic_ctrl = Some(c2);
                    last_quad_ctrl = None;
                }
                b'Q' | b'q' => {
                    let (x1, y1) = cur.parse_pair(allow_comma)?;
                    let (x, y) = cur.parse_pair(true)?;
                    let (c1, end) = if active_cmd == b'q' {
                        (
                            Point2D::new(pos.x + x1, pos.y + y1),
                            Point2D::new(pos.x + x, pos.y + y),
                        )
                    } else {
                        (Point2D::new(x1, y1), Point2D::new(x, y))
                    };
                    path.quadratic_to(c1.x, c1.y, end.x, end.y);
                    pos = end;
                    last_quad_ctrl = Some(c1);
                    last_cubic_ctrl = None;
                }
                b'T' | b't' => {
                    let (x, y) = cur.parse_pair(allow_comma)?;
                    let c1 = match last_quad_ctrl {
                        Some(prev) => Point2D::new(2.0 * pos.x - prev.x, 2.0 * pos.y - prev.y),
                        None => pos,
                    };
                    let end = if active_cmd == b't' {
                        Point2D::new(pos.x + x, pos.y + y)
                    } else {
                        Point2D::new(x, y)
                    };
                    path.quadratic_to(c1.x, c1.y, end.x, end.y);
                    pos = end;
                    last_quad_ctrl = Some(c1);
                    last_cubic_ctrl = None;
                }
                b'A' | b'a' => {
                    let rx = cur.parse_number(allow_comma)?;
                    let ry = cur.parse_number(true)?;
                    let rot = cur.parse_number(true)?;
                    let large_arc = cur.parse_flag()?;
                    let sweep = cur.parse_flag()?;
                    let (x, y) = cur.parse_pair(true)?;
                    let end = if active_cmd == b'a' {
                        Point2D::new(pos.x + x, pos.y + y)
                    } else {
                        Point2D::new(x, y)
                    };
                    arc_to_cubics(pos, rx, ry, rot, large_arc, sweep, end, &mut path);
                    pos = end;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                _ => unreachable!("filtered by is_command_byte"),
            }

            first_tuple = false;

            // Check if another implicit parameter tuple follows.
            let saved_pos = cur.pos;
            let saw_comma = cur.skip_comma_wsp();
            match cur.peek() {
                Some(next) if is_number_start(next) => {
                    // Rewind so the next iteration handles comma/wsp cleanly.
                    cur.pos = saved_pos;
                }
                Some(next) if is_command_byte(next) => {
                    if saw_comma {
                        return Err(SvgPathError::UnexpectedToken {
                            offset: saved_pos,
                            byte: b',',
                        });
                    }
                    break;
                }
                None => {
                    if saw_comma {
                        return Err(SvgPathError::UnexpectedToken {
                            offset: saved_pos,
                            byte: b',',
                        });
                    }
                    break;
                }
                Some(other) => {
                    return Err(SvgPathError::UnexpectedToken {
                        offset: cur.pos,
                        byte: other,
                    });
                }
            }
        }
    }

    Ok(path)
}

/// Parses an SVG `d="..."` path string and rasterizes it directly into a SexOS
/// premultiplied `0xAARRGGBB` pixel buffer with anti-aliased scanline fill.
#[allow(clippy::too_many_arguments)]
pub fn rasterize_svg_path(
    buf: &mut [u32],
    width: usize,
    height: usize,
    d: &str,
    transform: &Affine2D,
    mode: FillMode,
    paint: PaintSource<'_>,
) -> Result<(), SvgPathError> {
    let path = parse_svg_path_d(d)?;
    fill_path(
        buf,
        width,
        height,
        &path,
        transform,
        DEFAULT_FLATNESS_TOLERANCE,
        mode,
        paint,
    );
    Ok(())
}

/// Parses an SVG `d="..."` path string and rasterizes it into a
/// [`Canvas2DFast`] context using its current transform and flatness tolerance.
pub fn rasterize_svg_path_into(
    canvas: &mut Canvas2DFast<'_>,
    d: &str,
    mode: FillMode,
    paint: PaintSource<'_>,
) -> Result<(), SvgPathError> {
    let path = parse_svg_path_d(d)?;
    let ctm = canvas.transforms().current();
    let tol = canvas.tolerance();
    let w = canvas.width();
    let h = canvas.height();
    fill_path(canvas.pixels_mut(), w, h, &path, &ctm, tol, mode, paint);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_fast::PathVerb;
    use crate::Color;
    use alloc::vec;
    use libm::fabsf;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        fabsf(a - b) <= eps
    }

    fn approx_pt(a: Point2D, b: Point2D, eps: f32) -> bool {
        approx(a.x, b.x, eps) && approx(a.y, b.y, eps)
    }

    #[test]
    fn parse_empty_and_whitespace_paths() {
        assert!(parse_svg_path_d("").unwrap().is_empty());
        assert!(parse_svg_path_d("   \t\r\n  ").unwrap().is_empty());
    }

    #[test]
    fn parse_moveto_lineto_hv_close_and_implicit_repeats() {
        // M with implicit L repeat, relative l, H, h, V, v, and z.
        let path = parse_svg_path_d("M10 10 30 10 l0 20 H10 h5 V15 v-5 Z").unwrap();
        let verbs = path.verbs();
        assert_eq!(
            verbs,
            &[
                PathVerb::MoveTo(Point2D::new(10.0, 10.0)),
                PathVerb::LineTo(Point2D::new(30.0, 10.0)),
                PathVerb::LineTo(Point2D::new(30.0, 30.0)),
                PathVerb::LineTo(Point2D::new(10.0, 30.0)),
                PathVerb::LineTo(Point2D::new(15.0, 30.0)),
                PathVerb::LineTo(Point2D::new(15.0, 15.0)),
                PathVerb::LineTo(Point2D::new(15.0, 10.0)),
                PathVerb::Close,
            ]
        );

        // Initial relative 'm' is absolute for first pair, relative 'l' for repeats.
        let rel = parse_svg_path_d("m5,5 10-2 -3.5.5").unwrap();
        assert_eq!(
            rel.verbs(),
            &[
                PathVerb::MoveTo(Point2D::new(5.0, 5.0)),
                PathVerb::LineTo(Point2D::new(15.0, 3.0)),
                PathVerb::LineTo(Point2D::new(11.5, 3.5)),
            ]
        );
    }

    #[test]
    fn parse_cubic_smooth_cubic_quad_and_smooth_quad_reflection() {
        // C followed by S (reflects c2=(20,10) across end=(30,0) -> (40,-10)),
        // then s (reflects c2=(50,10) across (60,0) -> (70,-10)).
        let path = parse_svg_path_d("M0 0 C10 10 20 10 30 0 S50 10 60 0 s20 10 30 0").unwrap();
        assert_eq!(path.verbs().len(), 4);
        assert_eq!(
            path.verbs()[1],
            PathVerb::CubicTo(
                Point2D::new(10.0, 10.0),
                Point2D::new(20.0, 10.0),
                Point2D::new(30.0, 0.0),
            )
        );
        assert_eq!(
            path.verbs()[2],
            PathVerb::CubicTo(
                Point2D::new(40.0, -10.0),
                Point2D::new(50.0, 10.0),
                Point2D::new(60.0, 0.0),
            )
        );
        assert_eq!(
            path.verbs()[3],
            PathVerb::CubicTo(
                Point2D::new(70.0, -10.0),
                Point2D::new(80.0, 10.0),
                Point2D::new(90.0, 0.0),
            )
        );

        // Q followed by T and t reflection chain.
        let qpath = parse_svg_path_d("M0 0 Q10 20 20 0 T40 0 t20 0").unwrap();
        assert_eq!(
            qpath.verbs(),
            &[
                PathVerb::MoveTo(Point2D::new(0.0, 0.0)),
                PathVerb::QuadTo(Point2D::new(10.0, 20.0), Point2D::new(20.0, 0.0)),
                PathVerb::QuadTo(Point2D::new(30.0, -20.0), Point2D::new(40.0, 0.0)),
                PathVerb::QuadTo(Point2D::new(50.0, 20.0), Point2D::new(60.0, 0.0)),
            ]
        );

        // S/T without a preceding C/Q uses current point as control point.
        let isolated = parse_svg_path_d("M10 10 S20 20 30 10 L40 10 T60 10").unwrap();
        assert_eq!(
            isolated.verbs()[1],
            PathVerb::CubicTo(
                Point2D::new(10.0, 10.0),
                Point2D::new(20.0, 20.0),
                Point2D::new(30.0, 10.0),
            )
        );
        assert_eq!(
            isolated.verbs()[3],
            PathVerb::QuadTo(Point2D::new(40.0, 10.0), Point2D::new(60.0, 10.0))
        );
    }

    #[test]
    fn parse_compact_arc_flags_and_full_circle_rasterization() {
        // Compact SVG arc flags without spaces: a5 5 0 0110 0 -> large=0, sweep=1, dx=10, dy=0.
        let compact = parse_svg_path_d("M10 20 a5 5 0 0110 0 5 5 0 01-10 0 Z").unwrap();
        // Two 180-degree arcs -> 2 cubics each (4 total) + MoveTo + Close.
        let cubic_count = compact
            .verbs()
            .iter()
            .filter(|v| matches!(v, PathVerb::CubicTo(..)))
            .count();
        assert_eq!(cubic_count, 4, "two semicircles should emit 4 cubics");

        // Verify the midpoint of the first semicircle (10,20)->(20,20) with sweep=1
        // reaches the top of the circle at (15, 15).
        if let PathVerb::CubicTo(_, _, mid) = compact.verbs()[1] {
            assert!(approx_pt(mid, Point2D::new(15.0, 15.0), 1e-3), "{mid:?}");
        } else {
            panic!("expected cubic segment");
        }

        // Rasterize a 40px-diameter circle built from two SVG 'A' arcs.
        let (w, h) = (64, 64);
        let mut buf = vec![0u32; w * h];
        let mut canvas = Canvas2DFast::new(&mut buf, w, h).unwrap();
        canvas.clear(Color::BLACK);

        let circle_d = "M 32 12 A 20 20 0 1 0 32 52 A 20 20 0 1 0 32 12 Z";
        rasterize_svg_path_into(
            &mut canvas,
            circle_d,
            FillMode::NonZero,
            PaintSource::Solid(Color::rgb(0, 255, 0)),
        )
        .unwrap();

        // Center is solid green; corners outside stay black; boundary has AA pixels.
        assert_eq!(canvas.pixel(32, 32).unwrap(), Color::rgb(0, 255, 0).0);
        assert_eq!(canvas.pixel(2, 2).unwrap(), Color::BLACK.0);
        assert_eq!(canvas.pixel(61, 61).unwrap(), Color::BLACK.0);

        let aa_pixels = canvas
            .pixels()
            .iter()
            .filter(|&&p| {
                let g = (p >> 8) & 0xFF;
                g > 0 && g < 255
            })
            .count();
        assert!(aa_pixels >= 24, "expected AA circle rim, got {aa_pixels}");
    }

    #[test]
    fn arc_degenerate_zero_radius_and_oversized_endpoints() {
        // Zero radius -> straight line per W3C F.6.2.
        let line_arc = parse_svg_path_d("M0 0 A0 10 0 0 1 20 0").unwrap();
        assert_eq!(
            line_arc.verbs(),
            &[
                PathVerb::MoveTo(Point2D::new(0.0, 0.0)),
                PathVerb::LineTo(Point2D::new(20.0, 0.0)),
            ]
        );

        // Identical endpoints -> arc omitted.
        let noop_arc = parse_svg_path_d("M10 10 A5 5 0 0 1 10 10").unwrap();
        assert_eq!(noop_arc.verbs(), &[PathVerb::MoveTo(Point2D::new(10.0, 10.0))]);

        // Radii too small to span distance (distance=20, rx=ry=2) -> scaled up per F.6.6.3.
        let scaled = parse_svg_path_d("M0 0 A2 2 30 0 1 20 0").unwrap();
        assert!(scaled.verbs().len() >= 2);
        if let Some(PathVerb::CubicTo(_, _, end)) = scaled.verbs().last() {
            assert!(approx_pt(*end, Point2D::new(20.0, 0.0), 1e-3));
        } else {
            panic!("expected cubic ending at (20, 0)");
        }
    }

    #[test]
    fn malformed_svg_paths_return_errors_without_panicking() {
        let bad_inputs = [
            "L 10 10",                  // missing initial moveto
            "M 10",                     // truncated pair
            "M 10 10 C 1 2 3 4 5",      // truncated cubic
            "M 0 0 A 5 5 0 2 1 10 0",   // invalid flag '2'
            "M 0 0 A 5 5 0 0",          // truncated arc
            "M 0 0 X 10 10",            // unknown command
            "M 1e 2",                   // broken exponent
            "M . 2",                    // bare dot
            "M 10 10,",                 // trailing comma
            "M 10 10, L 20 20",         // comma before command
            "M 1e999 0",                // float overflow -> Inf
            "M 0 0 Z 10 10",            // numbers after Z without command
            "M 0 0 \u{1F600}",          // non-ASCII UTF-8
        ];
        for d in bad_inputs {
            assert!(
                parse_svg_path_d(d).is_err(),
                "expected error for malformed path: {d:?}"
            );
        }
    }

    #[test]
    fn rasterize_svg_path_with_transform_and_even_odd_hole() {
        let (w, h) = (64, 64);
        let mut buf = vec![0u32; w * h];
        // Outer 40x40 square + inner 20x20 hole, shifted by (+12, +12).
        let d = "M0 0 H40 V40 H0 Z M10 10 H30 V30 H10 Z";
        let xform = Affine2D::translation(12.0, 12.0);
        rasterize_svg_path(
            &mut buf,
            w,
            h,
            d,
            &xform,
            FillMode::EvenOdd,
            PaintSource::Solid(Color::rgb(255, 0, 0)),
        )
        .unwrap();

        // Inside outer rim: red.
        assert_eq!(buf[16 * w + 16], Color::rgb(255, 0, 0).0);
        // Inside center hole (32, 32): transparent (0).
        assert_eq!(buf[32 * w + 32], 0);
        // Outside outer square: transparent (0).
        assert_eq!(buf[4 * w + 4], 0);
    }

    #[test]
    fn parse_scientific_notation_subpath_z_reset_and_arc_flag_variants() {
        // Compact scientific notation & implicit H/V repeats & Z resetting cursor for relative 'm'.
        let path =
            parse_svg_path_d("M1e1-2e0 H20 30 V10 20 Z m5 5 l1.5e1 0").unwrap();
        assert_eq!(
            path.verbs(),
            &[
                PathVerb::MoveTo(Point2D::new(10.0, -2.0)),
                PathVerb::LineTo(Point2D::new(20.0, -2.0)),
                PathVerb::LineTo(Point2D::new(30.0, -2.0)),
                PathVerb::LineTo(Point2D::new(30.0, 10.0)),
                PathVerb::LineTo(Point2D::new(30.0, 20.0)),
                PathVerb::Close,
                // Z reset cursor to (10, -2), so m5 5 moves to (15, 3).
                PathVerb::MoveTo(Point2D::new(15.0, 3.0)),
                PathVerb::LineTo(Point2D::new(30.0, 3.0)),
            ]
        );

        // Compare large_arc=0 vs large_arc=1 on a rotated ellipse: large_arc=1 must emit more cubics.
        let small = parse_svg_path_d("M0 0 A20 10 45 0 1 20 0").unwrap();
        let large = parse_svg_path_d("M0 0 A20 10 45 1 1 20 0").unwrap();
        assert!(large.verbs().len() > small.verbs().len());
    }
}
