// SPDX-License-Identifier: GPL-3.0-only
//! HTML5 `CanvasRenderingContext2D` text metrics, alignment/baseline anchor
//! layout, `maxWidth` horizontal squash scaling, and crisp 8-bit coverage
//! glyph rasterization into [`Canvas2DFast`] buffers.
//!
//! Designed for `#![no_std]` + `alloc` environments with zero external font
//! file dependencies, plus a direct [`blit_coverage_glyph`] entry point for
//! external 8-bit alpha coverage glyph rasterizers.

use libm::{ceilf, floorf};

use crate::path_fast::{blend_premul_over, Canvas2DFast, Point2D};
use crate::Color;

/// Design-space EM height for the built-in 5x7 proportional-metric glyph table.
const DESIGN_EM: f32 = 10.0;
/// Design-space glyph advance width (5px glyph + 1px inter-glyph gap).
const DESIGN_ADVANCE: f32 = 6.0;
/// Design-space font ascent above the alphabetic baseline.
const DESIGN_ASCENT: f32 = 8.0;
/// Design-space font descent below the alphabetic baseline.
const DESIGN_DESCENT: f32 = 2.0;
/// Design-space hanging baseline above the alphabetic baseline.
const DESIGN_HANGING: f32 = 6.4;

/// HTML5 Canvas2D `textAlign` property.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Right,
    Center,
}

/// HTML5 Canvas2D `textBaseline` property.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Bottom,
}

/// Text writing direction used to resolve [`TextAlign::Start`] and
/// [`TextAlign::End`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextDirection {
    #[default]
    Ltr,
    Rtl,
}

/// HTML5 Canvas2D `TextMetrics` bounding box and baseline measurements in CSS
/// pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    /// Total advance width of the measured text run.
    pub width: f32,
    /// Distance from the alignment point leftward to the left edge of the
    /// rendered ink bounding box.
    pub actual_bounding_box_left: f32,
    /// Distance from the alignment point rightward to the right edge of the
    /// rendered ink bounding box.
    pub actual_bounding_box_right: f32,
    /// Distance from the alphabetic baseline upward to the top of the rendered
    /// ink bounding box.
    pub actual_bounding_box_ascent: f32,
    /// Distance from the alphabetic baseline downward to the bottom of the
    /// rendered ink bounding box.
    pub actual_bounding_box_descent: f32,
    /// Distance from the alphabetic baseline upward to the top of the font's
    /// em-box.
    pub font_bounding_box_ascent: f32,
    /// Distance from the alphabetic baseline downward to the bottom of the
    /// font's em-box.
    pub font_bounding_box_descent: f32,
    /// Alphabetic baseline offset (0.0 relative to itself).
    pub alphabetic_baseline: f32,
    /// Hanging baseline distance above the alphabetic baseline.
    pub hanging_baseline: f32,
    /// Ideographic baseline offset (negative below alphabetic baseline).
    pub ideographic_baseline: f32,
}

/// Resolved Canvas2D text placement anchor and horizontal squash scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextAnchor {
    /// Leftmost X coordinate of the text run in canvas space.
    pub origin_x: f32,
    /// Alphabetic baseline Y coordinate in canvas space (+Y down).
    pub baseline_y: f32,
    /// Horizontal scale factor (`1.0` normally, `< 1.0` when `maxWidth`
    /// squashes the run, `0.0` when `maxWidth <= 0.0`).
    pub scale_x: f32,
    /// Effective rendered width (`metrics.width * scale_x`).
    pub render_width: f32,
}

/// Caller-supplied 8-bit coverage glyph bitmap (`0` = transparent, `255` = full
/// coverage) for direct compositing into [`Canvas2DFast`].
#[derive(Clone, Copy, Debug)]
pub struct GlyphCoverage<'a> {
    pub width: usize,
    pub height: usize,
    pub coverage: &'a [u8],
}

/// Measures `text` at `font_size` (in pixels) and returns full HTML5 Canvas2D
/// [`TextMetrics`], including exact glyph run advance width and tight ink
/// ascent/descent bounding boxes.
pub fn measure_text(text: &str, font_size: f32) -> TextMetrics {
    let size = if font_size.is_finite() && font_size > 0.0 {
        font_size
    } else {
        0.0
    };
    let unit = size / DESIGN_EM;
    let font_ascent = DESIGN_ASCENT * unit;
    let font_descent = DESIGN_DESCENT * unit;
    let hanging = DESIGN_HANGING * unit;

    if size == 0.0 || text.is_empty() {
        return TextMetrics {
            width: 0.0,
            actual_bounding_box_left: 0.0,
            actual_bounding_box_right: 0.0,
            actual_bounding_box_ascent: 0.0,
            actual_bounding_box_descent: 0.0,
            font_bounding_box_ascent: font_ascent,
            font_bounding_box_descent: font_descent,
            alphabetic_baseline: 0.0,
            hanging_baseline: hanging,
            ideographic_baseline: -font_descent,
        };
    }

    let mut pen_units = 0.0f32;
    let mut has_ink = false;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_ascent = 0.0f32;
    let mut max_descent = 0.0f32;

    for ch in text.chars() {
        let (rows, y_top_units) = glyph_bitmap(ch);
        if let Some((col_min, col_max, row_min, row_max)) = glyph_ink_bounds(&rows) {
            has_ink = true;
            let gx0 = pen_units + col_min as f32;
            let gx1 = pen_units + (col_max + 1) as f32;
            if gx0 < min_x {
                min_x = gx0;
            }
            if gx1 > max_x {
                max_x = gx1;
            }
            let top_y = y_top_units + row_min as f32;
            let bot_y = y_top_units + (row_max + 1) as f32;
            let asc = (-top_y).max(0.0);
            let desc = bot_y.max(0.0);
            if asc > max_ascent {
                max_ascent = asc;
            }
            if desc > max_descent {
                max_descent = desc;
            }
        }
        pen_units += DESIGN_ADVANCE;
    }

    let width = pen_units * unit;
    let (actual_left, actual_right, actual_ascent, actual_descent) = if has_ink {
        (
            (-min_x).max(0.0) * unit,
            max_x.max(0.0) * unit,
            max_ascent * unit,
            max_descent * unit,
        )
    } else {
        (0.0, 0.0, 0.0, 0.0)
    };

    TextMetrics {
        width,
        actual_bounding_box_left: actual_left,
        actual_bounding_box_right: actual_right,
        actual_bounding_box_ascent: actual_ascent,
        actual_bounding_box_descent: actual_descent,
        font_bounding_box_ascent: font_ascent,
        font_bounding_box_descent: font_descent,
        alphabetic_baseline: 0.0,
        hanging_baseline: hanging,
        ideographic_baseline: -font_descent,
    }
}

/// Computes the Canvas2D text anchor `(origin_x, baseline_y)` and horizontal
/// `maxWidth` squash scale for LTR text.
pub fn compute_text_anchor(
    x: f32,
    y: f32,
    metrics: &TextMetrics,
    align: TextAlign,
    baseline: TextBaseline,
    max_width: Option<f32>,
) -> TextAnchor {
    compute_text_anchor_with_direction(
        x,
        y,
        metrics,
        align,
        baseline,
        TextDirection::Ltr,
        max_width,
    )
}

/// Computes the Canvas2D text anchor `(origin_x, baseline_y)` and horizontal
/// `maxWidth` squash scale for an explicit [`TextDirection`].
pub fn compute_text_anchor_with_direction(
    x: f32,
    y: f32,
    metrics: &TextMetrics,
    align: TextAlign,
    baseline: TextBaseline,
    direction: TextDirection,
    max_width: Option<f32>,
) -> TextAnchor {
    let scale_x = match max_width {
        Some(mw) if !mw.is_finite() => 1.0,
        Some(mw) if mw <= 0.0 => 0.0,
        Some(mw) if metrics.width > mw && metrics.width > 0.0 => mw / metrics.width,
        _ => 1.0,
    };
    let render_width = metrics.width * scale_x;

    let effective_align = match (align, direction) {
        (TextAlign::Start, TextDirection::Ltr) => TextAlign::Left,
        (TextAlign::Start, TextDirection::Rtl) => TextAlign::Right,
        (TextAlign::End, TextDirection::Ltr) => TextAlign::Right,
        (TextAlign::End, TextDirection::Rtl) => TextAlign::Left,
        (other, _) => other,
    };

    let origin_x = match effective_align {
        TextAlign::Left | TextAlign::Start => x,
        TextAlign::Center => x - 0.5 * render_width,
        TextAlign::Right | TextAlign::End => x - render_width,
    };

    let baseline_y = match baseline {
        TextBaseline::Alphabetic => y,
        TextBaseline::Top => y + metrics.font_bounding_box_ascent,
        TextBaseline::Hanging => y + metrics.hanging_baseline,
        TextBaseline::Middle => {
            y + 0.5 * (metrics.font_bounding_box_ascent - metrics.font_bounding_box_descent)
        }
        TextBaseline::Bottom => y - metrics.font_bounding_box_descent,
    };

    TextAnchor {
        origin_x,
        baseline_y,
        scale_x,
        render_width,
    }
}

/// Composites an 8-bit coverage glyph bitmap (`0..=255` alpha mask) directly
/// into a [`Canvas2DFast`] buffer at integer pixel coordinates `(dst_x, dst_y)`
/// using premultiplied source-over blending.
pub fn blit_coverage_glyph(
    canvas: &mut Canvas2DFast<'_>,
    dst_x: i32,
    dst_y: i32,
    glyph: &GlyphCoverage<'_>,
    color: Color,
) {
    let bw = canvas.width();
    let bh = canvas.height();
    let gw = glyph.width;
    let gh = glyph.height;
    if gw == 0 || gh == 0 || glyph.coverage.len() < gw.saturating_mul(gh) || color.a() == 0 {
        return;
    }

    let src_premul = color.premultiplied();
    let buf = canvas.pixels_mut();

    let sx0 = (-dst_x).max(0) as usize;
    let sy0 = (-dst_y).max(0) as usize;
    let dx0 = dst_x.max(0) as usize;
    let dy0 = dst_y.max(0) as usize;

    if sx0 >= gw || sy0 >= gh || dx0 >= bw || dy0 >= bh {
        return;
    }

    let copy_w = (gw - sx0).min(bw - dx0);
    let copy_h = (gh - sy0).min(bh - dy0);

    for row in 0..copy_h {
        let g_row = (sy0 + row) * gw + sx0;
        let d_row = (dy0 + row) * bw + dx0;
        for col in 0..copy_w {
            let cov = glyph.coverage[g_row + col] as u32;
            if cov != 0 {
                let idx = d_row + col;
                buf[idx] = blend_premul_over(buf[idx], src_premul, cov);
            }
        }
    }
}

/// Measures, lays out, and renders crisp 8-bit anti-aliased coverage glyphs
/// for `text` into a [`Canvas2DFast`] buffer, honoring [`TextAlign`],
/// [`TextBaseline`], `max_width` horizontal squash scaling, and the canvas's
/// active affine transform.
#[allow(clippy::too_many_arguments)]
pub fn fill_text(
    canvas: &mut Canvas2DFast<'_>,
    text: &str,
    x: f32,
    y: f32,
    font_size: f32,
    align: TextAlign,
    baseline: TextBaseline,
    max_width: Option<f32>,
    color: Color,
) -> TextMetrics {
    let metrics = measure_text(text, font_size);
    if text.is_empty() || font_size <= 0.0 || !font_size.is_finite() || color.a() == 0 {
        return metrics;
    }

    let anchor = compute_text_anchor(x, y, &metrics, align, baseline, max_width);
    if anchor.scale_x <= 0.0 {
        return metrics;
    }

    let ctm = canvas.transforms().current();
    let Some(inv_ctm) = ctm.invert() else {
        return metrics;
    };

    let unit_y = font_size / DESIGN_EM;
    let unit_x = unit_y * anchor.scale_x;
    if unit_x <= 1.0e-5 || unit_y <= 1.0e-5 {
        return metrics;
    }

    let bw = canvas.width();
    let bh = canvas.height();
    let src_premul = color.premultiplied();
    let buf = canvas.pixels_mut();

    let mut pen_x = anchor.origin_x;
    let advance_x = DESIGN_ADVANCE * unit_x;

    for ch in text.chars() {
        let (rows, y_top_units) = glyph_bitmap(ch);
        if rows.iter().any(|&r| r != 0) {
            let gx0 = pen_x;
            let gx1 = pen_x + 5.0 * unit_x;
            let gy0 = anchor.baseline_y + y_top_units * unit_y;
            let gy1 = gy0 + 7.0 * unit_y;

            let corners = [
                ctm.transform_point(Point2D::new(gx0, gy0)),
                ctm.transform_point(Point2D::new(gx1, gy0)),
                ctm.transform_point(Point2D::new(gx1, gy1)),
                ctm.transform_point(Point2D::new(gx0, gy1)),
            ];

            let mut min_x = corners[0].x;
            let mut max_x = corners[0].x;
            let mut min_y = corners[0].y;
            let mut max_y = corners[0].y;
            for c in &corners[1..] {
                if c.x < min_x {
                    min_x = c.x;
                }
                if c.x > max_x {
                    max_x = c.x;
                }
                if c.y < min_y {
                    min_y = c.y;
                }
                if c.y > max_y {
                    max_y = c.y;
                }
            }

            let px0 = (floorf(min_x).max(0.0) as usize).min(bw);
            let px1 = (ceilf(max_x).max(0.0) as usize).min(bw);
            let py0 = (floorf(min_y).max(0.0) as usize).min(bh);
            let py1 = (ceilf(max_y).max(0.0) as usize).min(bh);

            let inv_ux = 1.0 / unit_x;
            let inv_uy = 1.0 / unit_y;

            for py in py0..py1 {
                let row_off = py * bw;
                for px in px0..px1 {
                    let mut hits: u32 = 0;
                    // 4x4 subpixel area sampling produces smooth 8-bit coverage
                    // under arbitrary font sizes, maxWidth squashing, and CTM.
                    for sy in 0..4 {
                        let sample_y = py as f32 + (sy as f32 + 0.5) * 0.25;
                        for sx in 0..4 {
                            let sample_x = px as f32 + (sx as f32 + 0.5) * 0.25;
                            let local = inv_ctm.transform_point(Point2D::new(sample_x, sample_y));
                            let u = (local.x - gx0) * inv_ux;
                            let v = (local.y - gy0) * inv_uy;
                            if (0.0..5.0).contains(&u) && (0.0..7.0).contains(&v) {
                                let col = u as usize;
                                let row = v as usize;
                                if (rows[row] & (1u8 << (4 - col))) != 0 {
                                    hits += 1;
                                }
                            }
                        }
                    }
                    if hits > 0 {
                        let cov = (hits * 255 + 8) >> 4;
                        let idx = row_off + px;
                        buf[idx] = blend_premul_over(buf[idx], src_premul, cov);
                    }
                }
            }
        }
        pen_x += advance_x;
    }

    metrics
}

/// Returns `(min_col, max_col, min_row, max_row)` of lit bits in a 5x7 glyph.
fn glyph_ink_bounds(rows: &[u8; 7]) -> Option<(usize, usize, usize, usize)> {
    let mut min_c = 5usize;
    let mut max_c = 0usize;
    let mut min_r = 7usize;
    let mut max_r = 0usize;
    let mut any = false;

    for (r, &bits) in rows.iter().enumerate() {
        if bits == 0 {
            continue;
        }
        for c in 0..5 {
            if (bits & (1u8 << (4 - c))) != 0 {
                any = true;
                if c < min_c {
                    min_c = c;
                }
                if c > max_c {
                    max_c = c;
                }
                if r < min_r {
                    min_r = r;
                }
                if r > max_r {
                    max_r = r;
                }
            }
        }
    }

    if any {
        Some((min_c, max_c, min_r, max_r))
    } else {
        None
    }
}

/// Returns `(rows_5x7, y_top_units)` relative to the alphabetic baseline (`y = 0`).
/// Standard glyphs sit on `[-7.0, 0.0]`; descenders (`g, j, p, q, y, ',', ';'`)
/// sit on `[-5.0, +2.0]`.
fn glyph_bitmap(ch: char) -> ([u8; 7], f32) {
    let descender = matches!(ch, 'g' | 'j' | 'p' | 'q' | 'y' | ',' | ';');
    let y_top = if descender { -5.0 } else { -7.0 };

    let code = ch as u32;
    let rows = if (0x20..=0x7E).contains(&code) {
        ASCII_5X7[(code - 0x20) as usize]
    } else {
        // Hollow 5x7 .notdef box for non-ASCII characters.
        [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F]
    };
    (rows, y_top)
}

/// Compact 5x7 ASCII glyph bitmap table (`0x20..=0x7E`), bit 4 = left column.
const ASCII_5X7: [[u8; 7]; 95] = [
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00], // ' '
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04], // '!'
    [0x0A, 0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00], // '"'
    [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A], // '#'
    [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04], // '$'
    [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03], // '%'
    [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D], // '&'
    [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00], // '\''
    [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02], // '('
    [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08], // ')'
    [0x00, 0x04, 0x15, 0x0E, 0x15, 0x04, 0x00], // '*'
    [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00], // '+'
    [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08], // ','
    [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00], // '-'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C], // '.'
    [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10], // '/'
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E], // '0'
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E], // '1'
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F], // '2'
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E], // '3'
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02], // '4'
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E], // '5'
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E], // '6'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08], // '7'
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E], // '8'
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C], // '9'
    [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00], // ':'
    [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x08], // ';'
    [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02], // '<'
    [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00], // '='
    [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08], // '>'
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04], // '?'
    [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E], // '@'
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // 'A'
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E], // 'B'
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E], // 'C'
    [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E], // 'D'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F], // 'E'
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10], // 'F'
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F], // 'G'
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11], // 'H'
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E], // 'I'
    [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C], // 'J'
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11], // 'K'
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F], // 'L'
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11], // 'M'
    [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11], // 'N'
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E], // 'O'
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10], // 'P'
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D], // 'Q'
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11], // 'R'
    [0x0E, 0x11, 0x10, 0x0E, 0x01, 0x11, 0x0E], // 'S'
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04], // 'T'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E], // 'U'
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04], // 'V'
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11], // 'W'
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11], // 'X'
    [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04], // 'Y'
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F], // 'Z'
    [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E], // '['
    [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01], // '\\'
    [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E], // ']'
    [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00], // '^'
    [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F], // '_'
    [0x08, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00], // '`'
    [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F], // 'a'
    [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E], // 'b'
    [0x00, 0x00, 0x0E, 0x10, 0x10, 0x11, 0x0E], // 'c'
    [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F], // 'd'
    [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E], // 'e'
    [0x06, 0x09, 0x08, 0x1C, 0x08, 0x08, 0x08], // 'f'
    [0x0F, 0x11, 0x11, 0x0F, 0x01, 0x11, 0x0E], // 'g' (descender)
    [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11], // 'h'
    [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E], // 'i'
    [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C], // 'j' (descender)
    [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12], // 'k'
    [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E], // 'l'
    [0x00, 0x00, 0x1A, 0x15, 0x15, 0x11, 0x11], // 'm'
    [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11], // 'n'
    [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E], // 'o'
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10], // 'p' (descender)
    [0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01, 0x01], // 'q' (descender)
    [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10], // 'r'
    [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E], // 's'
    [0x08, 0x08, 0x1C, 0x08, 0x08, 0x09, 0x06], // 't'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D], // 'u'
    [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04], // 'v'
    [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A], // 'w'
    [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11], // 'x'
    [0x11, 0x11, 0x11, 0x0F, 0x01, 0x11, 0x0E], // 'y' (descender)
    [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F], // 'z'
    [0x02, 0x04, 0x04, 0x08, 0x04, 0x04, 0x02], // '{'
    [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04], // '|'
    [0x08, 0x04, 0x04, 0x02, 0x04, 0x04, 0x08], // '}'
    [0x00, 0x08, 0x15, 0x02, 0x00, 0x00, 0x00], // '~'
];

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use libm::fabsf;

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        fabsf(a - b) <= eps
    }

    #[test]
    fn measure_text_computes_width_and_ascent_descent_boxes() {
        let m_caps = measure_text("HELLO", 20.0);
        // 5 chars * 0.6 * 20px = 60px advance width.
        assert!(approx(m_caps.width, 60.0, 1e-4), "{m_caps:?}");
        assert!(approx(m_caps.font_bounding_box_ascent, 16.0, 1e-4));
        assert!(approx(m_caps.font_bounding_box_descent, 4.0, 1e-4));
        assert!(approx(m_caps.actual_bounding_box_ascent, 14.0, 1e-4));
        assert!(approx(m_caps.actual_bounding_box_descent, 0.0, 1e-4));
        assert!(m_caps.actual_bounding_box_right > 50.0);

        // Descender string reports non-zero actual_bounding_box_descent.
        let m_desc = measure_text("gy", 20.0);
        assert!(approx(m_desc.width, 24.0, 1e-4));
        assert!(approx(m_desc.actual_bounding_box_descent, 4.0, 1e-4));

        // Empty and whitespace strings.
        let m_empty = measure_text("", 20.0);
        assert_eq!(m_empty.width, 0.0);
        assert!(approx(m_empty.font_bounding_box_ascent, 16.0, 1e-4));

        let m_space = measure_text("   ", 10.0);
        assert!(approx(m_space.width, 18.0, 1e-4));
        assert_eq!(m_space.actual_bounding_box_ascent, 0.0);
        assert_eq!(m_space.actual_bounding_box_descent, 0.0);
    }

    #[test]
    fn compute_text_anchor_handles_all_align_and_baseline_modes() {
        let metrics = measure_text("TEST", 20.0); // width = 48.0, font_asc = 16.0, font_desc = 4.0

        // Horizontal alignment (LTR)
        let left = compute_text_anchor(
            100.0,
            50.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Alphabetic,
            None,
        );
        let start = compute_text_anchor(
            100.0,
            50.0,
            &metrics,
            TextAlign::Start,
            TextBaseline::Alphabetic,
            None,
        );
        let center = compute_text_anchor(
            100.0,
            50.0,
            &metrics,
            TextAlign::Center,
            TextBaseline::Alphabetic,
            None,
        );
        let right = compute_text_anchor(
            100.0,
            50.0,
            &metrics,
            TextAlign::Right,
            TextBaseline::Alphabetic,
            None,
        );
        let end = compute_text_anchor(
            100.0,
            50.0,
            &metrics,
            TextAlign::End,
            TextBaseline::Alphabetic,
            None,
        );

        assert!(approx(left.origin_x, 100.0, 1e-4));
        assert!(approx(start.origin_x, 100.0, 1e-4));
        assert!(approx(center.origin_x, 76.0, 1e-4));
        assert!(approx(right.origin_x, 52.0, 1e-4));
        assert!(approx(end.origin_x, 52.0, 1e-4));

        // RTL flips Start/End while preserving explicit Left/Right.
        let rtl_start = compute_text_anchor_with_direction(
            100.0,
            50.0,
            &metrics,
            TextAlign::Start,
            TextBaseline::Alphabetic,
            TextDirection::Rtl,
            None,
        );
        let rtl_end = compute_text_anchor_with_direction(
            100.0,
            50.0,
            &metrics,
            TextAlign::End,
            TextBaseline::Alphabetic,
            TextDirection::Rtl,
            None,
        );
        assert!(approx(rtl_start.origin_x, 52.0, 1e-4));
        assert!(approx(rtl_end.origin_x, 100.0, 1e-4));

        // Vertical baselines
        let top = compute_text_anchor(0.0, 50.0, &metrics, TextAlign::Left, TextBaseline::Top, None);
        let hanging = compute_text_anchor(
            0.0,
            50.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Hanging,
            None,
        );
        let middle = compute_text_anchor(
            0.0,
            50.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Middle,
            None,
        );
        let alphabetic = compute_text_anchor(
            0.0,
            50.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Alphabetic,
            None,
        );
        let bottom = compute_text_anchor(
            0.0,
            50.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Bottom,
            None,
        );

        assert!(approx(top.baseline_y, 66.0, 1e-4));
        assert!(approx(hanging.baseline_y, 62.8, 1e-3));
        assert!(approx(middle.baseline_y, 56.0, 1e-4));
        assert!(approx(alphabetic.baseline_y, 50.0, 1e-4));
        assert!(approx(bottom.baseline_y, 46.0, 1e-4));
    }

    #[test]
    fn max_width_squashes_horizontally_and_updates_aligned_origin() {
        let metrics = measure_text("WIDE TEXT!", 20.0); // 10 chars * 12px = 120px

        // Wider max_width does not upscale.
        let unscaled = compute_text_anchor(
            100.0,
            40.0,
            &metrics,
            TextAlign::Center,
            TextBaseline::Alphabetic,
            Some(200.0),
        );
        assert!(approx(unscaled.scale_x, 1.0, 1e-5));
        assert!(approx(unscaled.render_width, 120.0, 1e-4));
        assert!(approx(unscaled.origin_x, 40.0, 1e-4));

        // Narrower max_width squashes to 0.5x and centers within 60px.
        let squashed = compute_text_anchor(
            100.0,
            40.0,
            &metrics,
            TextAlign::Center,
            TextBaseline::Alphabetic,
            Some(60.0),
        );
        assert!(approx(squashed.scale_x, 0.5, 1e-5));
        assert!(approx(squashed.render_width, 60.0, 1e-4));
        assert!(approx(squashed.origin_x, 70.0, 1e-4));

        // Non-positive max_width yields zero scale.
        let zero = compute_text_anchor(
            100.0,
            40.0,
            &metrics,
            TextAlign::Left,
            TextBaseline::Alphabetic,
            Some(0.0),
        );
        assert_eq!(zero.scale_x, 0.0);
        assert_eq!(zero.render_width, 0.0);
    }

    #[test]
    fn fill_text_renders_crisp_coverage_and_respects_max_width() {
        let (w, h) = (160, 48);
        let mut buf = vec![0u32; w * h];
        let mut canvas = Canvas2DFast::new(&mut buf, w, h).unwrap();
        canvas.clear(Color::BLACK);

        // Render "HI" at 20px, Top-aligned at (10, 8), no max_width.
        fill_text(
            &mut canvas,
            "HI",
            10.0,
            8.0,
            20.0,
            TextAlign::Left,
            TextBaseline::Top,
            None,
            Color::WHITE,
        );

        let lit_pixels = canvas
            .pixels()
            .iter()
            .filter(|&&p| (p & 0xFF) > 0)
            .count();
        assert!(lit_pixels > 40, "expected visible glyphs, got {lit_pixels}");

        // Right side beyond 10 + 24px stays black.
        assert_eq!(canvas.pixel(60, 16).unwrap(), Color::BLACK.0);

        // Now render a long string squashed to maxWidth = 40px at x = 10.
        canvas.clear(Color::BLACK);
        fill_text(
            &mut canvas,
            "ABCDEFGHIJ",
            10.0,
            8.0,
            20.0,
            TextAlign::Left,
            TextBaseline::Top,
            Some(40.0),
            Color::rgb(0, 255, 128),
        );

        // All lit pixels must stay within x in [10, 51] due to maxWidth=40 squash.
        let mut max_lit_x = 0usize;
        let mut partial_aa = 0usize;
        for y in 0..h {
            for x in 0..w {
                let p = canvas.pixel(x, y).unwrap();
                let g = (p >> 8) & 0xFF;
                if g > 0 {
                    if x > max_lit_x {
                        max_lit_x = x;
                    }
                    if g < 255 {
                        partial_aa += 1;
                    }
                }
            }
        }
        assert!(
            max_lit_x <= 51,
            "squashed text overflowed maxWidth=40: max_lit_x={max_lit_x}"
        );
        assert!(
            partial_aa > 0,
            "squashed glyphs should emit 8-bit anti-aliased coverage"
        );
    }

    #[test]
    fn blit_coverage_glyph_blends_and_clips_safely() {
        let (w, h) = (16, 16);
        let mut buf = vec![0u32; w * h];
        let mut canvas = Canvas2DFast::new(&mut buf, w, h).unwrap();
        canvas.clear(Color::BLACK);

        let cov = [0u8, 128, 255, 64];
        let glyph = GlyphCoverage {
            width: 2,
            height: 2,
            coverage: &cov,
        };
        blit_coverage_glyph(&mut canvas, 4, 4, &glyph, Color::rgb(255, 0, 0));

        assert_eq!(canvas.pixel(4, 4).unwrap(), Color::BLACK.0);
        let half = (canvas.pixel(5, 4).unwrap() >> 16) & 0xFF;
        assert!((126..=130).contains(&half), "expected ~128 red, got {half}");
        assert_eq!(canvas.pixel(4, 5).unwrap(), Color::rgb(255, 0, 0).0);

        // Partially off-screen blit clips without panicking.
        blit_coverage_glyph(&mut canvas, -1, -1, &glyph, Color::WHITE);
        blit_coverage_glyph(&mut canvas, 15, 15, &glyph, Color::WHITE);
    }

    #[test]
    fn fill_text_honors_canvas_transform_and_non_ascii_fallback() {
        let (w, h) = (64, 64);
        let mut buf = vec![0u32; w * h];
        let mut canvas = Canvas2DFast::new(&mut buf, w, h).unwrap();
        canvas.clear(Color::BLACK);

        canvas.save();
        canvas.translate(32.0, 32.0);
        let metrics = fill_text(
            &mut canvas,
            "A\u{2603}",
            0.0,
            0.0,
            16.0,
            TextAlign::Center,
            TextBaseline::Middle,
            None,
            Color::WHITE,
        );
        canvas.restore();

        assert!(metrics.width > 18.0);
        // Ink should appear centered around (32, 32) and not at (0, 0).
        let center_lit = (20..44)
            .flat_map(|y| (16..48).map(move |x| (x, y)))
            .filter(|&(x, y)| (canvas.pixel(x, y).unwrap() & 0xFF) > 0)
            .count();
        assert!(center_lit > 20, "expected translated centered glyphs, got {center_lit}");
        assert_eq!(canvas.pixel(2, 2).unwrap(), Color::BLACK.0);

        // Degenerate font sizes return zero-width metrics safely.
        assert_eq!(measure_text("abc", -5.0).width, 0.0);
        assert_eq!(measure_text("abc", f32::NAN).width, 0.0);
    }
}
