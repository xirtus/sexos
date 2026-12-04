// SPDX-License-Identifier: GPL-3.0-only
//! Fast, zero-regex Latin/ASCII + programming-ligature text shaper and line wrapper.
//!
//! Designed for `#![no_std]` + `alloc` environments where full HarfBuzz/OpenType
//! shaping is unnecessary overhead for UI labels, code editors, and terminal rows:
//!
//! - **O(1) ASCII fast path**: direct 128-entry metric table (`metrics[byte as usize]`)
//!   with zero hashing or binary search.
//! - **Pairwise kerning**: [`KernTable`] supporting custom tables, curated Latin
//!   defaults (`AV`, `To`, `We`, `fi`, ...), or extraction from a [`crate::Font`].
//! - **Programming ligatures**: optional longest-match byte-prefix substitution for
//!   `->`, `=>`, `!=`, `==`, `<=`, `>=`, `::` (plus caller-defined rules).
//! - **Line wrapping**: [`WrapMode::WordBoundary`] and [`WrapMode::Greedy`] producing
//!   per-line [`LineMetrics`] and baseline-relative [`ShapedGlyph`] runs.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::raster::FX;
use crate::{Font, GlyphId};

/// Synthetic glyph IDs for the built-in programming ligatures.
pub const GLYPH_LIG_ARROW: u16 = 0xF001; // ->
pub const GLYPH_LIG_FAT_ARROW: u16 = 0xF002; // =>
pub const GLYPH_LIG_NOT_EQ: u16 = 0xF003; // !=
pub const GLYPH_LIG_EQ_EQ: u16 = 0xF004; // ==
pub const GLYPH_LIG_LE: u16 = 0xF005; // <=
pub const GLYPH_LIG_GE: u16 = 0xF006; // >=
pub const GLYPH_LIG_DOUBLE_COLON: u16 = 0xF007; // ::

/// Direct-indexed metric entry for an ASCII byte (`0..128`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AsciiGlyphMetric {
    /// Font glyph ID (or ASCII code point in synthetic metric mode).
    pub glyph_id: u16,
    /// Horizontal advance in 1/256 px (24.8 fixed point).
    pub x_advance: i32,
}

/// A single positioned glyph produced by [`ShaperFast`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapedGlyph {
    /// Font glyph ID (or synthetic ligature glyph ID).
    pub glyph_id: u16,
    /// Byte offset into the input `&str`.
    pub cluster: u32,
    /// Byte length in the input `&str` consumed by this glyph (e.g. `2` for `->`).
    pub cluster_len: u8,
    /// Pen X coordinate from the start of the line, in 1/256 px.
    pub x_pos: i32,
    /// Horizontal advance in 1/256 px (includes kerning applied with the next glyph).
    pub x_advance: i32,
    /// Horizontal draw offset in 1/256 px.
    pub x_offset: i32,
    /// Vertical draw offset in 1/256 px.
    pub y_offset: i32,
    /// `true` when emitted by programming-ligature substitution.
    pub is_ligature: bool,
}

/// A programming-ligature substitution rule (zero-regex byte-prefix match).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LigatureRule {
    /// Exact ASCII byte sequence to match (e.g. `"->"`).
    pub sequence: &'static str,
    /// Replacement glyph ID.
    pub glyph_id: u16,
    /// Optional explicit advance in 1/256 px; when `None`, sums constituent advances.
    pub advance_fx: Option<i32>,
}

/// Default programming-ligature rules (`->`, `=>`, `!=`, `==`, `<=`, `>=`, `::`).
pub const DEFAULT_PROGRAMMING_LIGATURES: [LigatureRule; 7] = [
    LigatureRule {
        sequence: "->",
        glyph_id: GLYPH_LIG_ARROW,
        advance_fx: None,
    },
    LigatureRule {
        sequence: "=>",
        glyph_id: GLYPH_LIG_FAT_ARROW,
        advance_fx: None,
    },
    LigatureRule {
        sequence: "!=",
        glyph_id: GLYPH_LIG_NOT_EQ,
        advance_fx: None,
    },
    LigatureRule {
        sequence: "==",
        glyph_id: GLYPH_LIG_EQ_EQ,
        advance_fx: None,
    },
    LigatureRule {
        sequence: "<=",
        glyph_id: GLYPH_LIG_LE,
        advance_fx: None,
    },
    LigatureRule {
        sequence: ">=",
        glyph_id: GLYPH_LIG_GE,
        advance_fx: None,
    },
    LigatureRule {
        sequence: "::",
        glyph_id: GLYPH_LIG_DOUBLE_COLON,
        advance_fx: None,
    },
];

/// Pairwise horizontal kerning table keyed by `(left_glyph_id, right_glyph_id)`.
///
/// Adjustments are stored in 1/256 px (negative values pull glyphs closer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KernTable {
    pairs: BTreeMap<(u16, u16), i32>,
}

impl KernTable {
    /// Creates an empty kerning table.
    pub const fn new() -> Self {
        Self {
            pairs: BTreeMap::new(),
        }
    }

    /// Inserts or updates a kerning adjustment (in 1/256 px) for `(left, right)`.
    ///
    /// Passing `0` removes the pair.
    pub fn set(&mut self, left: u16, right: u16, kern_fx: i32) {
        if kern_fx == 0 {
            self.pairs.remove(&(left, right));
        } else {
            self.pairs.insert((left, right), kern_fx);
        }
    }

    /// Returns the kerning adjustment in 1/256 px for `(left, right)`, or `0`.
    #[inline]
    pub fn get(&self, left: u16, right: u16) -> i32 {
        self.pairs.get(&(left, right)).copied().unwrap_or(0)
    }

    /// Number of non-zero kerning pairs stored.
    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    /// Returns `true` when no kerning pairs are stored.
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// Builds a curated Latin ASCII kerning table scaled to `px_size` pixels per em.
    ///
    /// Uses ASCII code points as glyph IDs (matching [`ShaperFast::proportional_default`]).
    /// Kerning values are expressed in thousandths of an em and converted to 1/256 px.
    pub fn default_latin(px_size: u32) -> Self {
        // (left, right, kern_in_milli_em)
        const LATIN_PAIRS: &[(u8, u8, i32)] = &[
            (b'A', b'V', -80),
            (b'V', b'A', -80),
            (b'A', b'W', -60),
            (b'W', b'A', -60),
            (b'A', b'T', -70),
            (b'T', b'A', -70),
            (b'A', b'Y', -80),
            (b'Y', b'A', -80),
            (b'T', b'o', -65),
            (b'T', b'e', -65),
            (b'T', b'a', -65),
            (b'T', b'r', -45),
            (b'T', b'u', -45),
            (b'T', b'w', -45),
            (b'T', b'y', -45),
            (b'W', b'e', -45),
            (b'W', b'a', -45),
            (b'W', b'o', -45),
            (b'V', b'a', -55),
            (b'V', b'e', -55),
            (b'V', b'o', -55),
            (b'Y', b'a', -65),
            (b'Y', b'e', -65),
            (b'Y', b'o', -65),
            (b'L', b'T', -70),
            (b'L', b'V', -65),
            (b'L', b'W', -55),
            (b'L', b'Y', -75),
            (b'P', b'A', -60),
            (b'F', b'A', -65),
            (b'f', b'i', -25),
            (b'f', b'l', -20),
            (b'f', b'f', -15),
            (b'r', b't', -15),
            (b'r', b'n', -10),
        ];

        let mut table = Self::new();
        let em_fx = (px_size as i64).saturating_mul(FX as i64);
        for &(l, r, milli_em) in LATIN_PAIRS {
            let kern_fx = (em_fx * milli_em as i64 / 1000) as i32;
            table.set(l as u16, r as u16, kern_fx);
        }
        table
    }

    /// Extracts pairwise ASCII kerning from a parsed [`Font`] at `size_q6` (1/64 px).
    pub fn from_font_ascii(font: &Font<'_>, size_q6: u32) -> Self {
        let mut table = Self::new();
        let mut gids = [None; 95];
        for b in 0x20u8..=0x7Eu8 {
            gids[(b - 0x20) as usize] = font.glyph(b as u32);
        }
        for &left in gids.iter().flatten() {
            for &right in gids.iter().flatten() {
                let k = font.kerning(left, right, size_q6);
                if k != 0 {
                    table.set(left.0, right.0, k);
                }
            }
        }
        table
    }
}

/// Line-wrapping strategy for [`ShaperFast::wrap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WrapMode {
    /// Break at ASCII whitespace boundaries; falls back to character break if a single
    /// word exceeds `max_width_fx`.
    WordBoundary,
    /// Greedy character/glyph-level wrapping at `max_width_fx`.
    Greedy,
}

/// Metrics for a single wrapped line in [`WrappedText`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineMetrics {
    /// Starting byte offset in the source string.
    pub byte_start: usize,
    /// Exclusive ending byte offset in the source string (excluding trailing `\n`).
    pub byte_end: usize,
    /// Starting index in [`WrappedText::glyphs`].
    pub glyph_start: usize,
    /// Exclusive ending index in [`WrappedText::glyphs`].
    pub glyph_end: usize,
    /// Total advance width of this line in 1/256 px.
    pub width_fx: i32,
    /// Vertical offset of this line from the top of the text block, in 1/256 px.
    pub y_offset_fx: i32,
    /// `true` if the line ended at an explicit `\n` newline.
    pub hard_break: bool,
}

/// Output of [`ShaperFast::wrap`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrappedText {
    pub glyphs: Vec<ShapedGlyph>,
    pub lines: Vec<LineMetrics>,
    /// Maximum `width_fx` across all wrapped lines, in 1/256 px.
    pub max_line_width_fx: i32,
    /// Total height (`lines.len() * line_height_fx`), in 1/256 px.
    pub total_height_fx: i32,
    /// Line height used during wrapping, in 1/256 px.
    pub line_height_fx: i32,
}

/// Fast Latin/ASCII + programming-ligature shaper and line wrapper.
#[derive(Clone, Debug)]
pub struct ShaperFast {
    /// O(1) direct-indexed ASCII glyph metrics (`0..128`).
    ascii: [AsciiGlyphMetric; 128],
    /// Fallback advance in 1/256 px for non-ASCII scalars.
    fallback_advance_fx: i32,
    /// Line height in 1/256 px.
    line_height_fx: i32,
    /// Pairwise kerning table.
    kern: KernTable,
    /// Whether programming ligatures are substituted during shaping.
    ligatures_enabled: bool,
    /// Registered ligature rules (kept sorted longest-sequence-first).
    ligatures: Vec<LigatureRule>,
}

impl ShaperFast {
    /// Creates a monospace shaper with constant `cell_advance_fx` and `line_height_fx`
    /// (both in 1/256 px). Works without bundled font data (`--no-default-features`).
    pub fn monospace(cell_advance_fx: i32, line_height_fx: i32) -> Self {
        let mut ascii = [AsciiGlyphMetric::default(); 128];
        for b in 0x20u8..=0x7Eu8 {
            ascii[b as usize] = AsciiGlyphMetric {
                glyph_id: b as u16,
                x_advance: cell_advance_fx,
            };
        }
        // Tab advances 4 cells by default.
        ascii[b'\t' as usize] = AsciiGlyphMetric {
            glyph_id: b' ' as u16,
            x_advance: cell_advance_fx.saturating_mul(4),
        };
        Self {
            ascii,
            fallback_advance_fx: cell_advance_fx,
            line_height_fx: line_height_fx.max(FX),
            kern: KernTable::new(),
            ligatures_enabled: false,
            ligatures: DEFAULT_PROGRAMMING_LIGATURES.to_vec(),
        }
    }

    /// Creates a proportional Latin shaper with realistic ASCII glyph widths and
    /// [`KernTable::default_latin`] scaled to `px_size` pixels per em.
    pub fn proportional_default(px_size: u32) -> Self {
        let em_fx = (px_size.max(1) as i64) * FX as i64;
        let scale = |milli_em: i64| (em_fx * milli_em / 1000) as i32;

        let mut ascii = [AsciiGlyphMetric::default(); 128];
        for b in 0x20u8..=0x7Eu8 {
            let milli = match b {
                b' ' => 280,
                b'!' | b'|' | b'i' | b'l' | b'.' | b',' | b':' | b';' | b'\'' => 280,
                b'I' | b'j' | b'f' | b'r' | b't' | b'(' | b')' | b'[' | b']' => 360,
                b'M' | b'W' | b'@' | b'%' => 840,
                b'm' | b'w' => 780,
                b'A'..=Z_UPPER => 660,
                _ => 540,
            };
            ascii[b as usize] = AsciiGlyphMetric {
                glyph_id: b as u16,
                x_advance: scale(milli),
            };
        }
        ascii[b'\t' as usize] = AsciiGlyphMetric {
            glyph_id: b' ' as u16,
            x_advance: scale(280) * 4,
        };

        Self {
            ascii,
            fallback_advance_fx: scale(600),
            line_height_fx: scale(1250).max(FX),
            kern: KernTable::default_latin(px_size.max(1)),
            ligatures_enabled: false,
            ligatures: DEFAULT_PROGRAMMING_LIGATURES.to_vec(),
        }
    }

    /// Creates a shaper populated directly from a parsed [`Font`] at `size_q6` (1/64 px).
    pub fn from_font(font: &Font<'_>, size_q6: u32) -> Self {
        let mut ascii = [AsciiGlyphMetric::default(); 128];
        for b in 0x20u8..=0x7Eu8 {
            let gid = font.glyph(b as u32).unwrap_or(GlyphId(0));
            let adv = font.advance(gid, size_q6);
            ascii[b as usize] = AsciiGlyphMetric {
                glyph_id: gid.0,
                x_advance: adv,
            };
        }
        let space_adv = ascii[b' ' as usize].x_advance.max(FX);
        ascii[b'\t' as usize] = AsciiGlyphMetric {
            glyph_id: ascii[b' ' as usize].glyph_id,
            x_advance: space_adv.saturating_mul(4),
        };
        let asc = font.ascender(size_q6);
        let desc = font.descender(size_q6);
        let line_height_fx = (asc - desc).max((size_q6 as i32 * 4).max(FX));
        let fallback_advance_fx = ascii[b'M' as usize].x_advance.max(space_adv);

        Self {
            ascii,
            fallback_advance_fx,
            line_height_fx,
            kern: KernTable::from_font_ascii(font, size_q6),
            ligatures_enabled: false,
            ligatures: DEFAULT_PROGRAMMING_LIGATURES.to_vec(),
        }
    }

    /// Builder-style toggle for programming-ligature substitution.
    pub fn with_ligatures(mut self, enabled: bool) -> Self {
        self.ligatures_enabled = enabled;
        self
    }

    /// Enables or disables programming-ligature substitution.
    pub fn set_ligatures(&mut self, enabled: bool) {
        self.ligatures_enabled = enabled;
    }

    /// Returns whether programming-ligature substitution is currently enabled.
    pub const fn ligatures_enabled(&self) -> bool {
        self.ligatures_enabled
    }

    /// Replaces the kerning table.
    pub fn with_kern_table(mut self, kern: KernTable) -> Self {
        self.kern = kern;
        self
    }

    /// Shared reference to the active [`KernTable`].
    pub const fn kern_table(&self) -> &KernTable {
        &self.kern
    }

    /// Mutable reference to the active [`KernTable`].
    pub fn kern_table_mut(&mut self) -> &mut KernTable {
        &mut self.kern
    }

    /// Registers a custom ligature rule (or overrides an existing sequence).
    ///
    /// Rules are kept sorted longest-sequence-first so multi-char operators
    /// match greedily without backtracking or regexes.
    pub fn add_ligature(&mut self, rule: LigatureRule) {
        if rule.sequence.is_empty() {
            return;
        }
        if let Some(existing) = self
            .ligatures
            .iter_mut()
            .find(|r| r.sequence == rule.sequence)
        {
            *existing = rule;
        } else {
            self.ligatures.push(rule);
        }
        self.ligatures
            .sort_by(|a, b| b.sequence.len().cmp(&a.sequence.len()));
    }

    /// Configured line height in 1/256 px.
    pub const fn line_height_fx(&self) -> i32 {
        self.line_height_fx
    }

    /// O(1) lookup of an ASCII byte's glyph metric.
    #[inline]
    pub fn ascii_metric(&self, byte: u8) -> Option<AsciiGlyphMetric> {
        if (byte as usize) < 128 {
            Some(self.ascii[byte as usize])
        } else {
            None
        }
    }

    /// Shapes a single run of text into a newly allocated `Vec<ShapedGlyph>`.
    pub fn shape(&self, text: &str) -> Vec<ShapedGlyph> {
        let mut out = Vec::with_capacity(text.len());
        self.shape_into(text, &mut out);
        out
    }

    /// Appends shaped glyphs for `text` into `out` and returns the total advance
    /// width in 1/256 px.
    pub fn shape_into(&self, text: &str, out: &mut Vec<ShapedGlyph>) -> i32 {
        self.shape_segment_into(text, 0, out)
    }

    /// Returns the total advance width of `text` in 1/256 px without allocating.
    pub fn measure_width(&self, text: &str) -> i32 {
        let bytes = text.as_bytes();
        let mut i = 0usize;
        let mut pen_x = 0i32;
        let mut prev_gid: Option<u16> = None;

        while i < bytes.len() {
            let (gid, adv, step, _is_lig) = self.next_token(text, i);
            if let Some(prev) = prev_gid {
                pen_x = pen_x.saturating_add(self.kern.get(prev, gid));
            }
            pen_x = pen_x.saturating_add(adv);
            prev_gid = Some(gid);
            i += step;
        }
        pen_x
    }

    /// Wraps `text` to `max_width_fx` (in 1/256 px) using `mode` and returns
    /// positioned glyphs plus per-line [`LineMetrics`].
    pub fn wrap(&self, text: &str, max_width_fx: i32, mode: WrapMode) -> WrappedText {
        let mut glyphs = Vec::with_capacity(text.len());
        let mut lines = Vec::new();
        let mut max_line_width_fx = 0i32;

        if text.is_empty() {
            return WrappedText {
                glyphs,
                lines,
                max_line_width_fx: 0,
                total_height_fx: 0,
                line_height_fx: self.line_height_fx,
            };
        }

        let limit = max_width_fx.max(1);
        let bytes = text.as_bytes();
        let mut para_start = 0usize;

        loop {
            // Find next explicit '\n'.
            let mut para_end = para_start;
            while para_end < bytes.len() && bytes[para_end] != b'\n' {
                para_end += 1;
            }
            let has_newline = para_end < bytes.len();
            let para = &text[para_start..para_end];

            self.wrap_paragraph(
                para,
                para_start,
                has_newline,
                limit,
                mode,
                &mut glyphs,
                &mut lines,
                &mut max_line_width_fx,
            );

            if !has_newline {
                break;
            }
            para_start = para_end + 1;
            // Trailing newline produces a final empty line.
            if para_start == bytes.len() {
                let y_offset_fx = (lines.len() as i32).saturating_mul(self.line_height_fx);
                let g_idx = glyphs.len();
                lines.push(LineMetrics {
                    byte_start: para_start,
                    byte_end: para_start,
                    glyph_start: g_idx,
                    glyph_end: g_idx,
                    width_fx: 0,
                    y_offset_fx,
                    hard_break: false,
                });
                break;
            }
        }

        let total_height_fx = (lines.len() as i32).saturating_mul(self.line_height_fx);
        WrappedText {
            glyphs,
            lines,
            max_line_width_fx,
            total_height_fx,
            line_height_fx: self.line_height_fx,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn wrap_paragraph(
        &self,
        para: &str,
        para_offset: usize,
        ends_with_newline: bool,
        limit: i32,
        mode: WrapMode,
        glyphs: &mut Vec<ShapedGlyph>,
        lines: &mut Vec<LineMetrics>,
        max_line_width_fx: &mut i32,
    ) {
        if para.is_empty() {
            let y_offset_fx = (lines.len() as i32).saturating_mul(self.line_height_fx);
            let g_idx = glyphs.len();
            lines.push(LineMetrics {
                byte_start: para_offset,
                byte_end: para_offset,
                glyph_start: g_idx,
                glyph_end: g_idx,
                width_fx: 0,
                y_offset_fx,
                hard_break: ends_with_newline,
            });
            return;
        }

        let bytes = para.as_bytes();
        let mut line_start = 0usize;

        while line_start < bytes.len() {
            let mut cursor = line_start;
            let mut pen_x = 0i32;
            let mut prev_gid: Option<u16> = None;
            // For WordBoundary: (end_of_line_before_ws, start_of_next_line_after_ws)
            let mut last_break: Option<(usize, usize)> = None;
            let mut broke_soft = false;

            while cursor < bytes.len() {
                let b = bytes[cursor];
                let (gid, adv, step, _is_lig) = self.next_token(para, cursor);
                let kern = prev_gid.map_or(0, |p| self.kern.get(p, gid));
                let next_x = pen_x.saturating_add(kern).saturating_add(adv);

                if next_x > limit && cursor > line_start {
                    match mode {
                        WrapMode::WordBoundary => {
                            // If the overflowing character itself is whitespace, break cleanly
                            // right before this whitespace run so the preceding word stays on
                            // the current line.
                            if b == b' ' || b == b'\t' {
                                let mut seg_end = cursor;
                                while seg_end > line_start
                                    && (bytes[seg_end - 1] == b' ' || bytes[seg_end - 1] == b'\t')
                                {
                                    seg_end -= 1;
                                }
                                let mut next_start = cursor + step;
                                while next_start < bytes.len()
                                    && (bytes[next_start] == b' ' || bytes[next_start] == b'\t')
                                {
                                    next_start += 1;
                                }
                                self.emit_line(
                                    para,
                                    para_offset,
                                    line_start,
                                    seg_end,
                                    false,
                                    glyphs,
                                    lines,
                                    max_line_width_fx,
                                );
                                line_start = next_start;
                                broke_soft = true;
                                break;
                            }
                            if let Some((seg_end, next_start)) = last_break {
                                self.emit_line(
                                    para,
                                    para_offset,
                                    line_start,
                                    seg_end,
                                    false,
                                    glyphs,
                                    lines,
                                    max_line_width_fx,
                                );
                                line_start = next_start;
                                broke_soft = true;
                                break;
                            }
                            // Single word wider than limit -> fall back to char-level break.
                            self.emit_line(
                                para,
                                para_offset,
                                line_start,
                                cursor,
                                false,
                                glyphs,
                                lines,
                                max_line_width_fx,
                            );
                            line_start = cursor;
                            broke_soft = true;
                            break;
                        }
                        WrapMode::Greedy => {
                            self.emit_line(
                                para,
                                para_offset,
                                line_start,
                                cursor,
                                false,
                                glyphs,
                                lines,
                                max_line_width_fx,
                            );
                            line_start = cursor;
                            broke_soft = true;
                            break;
                        }
                    }
                }

                // Track whitespace break opportunity for WordBoundary.
                if mode == WrapMode::WordBoundary && (b == b' ' || b == b'\t') {
                    // Trim trailing spaces from the break point.
                    let mut seg_end = cursor;
                    while seg_end > line_start
                        && (bytes[seg_end - 1] == b' ' || bytes[seg_end - 1] == b'\t')
                    {
                        seg_end -= 1;
                    }
                    let mut next_start = cursor + step;
                    while next_start < bytes.len()
                        && (bytes[next_start] == b' ' || bytes[next_start] == b'\t')
                    {
                        next_start += 1;
                    }
                    if seg_end > line_start {
                        last_break = Some((seg_end, next_start));
                    }
                }

                pen_x = next_x;
                prev_gid = Some(gid);
                cursor += step;
            }

            if !broke_soft {
                self.emit_line(
                    para,
                    para_offset,
                    line_start,
                    bytes.len(),
                    ends_with_newline,
                    glyphs,
                    lines,
                    max_line_width_fx,
                );
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_line(
        &self,
        para: &str,
        para_offset: usize,
        seg_start: usize,
        seg_end: usize,
        hard_break: bool,
        glyphs: &mut Vec<ShapedGlyph>,
        lines: &mut Vec<LineMetrics>,
        max_line_width_fx: &mut i32,
    ) {
        let glyph_start = glyphs.len();
        let seg = &para[seg_start..seg_end];
        let width_fx = self.shape_segment_into(seg, para_offset + seg_start, glyphs);
        let glyph_end = glyphs.len();
        let y_offset_fx = (lines.len() as i32).saturating_mul(self.line_height_fx);
        if width_fx > *max_line_width_fx {
            *max_line_width_fx = width_fx;
        }
        lines.push(LineMetrics {
            byte_start: para_offset + seg_start,
            byte_end: para_offset + seg_end,
            glyph_start,
            glyph_end,
            width_fx,
            y_offset_fx,
            hard_break,
        });
    }

    fn shape_segment_into(
        &self,
        seg: &str,
        base_cluster: usize,
        out: &mut Vec<ShapedGlyph>,
    ) -> i32 {
        let bytes = seg.as_bytes();
        let mut i = 0usize;
        let mut pen_x = 0i32;

        while i < bytes.len() {
            let (gid, adv, step, is_ligature) = self.next_token(seg, i);
            if let Some(prev) = out.last_mut() {
                // Only kern against glyphs on the same line (skip if this is the first glyph of the segment).
                if i > 0 {
                    let k = self.kern.get(prev.glyph_id, gid);
                    if k != 0 {
                        prev.x_advance = prev.x_advance.saturating_add(k);
                        pen_x = pen_x.saturating_add(k);
                    }
                }
            }
            out.push(ShapedGlyph {
                glyph_id: gid,
                cluster: (base_cluster + i) as u32,
                cluster_len: step.min(u8::MAX as usize) as u8,
                x_pos: pen_x,
                x_advance: adv,
                x_offset: 0,
                y_offset: 0,
                is_ligature,
            });
            pen_x = pen_x.saturating_add(adv);
            i += step;
        }

        pen_x
    }

    /// Returns `(glyph_id, x_advance_fx, byte_len, is_ligature)` for the token at `pos`.
    #[inline]
    fn next_token(&self, text: &str, pos: usize) -> (u16, i32, usize, bool) {
        let rest = &text[pos..];
        let b = rest.as_bytes()[0];

        // 1. Optional programming-ligature longest-prefix check (ASCII punctuation fast filter).
        if self.ligatures_enabled && b.is_ascii_punctuation() {
            for rule in &self.ligatures {
                if rest.starts_with(rule.sequence) {
                    let adv = rule.advance_fx.unwrap_or_else(|| {
                        rule.sequence
                            .as_bytes()
                            .iter()
                            .map(|&ch| {
                                if (ch as usize) < 128 {
                                    self.ascii[ch as usize].x_advance
                                } else {
                                    self.fallback_advance_fx
                                }
                            })
                            .fold(0i32, i32::saturating_add)
                    });
                    return (rule.glyph_id, adv, rule.sequence.len(), true);
                }
            }
        }

        // 2. O(1) ASCII fast path.
        if b < 128 {
            let m = self.ascii[b as usize];
            return (m.glyph_id, m.x_advance, 1, false);
        }

        // 3. Non-ASCII UTF-8 fallback.
        let ch = rest.chars().next().unwrap_or('\u{FFFD}');
        let gid = u16::try_from(ch as u32).unwrap_or(0);
        (gid, self.fallback_advance_fx, ch.len_utf8(), false)
    }
}

const Z_UPPER: u8 = b'Z';

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_fast_path_shapes_and_measures_accurately() {
        let cell = 8 * FX;
        let shaper = ShaperFast::monospace(cell, 16 * FX);
        let glyphs = shaper.shape("Hello");
        assert_eq!(glyphs.len(), 5);
        for (idx, g) in glyphs.iter().enumerate() {
            assert_eq!(g.cluster, idx as u32);
            assert_eq!(g.cluster_len, 1);
            assert_eq!(g.x_pos, idx as i32 * cell);
            assert_eq!(g.x_advance, cell);
            assert!(!g.is_ligature);
        }
        assert_eq!(shaper.measure_width("Hello"), 5 * cell);
    }

    #[test]
    fn pairwise_kerning_adjusts_advances_for_latin_pairs() {
        let shaper = ShaperFast::proportional_default(16);
        let unkerned = shaper.clone().with_kern_table(KernTable::new());

        for pair in ["AV", "To", "We", "fi", "VA", "LT"] {
            let w_kerned = shaper.measure_width(pair);
            let w_plain = unkerned.measure_width(pair);
            assert!(
                w_kerned < w_plain,
                "expected negative kerning for {:?}: kerned={} plain={}",
                pair,
                w_kerned,
                w_plain
            );

            let shaped = shaper.shape(pair);
            assert_eq!(shaped.len(), 2);
            let b = pair.as_bytes();
            let k = shaper.kern_table().get(b[0] as u16, b[1] as u16);
            assert!(k < 0);
            assert_eq!(
                shaped[1].x_pos,
                shaper.ascii_metric(b[0]).unwrap().x_advance + k
            );
            assert_eq!(shaped[0].x_advance, shaped[1].x_pos);
        }
    }

    #[test]
    fn programming_ligatures_substitute_when_enabled_and_preserve_monospace_width() {
        let cell = 10 * FX;
        let shaper_off = ShaperFast::monospace(cell, 18 * FX);
        let shaper_on = shaper_off.clone().with_ligatures(true);

        let src = "a -> b => c != d == e <= f >= g :: h";
        let plain = shaper_off.shape(src);
        let lig = shaper_on.shape(src);

        // 7 two-char ligatures collapse 7 pairs -> 7 fewer glyphs.
        assert_eq!(plain.len() - lig.len(), 7);
        // Total advance width stays identical to the monospace grid!
        assert_eq!(shaper_on.measure_width(src), shaper_off.measure_width(src));

        let lig_ids: Vec<u16> = lig
            .iter()
            .filter(|g| g.is_ligature)
            .map(|g| g.glyph_id)
            .collect();
        assert_eq!(
            lig_ids,
            alloc::vec![
                GLYPH_LIG_ARROW,
                GLYPH_LIG_FAT_ARROW,
                GLYPH_LIG_NOT_EQ,
                GLYPH_LIG_EQ_EQ,
                GLYPH_LIG_LE,
                GLYPH_LIG_GE,
                GLYPH_LIG_DOUBLE_COLON,
            ]
        );
        for g in lig.iter().filter(|g| g.is_ligature) {
            assert_eq!(g.cluster_len, 2);
            assert_eq!(g.x_advance, 2 * cell);
        }
    }

    #[test]
    fn word_boundary_and_greedy_wrapping_produce_exact_line_metrics() {
        let cell = 10 * FX;
        let line_h = 20 * FX;
        let shaper = ShaperFast::monospace(cell, line_h);
        let text = "hello world foo bar";

        // Max width = 11 cells (110 px): "hello world" fits (11 chars), "foo bar" fits (7 chars).
        let wrapped = shaper.wrap(text, 11 * cell, WrapMode::WordBoundary);
        assert_eq!(wrapped.lines.len(), 2);
        assert_eq!(&text[wrapped.lines[0].byte_start..wrapped.lines[0].byte_end], "hello world");
        assert_eq!(&text[wrapped.lines[1].byte_start..wrapped.lines[1].byte_end], "foo bar");
        assert_eq!(wrapped.lines[0].width_fx, 11 * cell);
        assert_eq!(wrapped.lines[1].width_fx, 7 * cell);
        assert_eq!(wrapped.lines[0].y_offset_fx, 0);
        assert_eq!(wrapped.lines[1].y_offset_fx, line_h);
        assert_eq!(wrapped.max_line_width_fx, 11 * cell);
        assert_eq!(wrapped.total_height_fx, 2 * line_h);

        // Each line's glyphs start at x_pos == 0.
        assert_eq!(wrapped.glyphs[wrapped.lines[0].glyph_start].x_pos, 0);
        assert_eq!(wrapped.glyphs[wrapped.lines[1].glyph_start].x_pos, 0);

        // Tighter width (8 cells): breaks cleanly at word boundaries.
        let tight = shaper.wrap(text, 8 * cell, WrapMode::WordBoundary);
        let tight_strs: Vec<&str> = tight
            .lines
            .iter()
            .map(|l| &text[l.byte_start..l.byte_end])
            .collect();
        assert_eq!(tight_strs, alloc::vec!["hello", "world", "foo bar"]);

        // Greedy wrap at 6 cells splits mid-word.
        let greedy = shaper.wrap("abcdefghij", 6 * cell, WrapMode::Greedy);
        let greedy_strs: Vec<&str> = greedy
            .lines
            .iter()
            .map(|l| &"abcdefghij"[l.byte_start..l.byte_end])
            .collect();
        assert_eq!(greedy_strs, alloc::vec!["abcdef", "ghij"]);

        // Hard newlines are preserved.
        let multi = shaper.wrap("one\ntwo\n", 40 * cell, WrapMode::WordBoundary);
        assert_eq!(multi.lines.len(), 3);
        assert!(multi.lines[0].hard_break);
        assert!(multi.lines[1].hard_break);
        assert!(!multi.lines[2].hard_break);
        assert_eq!(multi.lines[2].width_fx, 0);
    }

    #[test]
    fn custom_longest_match_ligature_and_oversized_word_and_utf8_clusters() {
        let cell = 8 * FX;
        let mut shaper = ShaperFast::monospace(cell, 16 * FX).with_ligatures(true);
        shaper.add_ligature(LigatureRule {
            sequence: "===",
            glyph_id: 0xF100,
            advance_fx: None,
        });

        let glyphs = shaper.shape("a === b == c");
        let ligs: Vec<(u16, u8)> = glyphs
            .iter()
            .filter(|g| g.is_ligature)
            .map(|g| (g.glyph_id, g.cluster_len))
            .collect();
        assert_eq!(ligs, alloc::vec![(0xF100, 3), (GLYPH_LIG_EQ_EQ, 2)]);

        // Oversized single word falls back to character-level break without looping.
        let wrapped = shaper.wrap("supercalifragilistic", 5 * cell, WrapMode::WordBoundary);
        assert_eq!(wrapped.lines.len(), 4);
        for l in &wrapped.lines {
            assert!(l.width_fx <= 5 * cell);
        }

        // Non-ASCII UTF-8 bytes preserve exact byte cluster offsets.
        let utf8 = "aé->b";
        let g = shaper.shape(utf8);
        assert_eq!(g.len(), 4); // 'a' (1), 'é' (2), "->" (2), 'b' (1)
        assert_eq!(g[0].cluster, 0);
        assert_eq!(g[1].cluster, 1);
        assert_eq!(g[1].cluster_len, 2);
        assert_eq!(g[2].cluster, 3);
        assert_eq!(g[2].cluster_len, 2);
        assert!(g[2].is_ligature);
        assert_eq!(g[3].cluster, 5);
    }

    #[cfg(feature = "bundled-fonts")]
    #[test]
    fn from_font_shapes_geist_sans_with_real_kerning() {
        let font = Font::new(crate::GEIST_SANS).expect("parse Geist Sans");
        let shaper = ShaperFast::from_font(&font, 16 * 64);
        assert!(!shaper.kern_table().is_empty(), "Geist Sans has ASCII kerning pairs");
        let glyphs = shaper.shape("AVATAR To We");
        assert_eq!(glyphs.len(), 12);
        assert!(shaper.measure_width("AVATAR To We") > 0);
    }
}
