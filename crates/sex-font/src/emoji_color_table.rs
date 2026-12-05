// SPDX-License-Identifier: GPL-3.0-only
//! OpenType `COLR` v0 + `CPAL` v0 color glyph tables, emoji sequence clustering,
//! and layered RGBA8 compositing.
//!
//! Pure-Rust `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` implementation:
//! - [`CpalTable`]: strict bounds-checked parser for OpenType `CPAL` v0 palettes
//!   (converting big-endian BGRA records to [`Rgba8`]).
//! - [`ColrTable`]: strict bounds-checked parser for OpenType `COLR` v0 base glyph
//!   and [`ColorLayer`] records, including `0xFFFF` foreground palette entries.
//! - [`EmojiSequenceResolver`]: clusters ZWJ sequences, Fitzpatrick skin-tone
//!   modifiers (`U+1F3FB..=U+1F3FF`), variation selectors (`U+FE0F`/`U+FE0E`),
//!   and regional indicator flag pairs (`U+1F1E6..=U+1F1FF`).
//! - [`composite_color_layers`]: integer-only Porter-Duff source-over compositor
//!   for combining per-layer `R8` coverage bitmaps and [`Rgba8`] palette colors
//!   into an `RGBA8` pixel buffer.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::ops::Range;

/// OpenType `COLR` v0 special palette index indicating the caller's foreground color.
pub const PALETTE_FOREGROUND: u16 = 0xFFFF;

/// Straight-alpha 8-bit RGBA color.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba8 {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const BLACK: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    };
    pub const WHITE: Self = Self {
        r: 255,
        g: 255,
        b: 255,
        a: 255,
    };

    /// Creates a new [`Rgba8`] color.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Converts an OpenType `CPAL` BGRA record into [`Rgba8`].
    #[inline]
    pub const fn from_bgra(b: u8, g: u8, r: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

/// Errors returned when parsing `CPAL`/`COLR` tables or compositing color layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorTableError {
    /// Input buffer ended before the required header or record array completed.
    Truncated,
    /// Table version is not supported by this v0 parser.
    UnsupportedVersion(u16),
    /// Header counts or offsets are invalid or overflowed.
    InvalidHeader,
    /// A palette record index or base-glyph layer range exceeds the table bounds.
    OutOfBoundsIndex,
    /// A coverage or output RGBA8 buffer is too small for `width * height`.
    BufferTooSmall,
}

#[inline]
fn read_u16_be(data: &[u8], offset: usize) -> Result<u16, ColorTableError> {
    let end = offset.checked_add(2).ok_or(ColorTableError::Truncated)?;
    let slice = data.get(offset..end).ok_or(ColorTableError::Truncated)?;
    Ok(u16::from_be_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_be(data: &[u8], offset: usize) -> Result<u32, ColorTableError> {
    let end = offset.checked_add(4).ok_or(ColorTableError::Truncated)?;
    let slice = data.get(offset..end).ok_or(ColorTableError::Truncated)?;
    Ok(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parsed OpenType `CPAL` v0 color palette table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpalTable {
    num_palette_entries: u16,
    palette_starts: Vec<u16>,
    colors: Vec<Rgba8>,
}

impl CpalTable {
    /// Parses a raw OpenType `CPAL` v0 table with strict bounds validation.
    pub fn parse(data: &[u8]) -> Result<Self, ColorTableError> {
        if data.len() < 12 {
            return Err(ColorTableError::Truncated);
        }
        let version = read_u16_be(data, 0)?;
        if version != 0 {
            return Err(ColorTableError::UnsupportedVersion(version));
        }

        let num_palette_entries = read_u16_be(data, 2)?;
        let num_palettes = read_u16_be(data, 4)?;
        let num_color_records = read_u16_be(data, 6)?;
        let color_records_offset = read_u32_be(data, 8)? as usize;

        if num_palette_entries == 0 || num_palettes == 0 {
            return Err(ColorTableError::InvalidHeader);
        }

        let indices_bytes = (num_palettes as usize)
            .checked_mul(2)
            .ok_or(ColorTableError::InvalidHeader)?;
        let indices_end = 12usize
            .checked_add(indices_bytes)
            .ok_or(ColorTableError::InvalidHeader)?;
        if indices_end > data.len() {
            return Err(ColorTableError::Truncated);
        }

        let records_bytes = (num_color_records as usize)
            .checked_mul(4)
            .ok_or(ColorTableError::InvalidHeader)?;
        let records_end = color_records_offset
            .checked_add(records_bytes)
            .ok_or(ColorTableError::InvalidHeader)?;
        if records_end > data.len() {
            return Err(ColorTableError::Truncated);
        }

        let mut palette_starts = Vec::with_capacity(num_palettes as usize);
        for p in 0..(num_palettes as usize) {
            let start = read_u16_be(data, 12 + p * 2)?;
            let end_idx = (start as usize)
                .checked_add(num_palette_entries as usize)
                .ok_or(ColorTableError::OutOfBoundsIndex)?;
            if end_idx > num_color_records as usize {
                return Err(ColorTableError::OutOfBoundsIndex);
            }
            palette_starts.push(start);
        }

        let mut colors = Vec::with_capacity(num_color_records as usize);
        for i in 0..(num_color_records as usize) {
            let off = color_records_offset + i * 4;
            colors.push(Rgba8::from_bgra(
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ));
        }

        Ok(Self {
            num_palette_entries,
            palette_starts,
            colors,
        })
    }

    /// Number of palettes in the table.
    #[inline]
    pub fn num_palettes(&self) -> u16 {
        self.palette_starts.len() as u16
    }

    /// Number of color entries in each palette.
    #[inline]
    pub const fn num_palette_entries(&self) -> u16 {
        self.num_palette_entries
    }

    /// Returns the slice of [`Rgba8`] entries for `palette_index`.
    pub fn palette(&self, palette_index: u16) -> Option<&[Rgba8]> {
        let start = *self.palette_starts.get(palette_index as usize)? as usize;
        let end = start + self.num_palette_entries as usize;
        self.colors.get(start..end)
    }

    /// Looks up color `entry_index` within `palette_index`.
    pub fn color(&self, palette_index: u16, entry_index: u16) -> Option<Rgba8> {
        self.palette(palette_index)?
            .get(entry_index as usize)
            .copied()
    }
}

/// A single `COLR` v0 layer record referencing a glyph outline and a `CPAL` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ColorLayer {
    /// Glyph ID of the outline to rasterize for this layer.
    pub glyph_id: u16,
    /// Index into the active `CPAL` palette, or [`PALETTE_FOREGROUND`] (`0xFFFF`).
    pub palette_index: u16,
}

/// A [`ColorLayer`] whose palette index has been resolved to a concrete [`Rgba8`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedColorLayer {
    pub glyph_id: u16,
    pub color: Rgba8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BaseGlyphRecord {
    glyph_id: u16,
    first_layer_index: u16,
    num_layers: u16,
}

/// Parsed OpenType `COLR` v0 color glyph table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColrTable {
    base_glyphs: Vec<BaseGlyphRecord>,
    layers: Vec<ColorLayer>,
}

impl ColrTable {
    /// Parses a raw OpenType `COLR` v0 table with strict bounds validation.
    pub fn parse(data: &[u8]) -> Result<Self, ColorTableError> {
        if data.len() < 14 {
            return Err(ColorTableError::Truncated);
        }
        let version = read_u16_be(data, 0)?;
        if version != 0 {
            return Err(ColorTableError::UnsupportedVersion(version));
        }

        let num_base_glyphs = read_u16_be(data, 2)? as usize;
        let base_glyphs_offset = read_u32_be(data, 4)? as usize;
        let layers_offset = read_u32_be(data, 8)? as usize;
        let num_layers = read_u16_be(data, 12)? as usize;

        let base_bytes = num_base_glyphs
            .checked_mul(6)
            .ok_or(ColorTableError::InvalidHeader)?;
        let base_end = base_glyphs_offset
            .checked_add(base_bytes)
            .ok_or(ColorTableError::InvalidHeader)?;
        if base_end > data.len() {
            return Err(ColorTableError::Truncated);
        }

        let layer_bytes = num_layers
            .checked_mul(4)
            .ok_or(ColorTableError::InvalidHeader)?;
        let layer_end = layers_offset
            .checked_add(layer_bytes)
            .ok_or(ColorTableError::InvalidHeader)?;
        if layer_end > data.len() {
            return Err(ColorTableError::Truncated);
        }

        let mut base_glyphs = Vec::with_capacity(num_base_glyphs);
        for i in 0..num_base_glyphs {
            let off = base_glyphs_offset + i * 6;
            let glyph_id = read_u16_be(data, off)?;
            let first_layer_index = read_u16_be(data, off + 2)?;
            let count = read_u16_be(data, off + 4)?;
            let end_idx = (first_layer_index as usize)
                .checked_add(count as usize)
                .ok_or(ColorTableError::OutOfBoundsIndex)?;
            if end_idx > num_layers {
                return Err(ColorTableError::OutOfBoundsIndex);
            }
            base_glyphs.push(BaseGlyphRecord {
                glyph_id,
                first_layer_index,
                num_layers: count,
            });
        }
        // Ensure sorted by glyph_id for O(log N) lookup even if a font left records unsorted.
        base_glyphs.sort_unstable_by_key(|rec| rec.glyph_id);

        let mut layers = Vec::with_capacity(num_layers);
        for i in 0..num_layers {
            let off = layers_offset + i * 4;
            let glyph_id = read_u16_be(data, off)?;
            let palette_index = read_u16_be(data, off + 2)?;
            layers.push(ColorLayer {
                glyph_id,
                palette_index,
            });
        }

        Ok(Self {
            base_glyphs,
            layers,
        })
    }

    /// Total number of base color glyphs in this table.
    #[inline]
    pub fn num_base_glyphs(&self) -> usize {
        self.base_glyphs.len()
    }

    /// Total number of layer records in this table.
    #[inline]
    pub fn num_layers(&self) -> usize {
        self.layers.len()
    }

    /// Returns the bottom-to-top [`ColorLayer`] slice for `glyph_id`, if present.
    pub fn layers_for_glyph(&self, glyph_id: u16) -> Option<&[ColorLayer]> {
        let idx = self
            .base_glyphs
            .binary_search_by_key(&glyph_id, |r| r.glyph_id)
            .ok()?;
        let rec = self.base_glyphs[idx];
        let start = rec.first_layer_index as usize;
        let end = start + rec.num_layers as usize;
        self.layers.get(start..end)
    }

    /// Resolves all layers of `glyph_id` against `cpal` palette `palette_index`,
    /// substituting `foreground` whenever a layer uses [`PALETTE_FOREGROUND`].
    pub fn resolve_glyph(
        &self,
        glyph_id: u16,
        cpal: &CpalTable,
        palette_index: u16,
        foreground: Rgba8,
    ) -> Option<Vec<ResolvedColorLayer>> {
        let raw_layers = self.layers_for_glyph(glyph_id)?;
        let mut resolved = Vec::with_capacity(raw_layers.len());
        for layer in raw_layers {
            let color = if layer.palette_index == PALETTE_FOREGROUND {
                foreground
            } else {
                cpal.color(palette_index, layer.palette_index)?
            };
            resolved.push(ResolvedColorLayer {
                glyph_id: layer.glyph_id,
                color,
            });
        }
        Some(resolved)
    }
}

/// Blends straight-alpha `src` over `dst` using integer-only Porter-Duff source-over.
#[inline]
pub const fn blend_src_over(dst: Rgba8, src: Rgba8) -> Rgba8 {
    if src.a == 0 {
        return dst;
    }
    if src.a == 255 || dst.a == 0 {
        return src;
    }

    let sa = src.a as u32;
    let da = dst.a as u32;
    let inv_sa = 255 - sa;
    let out_a_255 = sa * 255 + da * inv_sa;
    let out_a = ((out_a_255 + 127) / 255) as u8;

    const fn blend_ch(sc: u8, dc: u8, sa: u32, da: u32, inv_sa: u32, out_a_255: u32) -> u8 {
        let num = sc as u32 * sa * 255 + dc as u32 * da * inv_sa + (out_a_255 / 2);
        (num / out_a_255) as u8
    }

    Rgba8 {
        r: blend_ch(src.r, dst.r, sa, da, inv_sa, out_a_255),
        g: blend_ch(src.g, dst.g, sa, da, inv_sa, out_a_255),
        b: blend_ch(src.b, dst.b, sa, da, inv_sa, out_a_255),
        a: out_a,
    }
}

/// Composites a sequence of `(coverage_r8, layer_color)` layers in bottom-to-top
/// painter's order into `out_rgba` (`width * height * 4` bytes, straight RGBA8).
///
/// Clears `out_rgba[..width * height * 4]` to transparent black before compositing.
pub fn composite_color_layers(
    width: usize,
    height: usize,
    layers: &[(&[u8], Rgba8)],
    out_rgba: &mut [u8],
) -> Result<(), ColorTableError> {
    let pixel_count = width
        .checked_mul(height)
        .ok_or(ColorTableError::BufferTooSmall)?;
    let rgba_bytes = pixel_count
        .checked_mul(4)
        .ok_or(ColorTableError::BufferTooSmall)?;
    if out_rgba.len() < rgba_bytes {
        return Err(ColorTableError::BufferTooSmall);
    }
    for (cov, _) in layers {
        if cov.len() < pixel_count {
            return Err(ColorTableError::BufferTooSmall);
        }
    }

    out_rgba[..rgba_bytes].fill(0);

    for (cov, color) in layers {
        if color.a == 0 {
            continue;
        }
        for (px, &coverage) in cov.iter().take(pixel_count).enumerate() {
            if coverage == 0 {
                continue;
            }
            let effective_a = ((color.a as u16 * coverage as u16 + 127) / 255) as u8;
            if effective_a == 0 {
                continue;
            }
            let off = px * 4;
            let dst = Rgba8::new(
                out_rgba[off],
                out_rgba[off + 1],
                out_rgba[off + 2],
                out_rgba[off + 3],
            );
            let src = Rgba8::new(color.r, color.g, color.b, effective_a);
            let out = blend_src_over(dst, src);
            out_rgba[off] = out.r;
            out_rgba[off + 1] = out.g;
            out_rgba[off + 2] = out.b;
            out_rgba[off + 3] = out.a;
        }
    }

    Ok(())
}

/// Classification of an emoji cluster produced by [`EmojiSequenceResolver`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EmojiClusterKind {
    /// Single emoji scalar (optionally followed by VS16/VS15).
    Single,
    /// Emoji base modified by a Fitzpatrick skin-tone modifier (`U+1F3FB..=U+1F3FF`).
    SkinToneModified,
    /// Multi-component Zero-Width Joiner (`U+200D`) sequence.
    ZwjSequence,
    /// Two-scalar Regional Indicator flag pair (`U+1F1E6..=U+1F1FF`).
    RegionalFlag,
}

/// Requested presentation selector within an emoji cluster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EmojiPresentation {
    /// No explicit variation selector present.
    Default,
    /// Explicit emoji presentation (`U+FE0F`, VS16).
    Emoji,
    /// Explicit text presentation (`U+FE0E`, VS15).
    Text,
}

/// A resolved emoji cluster within a UTF-8 string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmojiCluster {
    /// Byte range into the original `&str`.
    pub byte_range: Range<usize>,
    /// Structural category of the emoji sequence.
    pub kind: EmojiClusterKind,
    /// Variation selector preference (`FE0F` / `FE0E` / none).
    pub presentation: EmojiPresentation,
    /// First Fitzpatrick skin-tone modifier (`U+1F3FB..=U+1F3FF`) in the cluster, if any.
    pub skin_tone: Option<char>,
    /// `true` when the cluster contains at least one ZWJ (`U+200D`).
    pub has_zwj: bool,
    /// Total number of Unicode scalar values in this cluster.
    pub scalar_count: usize,
}

impl EmojiCluster {
    /// Returns the UTF-8 slice for this cluster from `input`.
    #[inline]
    pub fn slice<'a>(&self, input: &'a str) -> &'a str {
        &input[self.byte_range.clone()]
    }
}

/// Detects and clusters emoji sequences (ZWJ, Fitzpatrick skin-tone modifiers,
/// variation selectors `FE0F`/`FE0E`, and regional indicator flag pairs).
pub struct EmojiSequenceResolver;

impl EmojiSequenceResolver {
    /// Zero-Width Joiner (`U+200D`).
    pub const ZWJ: char = '\u{200D}';
    /// Text Presentation Selector (`U+FE0E`, VS15).
    pub const VS15_TEXT: char = '\u{FE0E}';
    /// Emoji Presentation Selector (`U+FE0F`, VS16).
    pub const VS16_EMOJI: char = '\u{FE0F}';

    /// Returns `true` for Fitzpatrick skin-tone modifiers (`U+1F3FB..=U+1F3FF`).
    #[inline]
    pub const fn is_fitzpatrick_modifier(ch: char) -> bool {
        matches!(ch, '\u{1F3FB}'..='\u{1F3FF}')
    }

    /// Returns `true` for Regional Indicator Symbols (`U+1F1E6..=U+1F1FF`).
    #[inline]
    pub const fn is_regional_indicator(ch: char) -> bool {
        matches!(ch, '\u{1F1E6}'..='\u{1F1FF}')
    }

    /// Returns `true` if `ch` is a recognized emoji base scalar (pictographs,
    /// emoticons, dingbats, symbols, transport, supplemental pictographs, etc.).
    #[inline]
    pub const fn is_emoji_base(ch: char) -> bool {
        let cp = ch as u32;
        matches!(
            cp,
            0x203C
                | 0x2049
                | 0x2122
                | 0x2139
                | 0x2194..=0x2199
                | 0x21A9..=0x21AA
                | 0x231A..=0x231B
                | 0x2328
                | 0x23CF
                | 0x23E9..=0x23F3
                | 0x23F8..=0x23FA
                | 0x24C2
                | 0x25AA..=0x25AB
                | 0x25B6
                | 0x25C0
                | 0x25FB..=0x25FE
                | 0x2600..=0x27BF
                | 0x2934..=0x2935
                | 0x2B05..=0x2B07
                | 0x2B1B..=0x2B1C
                | 0x2B50
                | 0x2B55
                | 0x3030
                | 0x303D
                | 0x3297
                | 0x3299
                | 0x1F004
                | 0x1F0CF
                | 0x1F170..=0x1F19A
                | 0x1F201..=0x1F251
                | 0x1F300..=0x1F3FA
                | 0x1F400..=0x1F6FF
                | 0x1F7E0..=0x1F7EB
                | 0x1F900..=0x1FAFF
        )
    }

    /// Scans `text` and returns all resolved [`EmojiCluster`]s in logical order.
    pub fn resolve(text: &str) -> Vec<EmojiCluster> {
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut clusters = Vec::new();
        let mut i = 0;

        while i < chars.len() {
            let (start_byte, ch) = chars[i];

            // 1. Regional Indicator flag pairs (two consecutive RIs).
            if Self::is_regional_indicator(ch) {
                if i + 1 < chars.len() && Self::is_regional_indicator(chars[i + 1].1) {
                    let end_byte = chars[i + 1].0 + chars[i + 1].1.len_utf8();
                    clusters.push(EmojiCluster {
                        byte_range: start_byte..end_byte,
                        kind: EmojiClusterKind::RegionalFlag,
                        presentation: EmojiPresentation::Default,
                        skin_tone: None,
                        has_zwj: false,
                        scalar_count: 2,
                    });
                    i += 2;
                    continue;
                }
                // Lone regional indicator: skip or treat as non-flag single.
                i += 1;
                continue;
            }

            // 2. Emoji base + optional VS15/VS16 + optional Fitzpatrick skin-tone + optional ZWJ chains.
            if Self::is_emoji_base(ch) {
                let start_idx = i;
                let mut presentation = EmojiPresentation::Default;
                let mut skin_tone: Option<char> = None;
                let mut has_zwj = false;

                i += 1;
                loop {
                    // Consume optional variation selector (FE0F / FE0E).
                    if i < chars.len() {
                        match chars[i].1 {
                            Self::VS16_EMOJI => {
                                presentation = EmojiPresentation::Emoji;
                                i += 1;
                            }
                            Self::VS15_TEXT => {
                                presentation = EmojiPresentation::Text;
                                i += 1;
                            }
                            _ => {}
                        }
                    }

                    // Consume optional Fitzpatrick skin-tone modifier.
                    if i < chars.len() && Self::is_fitzpatrick_modifier(chars[i].1) {
                        if skin_tone.is_none() {
                            skin_tone = Some(chars[i].1);
                        }
                        i += 1;
                    }

                    // Check for ZWJ followed by another emoji base.
                    if i + 1 < chars.len()
                        && chars[i].1 == Self::ZWJ
                        && Self::is_emoji_base(chars[i + 1].1)
                    {
                        has_zwj = true;
                        i += 2; // consume ZWJ and the joined emoji base, then loop for its modifiers
                        continue;
                    }
                    break;
                }

                let last = chars[i - 1];
                let end_byte = last.0 + last.1.len_utf8();
                let kind = if has_zwj {
                    EmojiClusterKind::ZwjSequence
                } else if skin_tone.is_some() {
                    EmojiClusterKind::SkinToneModified
                } else {
                    EmojiClusterKind::Single
                };

                clusters.push(EmojiCluster {
                    byte_range: start_byte..end_byte,
                    kind,
                    presentation,
                    skin_tone,
                    has_zwj,
                    scalar_count: i - start_idx,
                });
                continue;
            }

            i += 1;
        }

        clusters
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Builds a synthetic big-endian `CPAL` v0 binary table.
    fn build_cpal_v0(num_palette_entries: u16, palette_starts: &[u16], colors: &[Rgba8]) -> Vec<u8> {
        let num_palettes = palette_starts.len() as u16;
        let num_color_records = colors.len() as u16;
        let color_records_offset = (12 + palette_starts.len() * 2) as u32;

        let mut buf = Vec::new();
        buf.extend_from_slice(&0u16.to_be_bytes()); // version = 0
        buf.extend_from_slice(&num_palette_entries.to_be_bytes());
        buf.extend_from_slice(&num_palettes.to_be_bytes());
        buf.extend_from_slice(&num_color_records.to_be_bytes());
        buf.extend_from_slice(&color_records_offset.to_be_bytes());
        for &start in palette_starts {
            buf.extend_from_slice(&start.to_be_bytes());
        }
        // OpenType CPAL stores records in BGRA order.
        for c in colors {
            buf.push(c.b);
            buf.push(c.g);
            buf.push(c.r);
            buf.push(c.a);
        }
        buf
    }

    /// Builds a synthetic big-endian `COLR` v0 binary table.
    fn build_colr_v0(bases: &[(u16, u16, u16)], layers: &[(u16, u16)]) -> Vec<u8> {
        let base_offset = 14u32;
        let layer_offset = base_offset + (bases.len() * 6) as u32;

        let mut buf = Vec::new();
        buf.extend_from_slice(&0u16.to_be_bytes()); // version = 0
        buf.extend_from_slice(&(bases.len() as u16).to_be_bytes());
        buf.extend_from_slice(&base_offset.to_be_bytes());
        buf.extend_from_slice(&layer_offset.to_be_bytes());
        buf.extend_from_slice(&(layers.len() as u16).to_be_bytes());

        for &(gid, first_layer, num_layers) in bases {
            buf.extend_from_slice(&gid.to_be_bytes());
            buf.extend_from_slice(&first_layer.to_be_bytes());
            buf.extend_from_slice(&num_layers.to_be_bytes());
        }
        for &(gid, palette_idx) in layers {
            buf.extend_from_slice(&gid.to_be_bytes());
            buf.extend_from_slice(&palette_idx.to_be_bytes());
        }
        buf
    }

    #[test]
    fn parses_synthetic_cpal_and_colr_v0_and_resolves_layers() {
        let yellow = Rgba8::new(255, 210, 40, 255);
        let dark = Rgba8::new(30, 30, 35, 255);
        let blush = Rgba8::new(255, 100, 120, 128);
        let fg = Rgba8::new(10, 200, 250, 255);

        let cpal_bytes = build_cpal_v0(3, &[0], &[yellow, dark, blush]);
        let cpal = CpalTable::parse(&cpal_bytes).expect("valid CPAL v0");
        assert_eq!(cpal.num_palettes(), 1);
        assert_eq!(cpal.num_palette_entries(), 3);
        assert_eq!(cpal.color(0, 0), Some(yellow));
        assert_eq!(cpal.color(0, 1), Some(dark));
        assert_eq!(cpal.color(0, 2), Some(blush));
        assert_eq!(cpal.color(0, 3), None);

        // Glyph 42 has 3 layers: base face (palette 0), eyes (palette 1), accent (foreground 0xFFFF).
        let colr_bytes = build_colr_v0(
            &[(42, 0, 3)],
            &[(100, 0), (101, 1), (102, PALETTE_FOREGROUND)],
        );
        let colr = ColrTable::parse(&colr_bytes).expect("valid COLR v0");
        assert_eq!(colr.num_base_glyphs(), 1);
        assert_eq!(colr.num_layers(), 3);

        let resolved = colr.resolve_glyph(42, &cpal, 0, fg).expect("glyph 42");
        assert_eq!(
            resolved,
            vec![
                ResolvedColorLayer {
                    glyph_id: 100,
                    color: yellow
                },
                ResolvedColorLayer {
                    glyph_id: 101,
                    color: dark
                },
                ResolvedColorLayer {
                    glyph_id: 102,
                    color: fg
                },
            ]
        );
        assert!(colr.layers_for_glyph(999).is_none());
    }

    #[test]
    fn composites_rgba8_layers_in_painters_order() {
        // 2x1 canvas:
        // Layer 0 (bottom): solid blue at both pixels.
        // Layer 1 (top): 50% alpha red at pixel 0, transparent at pixel 1.
        let cov_bottom = [255u8, 255u8];
        let cov_top = [255u8, 0u8];
        let blue = Rgba8::new(0, 0, 255, 255);
        let red_half = Rgba8::new(255, 0, 0, 128);

        let mut out = [0u8; 8];
        composite_color_layers(
            2,
            1,
            &[(&cov_bottom, blue), (&cov_top, red_half)],
            &mut out,
        )
        .expect("compositing succeeds");

        // Pixel 0: ~50% red over opaque blue -> r ~= 128, g == 0, b ~= 127, a == 255.
        assert!((out[0] as i16 - 128).abs() <= 1);
        assert_eq!(out[1], 0);
        assert!((out[2] as i16 - 127).abs() <= 1);
        assert_eq!(out[3], 255);

        // Pixel 1: untouched opaque blue.
        assert_eq!(&out[4..8], &[0, 0, 255, 255]);

        // Undersized output buffer is rejected.
        let mut tiny = [0u8; 4];
        assert_eq!(
            composite_color_layers(2, 1, &[(&cov_bottom, blue)], &mut tiny),
            Err(ColorTableError::BufferTooSmall)
        );
    }

    #[test]
    fn resolves_zwj_skin_tone_variation_selectors_and_flag_pairs() {
        // Family ZWJ: 👨 + ZWJ + 👩 + ZWJ + 👧
        // Skin-tone wave: 👋 + 🏽 (U+1F3FD)
        // Variation selectors: ❤️ (U+2764 + FE0F) and ☀︎ (U+2600 + FE0E)
        // Regional flags: 🇺🇸🇯🇵
        let text = "Hi 👨\u{200D}👩\u{200D}👧 👋\u{1F3FD} ❤\u{FE0F} ☀\u{FE0E} 🇺🇸🇯🇵!";
        let clusters = EmojiSequenceResolver::resolve(text);
        assert_eq!(clusters.len(), 6);

        // 0: ZWJ family
        assert_eq!(clusters[0].kind, EmojiClusterKind::ZwjSequence);
        assert!(clusters[0].has_zwj);
        assert_eq!(clusters[0].scalar_count, 5);
        assert_eq!(clusters[0].slice(text), "👨\u{200D}👩\u{200D}👧");

        // 1: Fitzpatrick medium skin-tone wave
        assert_eq!(clusters[1].kind, EmojiClusterKind::SkinToneModified);
        assert_eq!(clusters[1].skin_tone, Some('\u{1F3FD}'));
        assert!(!clusters[1].has_zwj);
        assert_eq!(clusters[1].slice(text), "👋\u{1F3FD}");

        // 2: Heart with VS16 (Emoji presentation)
        assert_eq!(clusters[2].kind, EmojiClusterKind::Single);
        assert_eq!(clusters[2].presentation, EmojiPresentation::Emoji);
        assert_eq!(clusters[2].slice(text), "❤\u{FE0F}");

        // 3: Sun with VS15 (Text presentation)
        assert_eq!(clusters[3].kind, EmojiClusterKind::Single);
        assert_eq!(clusters[3].presentation, EmojiPresentation::Text);
        assert_eq!(clusters[3].slice(text), "☀\u{FE0E}");

        // 4 & 5: US and JP regional indicator flag pairs
        assert_eq!(clusters[4].kind, EmojiClusterKind::RegionalFlag);
        assert_eq!(clusters[4].slice(text), "🇺🇸");
        assert_eq!(clusters[5].kind, EmojiClusterKind::RegionalFlag);
        assert_eq!(clusters[5].slice(text), "🇯🇵");
    }

    #[test]
    fn rejects_truncated_and_malformed_colr_and_cpal_tables() {
        // Truncated headers
        assert_eq!(CpalTable::parse(&[0u8; 6]), Err(ColorTableError::Truncated));
        assert_eq!(ColrTable::parse(&[0u8; 10]), Err(ColorTableError::Truncated));

        // Unsupported version
        let mut bad_ver_cpal = build_cpal_v0(1, &[0], &[Rgba8::WHITE]);
        bad_ver_cpal[1] = 1; // version = 1
        assert_eq!(
            CpalTable::parse(&bad_ver_cpal),
            Err(ColorTableError::UnsupportedVersion(1))
        );

        let mut bad_ver_colr = build_colr_v0(&[(1, 0, 1)], &[(2, 0)]);
        bad_ver_colr[1] = 1; // version = 1
        assert_eq!(
            ColrTable::parse(&bad_ver_colr),
            Err(ColorTableError::UnsupportedVersion(1))
        );

        // Truncated CPAL color records array
        let full_cpal = build_cpal_v0(2, &[0], &[Rgba8::BLACK, Rgba8::WHITE]);
        assert_eq!(
            CpalTable::parse(&full_cpal[..full_cpal.len() - 1]),
            Err(ColorTableError::Truncated)
        );

        // Out-of-bounds CPAL palette start index
        let oob_cpal = build_cpal_v0(2, &[1], &[Rgba8::BLACK, Rgba8::WHITE]);
        assert_eq!(
            CpalTable::parse(&oob_cpal),
            Err(ColorTableError::OutOfBoundsIndex)
        );

        // Truncated COLR layer records array
        let full_colr = build_colr_v0(&[(10, 0, 2)], &[(11, 0), (12, 1)]);
        assert_eq!(
            ColrTable::parse(&full_colr[..full_colr.len() - 2]),
            Err(ColorTableError::Truncated)
        );

        // Out-of-bounds COLR layer range (first=1, count=2 when only 2 layers exist -> 1+2=3 > 2)
        let oob_colr = build_colr_v0(&[(10, 1, 2)], &[(11, 0), (12, 1)]);
        assert_eq!(
            ColrTable::parse(&oob_colr),
            Err(ColorTableError::OutOfBoundsIndex)
        );
    }
}
