// SPDX-License-Identifier: GPL-3.0-only
//! CSS `@font-face` parser, WOFF1/WOFF2 container validator, and origin-scoped
//! dynamic WebFont cache for [`SharedFontPool`].
//!
//! Designed for `#![no_std]` + `alloc` with `#![forbid(unsafe_code)]`:
//! - Parses CSS `@font-face` rules (`font-family`, `src`, `font-weight` ranges,
//!   `font-style`, `unicode-range` with wildcards, and `font-display`).
//! - Validates WOFF1 (`wOFF`) and WOFF2 (`wOF2`) containers, rejecting malformed
//!   headers, out-of-bounds directories, invalid varints, and SFNT decompression
//!   bombs (`MAX_SFNT_BYTES = 16 MiB`).
//! - Manages origin-scoped dynamic WebFont lifetimes in [`WebFontRegistry`] with
//!   `unicode-range` subsetting, `font-display` block/swap period enforcement,
//!   and deterministic per-origin + global LRU eviction.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::shared_pool::{family_hash, fnv1a_64, SharedFontPool};

/// Maximum permitted uncompressed SFNT size (16 MiB) to prevent decompression bombs.
pub const MAX_SFNT_BYTES: u32 = 16 * 1024 * 1024;
/// Maximum permitted table count inside a WOFF1/WOFF2 container.
pub const MAX_WOFF_TABLES: u16 = 256;

/// WOFF1 file signature (`b"wOFF"` = `0x774F4646`).
pub const WOFF1_MAGIC: u32 = 0x774F_4646;
/// WOFF2 file signature (`b"wOF2"` = `0x774F4632`).
pub const WOFF2_MAGIC: u32 = 0x774F_4632;

/// SFNT TrueType flavor (`0x00010000`).
pub const SFNT_FLAVOR_TRUETYPE: u32 = 0x0001_0000;
/// SFNT OpenType/CFF flavor (`b"OTTO"` = `0x4F54544F`).
pub const SFNT_FLAVOR_CFF: u32 = 0x4F54_544F;
/// Apple TrueType flavor (`b"true"` = `0x74727565`).
pub const SFNT_FLAVOR_TRUE: u32 = 0x7472_7565;
/// TrueType Collection flavor (`b"ttcf"` = `0x74746366`).
pub const SFNT_FLAVOR_TTC: u32 = 0x7474_6366;

/// Fixed byte size of a WOFF1 header.
pub const WOFF1_HEADER_SIZE: usize = 44;
/// Fixed byte size of a WOFF1 table directory entry.
pub const WOFF1_TABLE_ENTRY_SIZE: usize = 20;
/// Fixed byte size of a WOFF2 header.
pub const WOFF2_HEADER_SIZE: usize = 48;

/// W3C WOFF2 Table 1 known table tags (indices `0..=59`; `60..=62` are reserved,
/// `63` indicates a literal 4-byte tag follows in the directory stream).
pub const WOFF2_KNOWN_TAGS: &[[u8; 4]; 60] = &[
    *b"cmap", *b"head", *b"hhea", *b"hmtx", *b"maxp", *b"name", *b"OS/2", *b"post", *b"cvt ",
    *b"fpgm", *b"glyf", *b"loca", *b"prep", *b"CFF ", *b"VORG", *b"EBDT", *b"EBLC", *b"gasp",
    *b"hdmx", *b"kern", *b"LTSH", *b"PCLT", *b"VDMX", *b"vhea", *b"vmtx", *b"BASE", *b"GDEF",
    *b"GPOS", *b"GSUB", *b"EBSC", *b"JSTF", *b"MATH", *b"CBDT", *b"CBLC", *b"COLR", *b"CPAL",
    *b"SVG ", *b"sbix", *b"acnt", *b"avar", *b"bdat", *b"bloc", *b"bsln", *b"cvar", *b"fvar",
    *b"gvar", *b"hsty", *b"just", *b"lcar", *b"mort", *b"morx", *b"opbd", *b"prop", *b"trak",
    *b"Zapf", *b"Silf", *b"Glat", *b"Gloc", *b"Feat", *b"Sill",
];

// ============================================================================
// 1. CSS @font-face Parser
// ============================================================================

/// CSS `font-display` descriptor controlling block and swap timelines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

impl FontDisplay {
    /// Block period in milliseconds during which text is rendered invisible while loading.
    pub const fn block_period_ms(self) -> u32 {
        match self {
            FontDisplay::Auto | FontDisplay::Block => 3_000,
            FontDisplay::Swap => 0,
            FontDisplay::Fallback | FontDisplay::Optional => 100,
        }
    }

    /// Swap period in milliseconds after the block period (`None` = infinite swap period).
    pub const fn swap_period_ms(self) -> Option<u32> {
        match self {
            FontDisplay::Auto | FontDisplay::Block | FontDisplay::Swap => None,
            FontDisplay::Fallback => Some(3_000),
            FontDisplay::Optional => Some(0),
        }
    }

    /// Parses a CSS `font-display` keyword (case-insensitive).
    pub fn parse(value: &str) -> Option<Self> {
        let v = value.trim();
        if v.eq_ignore_ascii_case("auto") {
            Some(FontDisplay::Auto)
        } else if v.eq_ignore_ascii_case("block") {
            Some(FontDisplay::Block)
        } else if v.eq_ignore_ascii_case("swap") {
            Some(FontDisplay::Swap)
        } else if v.eq_ignore_ascii_case("fallback") {
            Some(FontDisplay::Fallback)
        } else if v.eq_ignore_ascii_case("optional") {
            Some(FontDisplay::Optional)
        } else {
            None
        }
    }
}

/// CSS `font-style` descriptor for `@font-face`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    /// Oblique slant in degrees (default `14` deg when omitted in CSS).
    Oblique(i16),
}

impl FontStyle {
    /// Returns `true` for `Italic` or `Oblique`.
    pub const fn is_slanted(self) -> bool {
        !matches!(self, FontStyle::Normal)
    }

    /// Parses `normal`, `italic`, or `oblique [angle]`.
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        let mut parts = trimmed.split_whitespace();
        let first = parts.next()?;
        if first.eq_ignore_ascii_case("normal") {
            if parts.next().is_some() {
                return None;
            }
            Some(FontStyle::Normal)
        } else if first.eq_ignore_ascii_case("italic") {
            if parts.next().is_some() {
                return None;
            }
            Some(FontStyle::Italic)
        } else if first.eq_ignore_ascii_case("oblique") {
            let angle = if let Some(deg_str) = parts.next() {
                let numeric = deg_str
                    .strip_suffix("deg")
                    .or_else(|| deg_str.strip_suffix("DEG"))
                    .unwrap_or(deg_str);
                let parsed: i16 = numeric.parse().ok()?;
                if !(-90..=90).contains(&parsed) {
                    return None;
                }
                parsed
            } else {
                14
            };
            Some(FontStyle::Oblique(angle))
        } else {
            None
        }
    }
}

/// Inclusive CSS `font-weight` range (`1..=1000`), supporting both static faces
/// (`400..=400`) and variable fonts (`100..=900`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FontWeightRange {
    pub min: u16,
    pub max: u16,
}

impl Default for FontWeightRange {
    fn default() -> Self {
        Self { min: 400, max: 400 }
    }
}

impl FontWeightRange {
    /// Creates a validated weight range (`1 <= min <= max <= 1000`).
    pub const fn new(min: u16, max: u16) -> Option<Self> {
        if min >= 1 && max <= 1000 && min <= max {
            Some(Self { min, max })
        } else {
            None
        }
    }

    /// Returns `true` if `weight` falls inside `[self.min, self.max]`.
    pub const fn contains(self, weight: u16) -> bool {
        weight >= self.min && weight <= self.max
    }

    /// Distance from `weight` to this range (`0` when contained).
    pub const fn distance(self, weight: u16) -> u16 {
        if weight < self.min {
            self.min - weight
        } else if weight > self.max {
            weight - self.max
        } else {
            0
        }
    }

    /// Parses a CSS `font-weight` descriptor (`normal`, `bold`, `400`, or `100 900`).
    pub fn parse(value: &str) -> Option<Self> {
        let tokens: Vec<&str> = value.split_whitespace().collect();
        match tokens.as_slice() {
            [single] => {
                let w = parse_single_weight(single)?;
                Self::new(w, w)
            }
            [lo, hi] => {
                let min = parse_single_weight(lo)?;
                let max = parse_single_weight(hi)?;
                Self::new(min, max)
            }
            _ => None,
        }
    }
}

fn parse_single_weight(tok: &str) -> Option<u16> {
    if tok.eq_ignore_ascii_case("normal") {
        Some(400)
    } else if tok.eq_ignore_ascii_case("bold") {
        Some(700)
    } else {
        let w: u16 = tok.parse().ok()?;
        (1..=1000).contains(&w).then_some(w)
    }
}

/// Inclusive Unicode scalar range from CSS `unicode-range`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UnicodeRange {
    pub start: u32,
    pub end: u32,
}

impl UnicodeRange {
    /// Full Unicode scalar space (`U+0000-10FFFF`).
    pub const FULL: Self = Self {
        start: 0x0,
        end: 0x10_FFFF,
    };

    /// Returns `true` if `codepoint` lies in `[self.start, self.end]`.
    pub const fn contains(self, codepoint: u32) -> bool {
        codepoint >= self.start && codepoint <= self.end
    }

    /// Parses a single `unicode-range` token:
    /// - Single codepoint: `U+26`
    /// - Explicit range: `U+0025-00FF`
    /// - Wildcard range: `U+4??` (`0x400..=0x4FF`)
    pub fn parse_single(token: &str) -> Option<Self> {
        let t = token.trim();
        let rest = t.strip_prefix("U+").or_else(|| t.strip_prefix("u+"))?;
        if rest.is_empty() || rest.len() > 13 {
            return None;
        }
        if let Some((lo, hi)) = rest.split_once('-') {
            if lo.is_empty()
                || hi.is_empty()
                || lo.len() > 6
                || hi.len() > 6
                || lo.contains('?')
                || hi.contains('?')
            {
                return None;
            }
            let start = u32::from_str_radix(lo, 16).ok()?;
            let end = u32::from_str_radix(hi, 16).ok()?;
            if start > end || end > 0x10_FFFF {
                return None;
            }
            return Some(Self { start, end });
        }

        if rest.len() > 6 {
            return None;
        }

        let mut start: u32 = 0;
        let mut end: u32 = 0;
        let mut seen_wildcard = false;
        for b in rest.bytes() {
            if b == b'?' {
                seen_wildcard = true;
                start = (start << 4) | 0x0;
                end = (end << 4) | 0xF;
            } else {
                if seen_wildcard {
                    // Hex digits cannot follow '?' in a CSS unicode-range wildcard.
                    return None;
                }
                let digit = hex_nibble(b)?;
                start = (start << 4) | digit;
                end = (end << 4) | digit;
            }
        }
        if start > end || start > 0x10_FFFF {
            return None;
        }
        let clamped_end = end.min(0x10_FFFF);
        Some(Self {
            start,
            end: clamped_end,
        })
    }

    /// Parses a comma-separated `unicode-range` list (e.g. `U+0025-00FF, U+4??`).
    pub fn parse_list(value: &str) -> Option<Vec<Self>> {
        let mut ranges = Vec::new();
        for part in value.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            ranges.push(Self::parse_single(trimmed)?);
        }
        if ranges.is_empty() {
            None
        } else {
            Some(ranges)
        }
    }
}

fn hex_nibble(b: u8) -> Option<u32> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u32),
        b'a'..=b'f' => Some((b - b'a' + 10) as u32),
        b'A'..=b'F' => Some((b - b'A' + 10) as u32),
        _ => None,
    }
}

/// Font container format hint from `format('...')` inside `@font-face` `src`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FontFormatHint {
    Woff2,
    Woff,
    TrueType,
    OpenType,
}

impl FontFormatHint {
    /// Parses a `format(...)` token (case-insensitive, unquoted).
    pub fn parse(value: &str) -> Option<Self> {
        let v = strip_css_quotes(value.trim());
        if v.eq_ignore_ascii_case("woff2") {
            Some(FontFormatHint::Woff2)
        } else if v.eq_ignore_ascii_case("woff") {
            Some(FontFormatHint::Woff)
        } else if v.eq_ignore_ascii_case("truetype") || v.eq_ignore_ascii_case("ttf") {
            Some(FontFormatHint::TrueType)
        } else if v.eq_ignore_ascii_case("opentype") || v.eq_ignore_ascii_case("otf") {
            Some(FontFormatHint::OpenType)
        } else {
            None
        }
    }

    /// Priority rank when selecting a remote source (higher is preferred).
    pub const fn preference_rank(self) -> u8 {
        match self {
            FontFormatHint::Woff2 => 4,
            FontFormatHint::Woff => 3,
            FontFormatHint::OpenType => 2,
            FontFormatHint::TrueType => 1,
        }
    }
}

/// A single source item inside a `@font-face` `src` descriptor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontSrc {
    /// `local('Family Name')`
    Local(String),
    /// `url('https://...') format('woff2')`
    Url {
        url: String,
        format: Option<FontFormatHint>,
    },
}

/// Errors produced while parsing a CSS `@font-face` rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFaceParseError {
    MissingFamily,
    MissingSrc,
    InvalidSrc,
    InvalidWeight,
    InvalidStyle,
    InvalidUnicodeRange,
    InvalidDisplay,
    MalformedRule,
}

/// Parsed CSS `@font-face` rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontFaceRule {
    pub family: String,
    pub family_hash: u64,
    pub sources: Vec<FontSrc>,
    pub weight: FontWeightRange,
    pub style: FontStyle,
    pub unicode_ranges: Vec<UnicodeRange>,
    pub display: FontDisplay,
}

impl FontFaceRule {
    /// Parses a single `@font-face { ... }` block (or its inner declaration list).
    pub fn parse_css(input: &str) -> Result<Self, FontFaceParseError> {
        let stripped = strip_css_comments(input);
        let body = extract_font_face_body(&stripped)?;

        let mut family: Option<String> = None;
        let mut sources: Vec<FontSrc> = Vec::new();
        let mut weight = FontWeightRange::default();
        let mut style = FontStyle::Normal;
        let mut unicode_ranges: Vec<UnicodeRange> = Vec::new();
        let mut display = FontDisplay::Auto;

        for decl in split_top_level(body, ';') {
            let trimmed = decl.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some((prop, val)) = trimmed.split_once(':') else {
                return Err(FontFaceParseError::MalformedRule);
            };
            let prop = prop.trim();
            let val = val.trim();

            if prop.eq_ignore_ascii_case("font-family") {
                let unquoted = strip_css_quotes(val).trim();
                if unquoted.is_empty() {
                    return Err(FontFaceParseError::MissingFamily);
                }
                family = Some(unquoted.to_string());
            } else if prop.eq_ignore_ascii_case("src") {
                sources = parse_src_list(val)?;
            } else if prop.eq_ignore_ascii_case("font-weight") {
                weight = FontWeightRange::parse(val).ok_or(FontFaceParseError::InvalidWeight)?;
            } else if prop.eq_ignore_ascii_case("font-style") {
                style = FontStyle::parse(val).ok_or(FontFaceParseError::InvalidStyle)?;
            } else if prop.eq_ignore_ascii_case("unicode-range") {
                unicode_ranges = UnicodeRange::parse_list(val)
                    .ok_or(FontFaceParseError::InvalidUnicodeRange)?;
            } else if prop.eq_ignore_ascii_case("font-display") {
                display = FontDisplay::parse(val).ok_or(FontFaceParseError::InvalidDisplay)?;
            }
        }

        let family = family.ok_or(FontFaceParseError::MissingFamily)?;
        if sources.is_empty() {
            return Err(FontFaceParseError::MissingSrc);
        }
        let hash = family_hash(&family);

        Ok(Self {
            family,
            family_hash: hash,
            sources,
            weight,
            style,
            unicode_ranges,
            display,
        })
    }

    /// Extracts and parses all valid `@font-face { ... }` rules from a CSS stylesheet.
    pub fn parse_stylesheet(css: &str) -> Vec<Self> {
        let cleaned = strip_css_comments(css);
        let bytes = cleaned.as_bytes();
        let mut rules = Vec::new();
        let mut i = 0;

        while i < bytes.len() {
            if bytes[i] == b'@' && starts_with_ignore_ascii_case(&cleaned[i..], "@font-face") {
                let after_kw = i + "@font-face".len();
                if let Some(open_rel) = cleaned[after_kw..].find('{') {
                    let open_idx = after_kw + open_rel;
                    if let Some(close_idx) = find_matching_brace(&cleaned, open_idx) {
                        let block = &cleaned[i..=close_idx];
                        if let Ok(rule) = Self::parse_css(block) {
                            rules.push(rule);
                        }
                        i = close_idx + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
        rules
    }

    /// Returns `true` if `codepoint` is covered by this rule's `unicode-range`
    /// (empty `unicode_ranges` covers all Unicode codepoints).
    pub fn covers_codepoint(&self, codepoint: u32) -> bool {
        if self.unicode_ranges.is_empty() {
            return codepoint <= 0x10_FFFF;
        }
        self.unicode_ranges.iter().any(|r| r.contains(codepoint))
    }

    /// Selects the highest-priority remote `url(...)` source (`woff2` > `woff` > `opentype` > `truetype`).
    pub fn preferred_url_src(&self) -> Option<&FontSrc> {
        let mut best: Option<(&FontSrc, u8)> = None;
        for src in &self.sources {
            if let FontSrc::Url { format, .. } = src {
                let rank = format.map_or(0, FontFormatHint::preference_rank);
                if best.map_or(true, |(_, best_rank)| rank > best_rank) {
                    best = Some((src, rank));
                }
            }
        }
        best.map(|(s, _)| s)
    }
}

fn strip_css_comments(input: &str) -> String {
    // Bytes, not chars: comment markers are ASCII, so whatever is kept is still
    // whole UTF-8 sequences, and pushing `b as char` would re-encode each byte.
    let mut out: Vec<u8> = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i]);
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }

        if b == b'\'' || b == b'"' {
            quote = Some(b);
            out.push(b);
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

#[cfg(test)]
mod strip_comments_utf8 {
    use super::strip_css_comments;

    #[test]
    fn keeps_non_ascii_text_whole() {
        let css = "font-family: 'Caf\u{e9}' /* note */; src: url('caf\u{e9}.woff2')";
        assert_eq!(
            strip_css_comments(css),
            "font-family: 'Caf\u{e9}' ; src: url('caf\u{e9}.woff2')"
        );
    }
}

fn extract_font_face_body(input: &str) -> Result<&str, FontFaceParseError> {
    let trimmed = input.trim();
    if starts_with_ignore_ascii_case(trimmed, "@font-face") {
        let after = &trimmed["@font-face".len()..];
        let open = after.find('{').ok_or(FontFaceParseError::MalformedRule)?;
        let close = after.rfind('}').ok_or(FontFaceParseError::MalformedRule)?;
        if close <= open {
            return Err(FontFaceParseError::MalformedRule);
        }
        Ok(&after[open + 1..close])
    } else if let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        Ok(inner)
    } else {
        Ok(trimmed)
    }
}

fn find_matching_brace(s: &str, open_idx: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = open_idx;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_top_level(input: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let delim_b = delim as u8;
    let mut start = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'(' {
            paren_depth += 1;
        } else if b == b')' {
            paren_depth = paren_depth.saturating_sub(1);
        } else if b == delim_b && paren_depth == 0 {
            parts.push(&input[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&input[start..]);
    parts
}

fn parse_src_list(value: &str) -> Result<Vec<FontSrc>, FontFaceParseError> {
    let mut out = Vec::new();
    for item in split_top_level(value, ',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(parse_single_src(trimmed)?);
    }
    if out.is_empty() {
        Err(FontFaceParseError::MissingSrc)
    } else {
        Ok(out)
    }
}

fn parse_single_src(item: &str) -> Result<FontSrc, FontFaceParseError> {
    if let Some((arg, rest)) = parse_css_function(item, "local") {
        let name = strip_css_quotes(arg.trim()).trim();
        if name.is_empty() || !rest.trim().is_empty() {
            return Err(FontFaceParseError::InvalidSrc);
        }
        return Ok(FontSrc::Local(name.to_string()));
    }

    if let Some((arg, rest)) = parse_css_function(item, "url") {
        let url = strip_css_quotes(arg.trim()).trim();
        if url.is_empty() {
            return Err(FontFaceParseError::InvalidSrc);
        }
        let rest_trimmed = rest.trim();
        let format = if rest_trimmed.is_empty() {
            None
        } else if let Some((fmt_arg, trailing)) = parse_css_function(rest_trimmed, "format") {
            if !trailing.trim().is_empty() {
                return Err(FontFaceParseError::InvalidSrc);
            }
            Some(FontFormatHint::parse(fmt_arg).ok_or(FontFaceParseError::InvalidSrc)?)
        } else {
            return Err(FontFaceParseError::InvalidSrc);
        };
        return Ok(FontSrc::Url {
            url: url.to_string(),
            format,
        });
    }

    Err(FontFaceParseError::InvalidSrc)
}

fn parse_css_function<'a>(input: &'a str, name: &str) -> Option<(&'a str, &'a str)> {
    let trimmed = input.trim_start();
    if !starts_with_ignore_ascii_case(trimmed, name) {
        return None;
    }
    let after_name = &trimmed[name.len()..];
    if !after_name.starts_with('(') {
        return None;
    }
    let bytes = after_name.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 1usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b')' {
            return Some((&after_name[1..i], &after_name[i + 1..]));
        }
        i += 1;
    }
    None
}

fn strip_css_quotes(s: &str) -> &str {
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        if (bytes[0] == b'"' && bytes[s.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[s.len() - 1] == b'\'')
        {
            return &s[1..s.len() - 1];
        }
    }
    s
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .map_or(false, |prefix| prefix.eq_ignore_ascii_case(needle))
}

// ============================================================================
// 2. WOFF1 & WOFF2 Container Validator and Table Directory Parser
// ============================================================================

/// WOFF container format version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WoffFormat {
    Woff1,
    Woff2,
}

/// Embedded SFNT outline/collection flavor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SfntFlavor {
    /// TrueType outlines (`0x00010000`).
    TrueType,
    /// OpenType CFF outlines (`OTTO`).
    Cff,
    /// Apple TrueType (`true`).
    AppleTrueType,
    /// TrueType Collection (`ttcf`).
    Collection,
}

impl SfntFlavor {
    /// Decodes an SFNT flavor word.
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            SFNT_FLAVOR_TRUETYPE => Some(SfntFlavor::TrueType),
            SFNT_FLAVOR_CFF => Some(SfntFlavor::Cff),
            SFNT_FLAVOR_TRUE => Some(SfntFlavor::AppleTrueType),
            SFNT_FLAVOR_TTC => Some(SfntFlavor::Collection),
            _ => None,
        }
    }

    /// Encodes back to its 32-bit big-endian tag/version.
    pub const fn to_u32(self) -> u32 {
        match self {
            SfntFlavor::TrueType => SFNT_FLAVOR_TRUETYPE,
            SfntFlavor::Cff => SFNT_FLAVOR_CFF,
            SfntFlavor::AppleTrueType => SFNT_FLAVOR_TRUE,
            SfntFlavor::Collection => SFNT_FLAVOR_TTC,
        }
    }
}

/// Parsed WOFF1 or WOFF2 table directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WoffTableEntry {
    pub tag: [u8; 4],
    /// Byte offset inside the WOFF1 container (`0` for WOFF2 where tables share one compressed stream).
    pub offset: u32,
    /// Compressed length (WOFF1) or transformed length (WOFF2; equals `orig_length` when untransformed).
    pub comp_length: u32,
    /// Uncompressed SFNT table length.
    pub orig_length: u32,
    /// Original SFNT table checksum (WOFF1; `0` for WOFF2).
    pub orig_checksum: u32,
    /// WOFF2 transform version (`0..=3`; always `0` for WOFF1).
    pub transform_version: u8,
    /// Whether WOFF2 transform encoding is active for this table (`false` for WOFF1).
    pub transformed: bool,
}

/// Validation and parsing errors for WOFF1 / WOFF2 containers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WoffError {
    BufferTooSmall,
    InvalidMagic(u32),
    UnsupportedFlavor(u32),
    InvalidLength { declared: u32, actual: usize },
    InvalidReservedField,
    ZeroTables,
    TooManyTables(u16),
    SfntBombDetected { total_sfnt_size: u32, max_allowed: u32 },
    InvalidCompressedSize,
    TruncatedTableDirectory,
    TableOutOfBounds { tag: [u8; 4] },
    CompressedLargerThanOriginal { tag: [u8; 4] },
    InvalidKnownTagIndex(u8),
    InvalidTransformVersion { tag: [u8; 4], version: u8 },
    InvalidVarInt,
    InvalidMetadataBounds,
    InvalidPrivateDataBounds,
    Overflow,
}

/// Decodes a WOFF2 `UIntBase128` variable-length unsigned 32-bit integer.
///
/// Rejects leading-zero encodings (`0x80` as first byte), sequences longer than
/// 5 bytes, truncated streams, and 32-bit overflows per W3C WOFF2 §2.5.2.
pub fn decode_uint_base128(data: &[u8]) -> Result<(u32, usize), WoffError> {
    let mut accum: u32 = 0;
    for i in 0..5 {
        let &byte = data.get(i).ok_or(WoffError::InvalidVarInt)?;
        if i == 0 && byte == 0x80 {
            return Err(WoffError::InvalidVarInt);
        }
        if (accum & 0xFE00_0000) != 0 {
            return Err(WoffError::InvalidVarInt);
        }
        accum = (accum << 7) | u32::from(byte & 0x7F);
        if (byte & 0x80) == 0 {
            return Ok((accum, i + 1));
        }
    }
    Err(WoffError::InvalidVarInt)
}

/// Decodes a WOFF2 `255UInt16` compact unsigned 16-bit integer per W3C WOFF2 §2.5.1.
pub fn decode_255_uint16(data: &[u8]) -> Result<(u16, usize), WoffError> {
    const ONE_MORE_BYTE_CODE1: u8 = 255;
    const ONE_MORE_BYTE_CODE2: u8 = 254;
    const WORD_CODE: u8 = 253;
    const LOWEST_UCODE: u16 = 253;

    let &code = data.first().ok_or(WoffError::InvalidVarInt)?;
    match code {
        WORD_CODE => {
            if data.len() < 3 {
                return Err(WoffError::InvalidVarInt);
            }
            let val = u16::from_be_bytes([data[1], data[2]]);
            Ok((val, 3))
        }
        ONE_MORE_BYTE_CODE1 => {
            let &b = data.get(1).ok_or(WoffError::InvalidVarInt)?;
            Ok((u16::from(b) + LOWEST_UCODE, 2))
        }
        ONE_MORE_BYTE_CODE2 => {
            let &b = data.get(1).ok_or(WoffError::InvalidVarInt)?;
            Ok((u16::from(b) + LOWEST_UCODE * 2, 2))
        }
        _ => Ok((u16::from(code), 1)),
    }
}

/// Validated WOFF1 or WOFF2 container metadata and table directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WoffContainer {
    pub format: WoffFormat,
    pub flavor: SfntFlavor,
    pub length: u32,
    pub num_tables: u16,
    pub total_sfnt_size: u32,
    pub total_compressed_size: u32,
    pub major_version: u16,
    pub minor_version: u16,
    pub meta_offset: u32,
    pub meta_length: u32,
    pub meta_orig_length: u32,
    pub priv_offset: u32,
    pub priv_length: u32,
    pub tables: Vec<WoffTableEntry>,
}

impl WoffContainer {
    /// Validates and parses either a WOFF1 (`wOFF`) or WOFF2 (`wOF2`) container.
    pub fn parse(data: &[u8]) -> Result<Self, WoffError> {
        if data.len() < 4 {
            return Err(WoffError::BufferTooSmall);
        }
        let magic = read_u32_be(data, 0);
        match magic {
            WOFF1_MAGIC => Self::parse_woff1(data),
            WOFF2_MAGIC => Self::parse_woff2(data),
            other => Err(WoffError::InvalidMagic(other)),
        }
    }

    /// Validates and parses a WOFF1 (`wOFF`) container and its table directory.
    pub fn parse_woff1(data: &[u8]) -> Result<Self, WoffError> {
        if data.len() < WOFF1_HEADER_SIZE {
            return Err(WoffError::BufferTooSmall);
        }
        let magic = read_u32_be(data, 0);
        if magic != WOFF1_MAGIC {
            return Err(WoffError::InvalidMagic(magic));
        }
        let flavor_raw = read_u32_be(data, 4);
        let flavor = SfntFlavor::from_u32(flavor_raw)
            .filter(|f| !matches!(f, SfntFlavor::Collection))
            .ok_or(WoffError::UnsupportedFlavor(flavor_raw))?;

        let length = read_u32_be(data, 8);
        if length as usize != data.len() {
            return Err(WoffError::InvalidLength {
                declared: length,
                actual: data.len(),
            });
        }
        let num_tables = read_u16_be(data, 12);
        if num_tables == 0 {
            return Err(WoffError::ZeroTables);
        }
        if num_tables > MAX_WOFF_TABLES {
            return Err(WoffError::TooManyTables(num_tables));
        }
        let reserved = read_u16_be(data, 14);
        if reserved != 0 {
            return Err(WoffError::InvalidReservedField);
        }
        let total_sfnt_size = read_u32_be(data, 16);
        if total_sfnt_size > MAX_SFNT_BYTES {
            return Err(WoffError::SfntBombDetected {
                total_sfnt_size,
                max_allowed: MAX_SFNT_BYTES,
            });
        }
        let major_version = read_u16_be(data, 20);
        let minor_version = read_u16_be(data, 22);
        let meta_offset = read_u32_be(data, 24);
        let meta_length = read_u32_be(data, 28);
        let meta_orig_length = read_u32_be(data, 32);
        let priv_offset = read_u32_be(data, 36);
        let priv_length = read_u32_be(data, 40);

        let dir_bytes = (num_tables as usize)
            .checked_mul(WOFF1_TABLE_ENTRY_SIZE)
            .ok_or(WoffError::Overflow)?;
        let dir_end = WOFF1_HEADER_SIZE
            .checked_add(dir_bytes)
            .ok_or(WoffError::Overflow)?;
        if dir_end > data.len() {
            return Err(WoffError::TruncatedTableDirectory);
        }

        validate_optional_block(
            meta_offset,
            meta_length,
            Some(meta_orig_length),
            dir_end,
            data.len(),
            WoffError::InvalidMetadataBounds,
        )?;
        validate_optional_block(
            priv_offset,
            priv_length,
            None,
            dir_end,
            data.len(),
            WoffError::InvalidPrivateDataBounds,
        )?;

        let mut tables = Vec::with_capacity(num_tables as usize);
        let mut total_compressed_size: u32 = 0;
        let mut sfnt_accum: u32 = 12u32
            .checked_add(u32::from(num_tables) * 16)
            .ok_or(WoffError::Overflow)?;

        for i in 0..num_tables as usize {
            let off = WOFF1_HEADER_SIZE + i * WOFF1_TABLE_ENTRY_SIZE;
            let tag = [data[off], data[off + 1], data[off + 2], data[off + 3]];
            let tbl_offset = read_u32_be(data, off + 4);
            let comp_length = read_u32_be(data, off + 8);
            let orig_length = read_u32_be(data, off + 12);
            let orig_checksum = read_u32_be(data, off + 16);

            if comp_length > orig_length {
                return Err(WoffError::CompressedLargerThanOriginal { tag });
            }
            let end = (tbl_offset as usize)
                .checked_add(comp_length as usize)
                .ok_or(WoffError::Overflow)?;
            if (tbl_offset as usize) < dir_end || end > data.len() {
                return Err(WoffError::TableOutOfBounds { tag });
            }

            let padded_orig = align4_u32(orig_length).ok_or(WoffError::Overflow)?;
            sfnt_accum = sfnt_accum
                .checked_add(padded_orig)
                .ok_or(WoffError::Overflow)?;
            if sfnt_accum > MAX_SFNT_BYTES {
                return Err(WoffError::SfntBombDetected {
                    total_sfnt_size: sfnt_accum,
                    max_allowed: MAX_SFNT_BYTES,
                });
            }
            total_compressed_size = total_compressed_size
                .checked_add(comp_length)
                .ok_or(WoffError::Overflow)?;

            tables.push(WoffTableEntry {
                tag,
                offset: tbl_offset,
                comp_length,
                orig_length,
                orig_checksum,
                transform_version: 0,
                transformed: false,
            });
        }

        if total_sfnt_size < sfnt_accum {
            return Err(WoffError::InvalidLength {
                declared: total_sfnt_size,
                actual: sfnt_accum as usize,
            });
        }

        Ok(Self {
            format: WoffFormat::Woff1,
            flavor,
            length,
            num_tables,
            total_sfnt_size,
            total_compressed_size,
            major_version,
            minor_version,
            meta_offset,
            meta_length,
            meta_orig_length,
            priv_offset,
            priv_length,
            tables,
        })
    }

    /// Validates and parses a WOFF2 (`wOF2`) container and its `UIntBase128` table directory.
    pub fn parse_woff2(data: &[u8]) -> Result<Self, WoffError> {
        if data.len() < WOFF2_HEADER_SIZE {
            return Err(WoffError::BufferTooSmall);
        }
        let magic = read_u32_be(data, 0);
        if magic != WOFF2_MAGIC {
            return Err(WoffError::InvalidMagic(magic));
        }
        let flavor_raw = read_u32_be(data, 4);
        let flavor =
            SfntFlavor::from_u32(flavor_raw).ok_or(WoffError::UnsupportedFlavor(flavor_raw))?;

        let length = read_u32_be(data, 8);
        if length as usize != data.len() {
            return Err(WoffError::InvalidLength {
                declared: length,
                actual: data.len(),
            });
        }
        let num_tables = read_u16_be(data, 12);
        if num_tables == 0 {
            return Err(WoffError::ZeroTables);
        }
        if num_tables > MAX_WOFF_TABLES {
            return Err(WoffError::TooManyTables(num_tables));
        }
        let reserved = read_u16_be(data, 14);
        if reserved != 0 {
            return Err(WoffError::InvalidReservedField);
        }
        let total_sfnt_size = read_u32_be(data, 16);
        if total_sfnt_size > MAX_SFNT_BYTES {
            return Err(WoffError::SfntBombDetected {
                total_sfnt_size,
                max_allowed: MAX_SFNT_BYTES,
            });
        }
        let total_compressed_size = read_u32_be(data, 20);
        if total_compressed_size == 0 {
            return Err(WoffError::InvalidCompressedSize);
        }
        let major_version = read_u16_be(data, 24);
        let minor_version = read_u16_be(data, 26);
        let meta_offset = read_u32_be(data, 28);
        let meta_length = read_u32_be(data, 32);
        let meta_orig_length = read_u32_be(data, 36);
        let priv_offset = read_u32_be(data, 40);
        let priv_length = read_u32_be(data, 44);

        let mut cursor = WOFF2_HEADER_SIZE;
        let mut tables = Vec::with_capacity(num_tables as usize);
        let mut orig_sum: u32 = 0;

        for _ in 0..num_tables {
            let &flags = data
                .get(cursor)
                .ok_or(WoffError::TruncatedTableDirectory)?;
            cursor += 1;

            let known_idx = flags & 0x3F;
            let transform_version = (flags >> 6) & 0x03;

            let tag = if known_idx == 63 {
                if cursor + 4 > data.len() {
                    return Err(WoffError::TruncatedTableDirectory);
                }
                let t = [
                    data[cursor],
                    data[cursor + 1],
                    data[cursor + 2],
                    data[cursor + 3],
                ];
                cursor += 4;
                t
            } else if let Some(&known) = WOFF2_KNOWN_TAGS.get(known_idx as usize) {
                known
            } else {
                return Err(WoffError::InvalidKnownTagIndex(known_idx));
            };

            let (orig_length, used) = decode_uint_base128(&data[cursor..])?;
            cursor += used;

            // Per WOFF2 §5.1: glyf/loca are transformed at version 0 and null-transformed at 3;
            // all other tables are untransformed at version 0 and transformed at non-zero versions.
            let is_glyf_or_loca = tag == *b"glyf" || tag == *b"loca";
            let transformed = if is_glyf_or_loca {
                match transform_version {
                    0 => true,
                    3 => false,
                    v => {
                        return Err(WoffError::InvalidTransformVersion { tag, version: v });
                    }
                }
            } else {
                transform_version != 0
            };

            let comp_length = if transformed {
                let (xform_len, used_x) = decode_uint_base128(&data[cursor..])?;
                cursor += used_x;
                xform_len
            } else {
                orig_length
            };

            orig_sum = orig_sum
                .checked_add(orig_length)
                .ok_or(WoffError::Overflow)?;
            if orig_sum > MAX_SFNT_BYTES {
                return Err(WoffError::SfntBombDetected {
                    total_sfnt_size: orig_sum,
                    max_allowed: MAX_SFNT_BYTES,
                });
            }

            tables.push(WoffTableEntry {
                tag,
                offset: 0,
                comp_length,
                orig_length,
                orig_checksum: 0,
                transform_version,
                transformed,
            });
        }

        // Verify the compressed data stream fits within the container after the table directory.
        let compressed_end = cursor
            .checked_add(total_compressed_size as usize)
            .ok_or(WoffError::Overflow)?;
        if compressed_end > data.len() {
            return Err(WoffError::InvalidCompressedSize);
        }

        validate_optional_block(
            meta_offset,
            meta_length,
            Some(meta_orig_length),
            compressed_end,
            data.len(),
            WoffError::InvalidMetadataBounds,
        )?;
        validate_optional_block(
            priv_offset,
            priv_length,
            None,
            compressed_end,
            data.len(),
            WoffError::InvalidPrivateDataBounds,
        )?;

        Ok(Self {
            format: WoffFormat::Woff2,
            flavor,
            length,
            num_tables,
            total_sfnt_size,
            total_compressed_size,
            major_version,
            minor_version,
            meta_offset,
            meta_length,
            meta_orig_length,
            priv_offset,
            priv_length,
            tables,
        })
    }

    /// Finds a table entry by its 4-byte OpenType tag (e.g. `b"cmap"`, `b"GSUB"`).
    pub fn find_table(&self, tag: &[u8; 4]) -> Option<&WoffTableEntry> {
        self.tables.iter().find(|t| &t.tag == tag)
    }

    /// Returns `true` if the container declares the core required OpenType tables
    /// (`cmap`, `head`, `hhea`, `hmtx`, `maxp`, `name`, `OS/2`, `post`) plus either
    /// TrueType (`glyf` + `loca`) or CFF (`CFF ` or `CFF2`) outlines.
    pub fn has_required_sfnt_tables(&self) -> bool {
        const CORE: &[[u8; 4]] = &[
            *b"cmap", *b"head", *b"hhea", *b"hmtx", *b"maxp", *b"name", *b"OS/2", *b"post",
        ];
        let has_core = CORE.iter().all(|tag| self.find_table(tag).is_some());
        let has_outlines = (self.find_table(b"glyf").is_some()
            && self.find_table(b"loca").is_some())
            || self.find_table(b"CFF ").is_some()
            || self.find_table(b"CFF2").is_some();
        has_core && has_outlines
    }
}

fn validate_optional_block(
    offset: u32,
    length: u32,
    orig_length: Option<u32>,
    min_offset: usize,
    total_len: usize,
    err: WoffError,
) -> Result<(), WoffError> {
    if offset == 0 && length == 0 {
        if orig_length.unwrap_or(0) != 0 {
            return Err(err);
        }
        return Ok(());
    }
    if offset == 0 || length == 0 {
        return Err(err);
    }
    if let Some(orig) = orig_length {
        if orig > MAX_SFNT_BYTES {
            return Err(WoffError::SfntBombDetected {
                total_sfnt_size: orig,
                max_allowed: MAX_SFNT_BYTES,
            });
        }
    }
    let start = offset as usize;
    let end = start.checked_add(length as usize).ok_or(WoffError::Overflow)?;
    if start < min_offset || end > total_len {
        return Err(err);
    }
    Ok(())
}

#[inline]
fn align4_u32(val: u32) -> Option<u32> {
    let rem = val & 3;
    if rem == 0 {
        Some(val)
    } else {
        val.checked_add(4 - rem)
    }
}

#[inline]
fn read_u16_be(src: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([src[off], src[off + 1]])
}

#[inline]
fn read_u32_be(src: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]])
}

// ============================================================================
// 3. Origin-Scoped Dynamic WebFont Registry for SharedFontPool
// ============================================================================

/// Opaque deterministic identifier for a registered `@font-face` rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WebFontId(pub u64);

/// Lifecycle state of a registered WebFont face.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontLoadState {
    Unloaded,
    Loading { started_ms: u64 },
    Loaded,
    Failed,
}

/// Rendering directive computed from `FontLoadState` and CSS `font-display`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontDisplayAction {
    /// Use the loaded WebFont face immediately.
    UseWebFont,
    /// Hide text (invisible fallback) while inside the `font-display` block period.
    BlockInvisible,
    /// Paint with the system/fallback font (e.g. from [`SharedFontPool`]).
    UseFallback,
}

/// Memory budget configuration for [`WebFontRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegistryConfig {
    /// Maximum total cached WebFont payload bytes across all origins.
    pub max_total_bytes: usize,
    /// Maximum cached WebFont payload bytes for any single origin.
    pub max_origin_bytes: usize,
    /// Maximum byte size of a single WebFont payload.
    pub max_single_font_bytes: usize,
}

impl Default for RegistryConfig {
    fn default() -> Self {
        Self {
            max_total_bytes: 32 * 1024 * 1024,
            max_origin_bytes: 8 * 1024 * 1024,
            max_single_font_bytes: MAX_SFNT_BYTES as usize,
        }
    }
}

/// Accounting snapshot for [`WebFontRegistry`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RegistryStats {
    pub total_bytes: usize,
    pub registered_rules: usize,
    pub loaded_faces: usize,
    pub evictions: u64,
    pub origin_evictions: u64,
    pub global_evictions: u64,
}

/// Errors returned by [`WebFontRegistry`] mutation operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebFontError {
    UnknownFontId(WebFontId),
    PayloadTooLarge { size: usize, limit: usize },
    ContainerInvalid(WoffError),
}

/// Result of resolving a `(origin, family, weight, italic, codepoint)` query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WebFontMatch<'a> {
    pub id: WebFontId,
    pub rule: &'a FontFaceRule,
    pub state: FontLoadState,
    pub action: FontDisplayAction,
    pub payload: Option<&'a [u8]>,
}

struct RegisteredWebFont {
    id: WebFontId,
    origin_hash: u64,
    rule: FontFaceRule,
    state: FontLoadState,
    container: Option<WoffContainer>,
    payload: Option<Vec<u8>>,
    byte_size: usize,
    last_used_tick: u64,
    load_started_ms: Option<u64>,
    load_elapsed_ms: Option<u64>,
}

impl RegisteredWebFont {
    fn display_action(&self, now_ms: u64) -> FontDisplayAction {
        let block_ms = u64::from(self.rule.display.block_period_ms());
        let swap_ms = self.rule.display.swap_period_ms().map(u64::from);

        match self.state {
            FontLoadState::Loaded => {
                if let (Some(swap), Some(elapsed)) = (swap_ms, self.load_elapsed_ms) {
                    if elapsed > block_ms.saturating_add(swap) {
                        return FontDisplayAction::UseFallback;
                    }
                }
                FontDisplayAction::UseWebFont
            }
            FontLoadState::Loading { started_ms } => {
                let elapsed = now_ms.saturating_sub(started_ms);
                if elapsed < block_ms {
                    FontDisplayAction::BlockInvisible
                } else {
                    FontDisplayAction::UseFallback
                }
            }
            FontLoadState::Unloaded | FontLoadState::Failed => FontDisplayAction::UseFallback,
        }
    }
}

/// Origin-scoped dynamic WebFont cache with `unicode-range` subsetting,
/// `font-display` timeline enforcement, and deterministic LRU eviction.
pub struct WebFontRegistry {
    config: RegistryConfig,
    next_id: u64,
    tick: u64,
    entries: Vec<RegisteredWebFont>,
    origin_usage: BTreeMap<u64, usize>,
    total_bytes: usize,
    evictions: u64,
    origin_evictions: u64,
    global_evictions: u64,
}

impl Default for WebFontRegistry {
    fn default() -> Self {
        Self::new(RegistryConfig::default())
    }
}

impl WebFontRegistry {
    /// Creates a new registry with the specified memory budget.
    pub fn new(config: RegistryConfig) -> Self {
        Self {
            config,
            next_id: 1,
            tick: 0,
            entries: Vec::new(),
            origin_usage: BTreeMap::new(),
            total_bytes: 0,
            evictions: 0,
            origin_evictions: 0,
            global_evictions: 0,
        }
    }

    /// Registers a parsed `@font-face` rule scoped to `origin`.
    pub fn register_rule(&mut self, origin: &str, rule: FontFaceRule) -> WebFontId {
        let id = WebFontId(self.next_id);
        self.next_id += 1;
        let origin_hash = origin_key(origin);
        self.entries.push(RegisteredWebFont {
            id,
            origin_hash,
            rule,
            state: FontLoadState::Unloaded,
            container: None,
            payload: None,
            byte_size: 0,
            last_used_tick: 0,
            load_started_ms: None,
            load_elapsed_ms: None,
        });
        id
    }

    /// Parses all `@font-face` rules in `css` and registers them under `origin`.
    pub fn register_css(&mut self, origin: &str, css: &str) -> Vec<WebFontId> {
        FontFaceRule::parse_stylesheet(css)
            .into_iter()
            .map(|rule| self.register_rule(origin, rule))
            .collect()
    }

    /// Marks `id` as actively loading starting at `now_ms`.
    pub fn begin_load(&mut self, id: WebFontId, now_ms: u64) -> Result<(), WebFontError> {
        let entry = self
            .entries
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or(WebFontError::UnknownFontId(id))?;
        entry.state = FontLoadState::Loading { started_ms: now_ms };
        entry.load_started_ms = Some(now_ms);
        entry.load_elapsed_ms = None;
        Ok(())
    }

    /// Marks `id` as failed to load and drops any cached payload.
    pub fn fail_load(&mut self, id: WebFontId) -> Result<(), WebFontError> {
        let idx = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or(WebFontError::UnknownFontId(id))?;
        self.drop_payload_at(idx);
        self.entries[idx].state = FontLoadState::Failed;
        Ok(())
    }

    /// Validates a WOFF1/WOFF2 container payload, enforces per-origin and global
    /// LRU memory budgets, and stores it under `id`.
    pub fn commit_woff_payload(
        &mut self,
        id: WebFontId,
        woff_bytes: Vec<u8>,
        now_ms: u64,
    ) -> Result<WoffContainer, WebFontError> {
        let container = WoffContainer::parse(&woff_bytes).map_err(WebFontError::ContainerInvalid)?;
        self.commit_validated_payload(id, woff_bytes, Some(container.clone()), now_ms)?;
        Ok(container)
    }

    /// Stores a raw SFNT (TrueType/OpenType) payload under `id`, enforcing memory caps and LRU eviction.
    pub fn commit_sfnt_payload(
        &mut self,
        id: WebFontId,
        sfnt_bytes: Vec<u8>,
        now_ms: u64,
    ) -> Result<(), WebFontError> {
        self.commit_validated_payload(id, sfnt_bytes, None, now_ms)
    }

    fn commit_validated_payload(
        &mut self,
        id: WebFontId,
        payload: Vec<u8>,
        container: Option<WoffContainer>,
        now_ms: u64,
    ) -> Result<(), WebFontError> {
        let idx = self
            .entries
            .iter()
            .position(|e| e.id == id)
            .ok_or(WebFontError::UnknownFontId(id))?;

        let new_size = payload.len();
        let single_limit = self
            .config
            .max_single_font_bytes
            .min(self.config.max_origin_bytes)
            .min(self.config.max_total_bytes);
        if new_size > single_limit {
            return Err(WebFontError::PayloadTooLarge {
                size: new_size,
                limit: single_limit,
            });
        }

        // Release any previous payload owned by this entry before accounting.
        self.drop_payload_at(idx);

        let origin_hash = self.entries[idx].origin_hash;

        // 1. Enforce per-origin cap with deterministic LRU eviction.
        while self.origin_bytes_by_hash(origin_hash) + new_size > self.config.max_origin_bytes {
            let Some(victim) = self.find_lru_victim(Some(origin_hash), id) else {
                return Err(WebFontError::PayloadTooLarge {
                    size: new_size,
                    limit: self.config.max_origin_bytes,
                });
            };
            self.drop_payload_at(victim);
            self.entries[victim].state = FontLoadState::Unloaded;
            self.evictions += 1;
            self.origin_evictions += 1;
        }

        // 2. Enforce global cap with deterministic LRU eviction across all origins.
        while self.total_bytes + new_size > self.config.max_total_bytes {
            let Some(victim) = self.find_lru_victim(None, id) else {
                return Err(WebFontError::PayloadTooLarge {
                    size: new_size,
                    limit: self.config.max_total_bytes,
                });
            };
            self.drop_payload_at(victim);
            self.entries[victim].state = FontLoadState::Unloaded;
            self.evictions += 1;
            self.global_evictions += 1;
        }

        let tick = self.next_tick();
        let entry = &mut self.entries[idx];
        let elapsed = entry
            .load_started_ms
            .map(|started| now_ms.saturating_sub(started));
        entry.payload = Some(payload);
        entry.container = container;
        entry.byte_size = new_size;
        entry.last_used_tick = tick;
        entry.load_elapsed_ms = elapsed;
        entry.state = FontLoadState::Loaded;

        self.total_bytes += new_size;
        *self.origin_usage.entry(origin_hash).or_insert(0) += new_size;
        Ok(())
    }

    /// Resolves the best matching `@font-face` rule for `(origin, family, weight, italic, codepoint)`,
    /// applying `unicode-range` subsetting, `font-display` timing, and LRU touch tracking.
    pub fn resolve(
        &mut self,
        origin: &str,
        family: &str,
        weight: u16,
        italic: bool,
        codepoint: u32,
        now_ms: u64,
    ) -> Option<WebFontMatch<'_>> {
        let origin_hash = origin_key(origin);
        let fam_hash = family_hash(family);

        let mut best_idx: Option<usize> = None;
        let mut best_key: Option<(u8, u16, u8)> = None;

        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.origin_hash != origin_hash || entry.rule.family_hash != fam_hash {
                continue;
            }
            if !entry.rule.covers_codepoint(codepoint) {
                continue;
            }
            let slant_penalty: u8 = if entry.rule.style.is_slanted() == italic {
                0
            } else {
                1
            };
            let weight_dist = entry.rule.weight.distance(weight);
            let state_penalty: u8 = match entry.state {
                FontLoadState::Loaded => 0,
                FontLoadState::Loading { .. } => 1,
                FontLoadState::Unloaded => 2,
                FontLoadState::Failed => 3,
            };
            let key = (slant_penalty, weight_dist, state_penalty);
            // `<=` gives later-declared CSS rules precedence on exact ties (CSS cascade).
            if best_key.map_or(true, |bk| key <= bk) {
                best_key = Some(key);
                best_idx = Some(idx);
            }
        }

        let idx = best_idx?;
        let tick = self.next_tick();
        self.entries[idx].last_used_tick = tick;

        let entry = &self.entries[idx];
        let action = entry.display_action(now_ms);
        let payload = if action == FontDisplayAction::UseWebFont {
            entry.payload.as_deref()
        } else {
            None
        };
        Some(WebFontMatch {
            id: entry.id,
            rule: &entry.rule,
            state: entry.state,
            action,
            payload,
        })
    }

    /// Resolves font bytes for `(origin, family, weight, italic, codepoint)`, falling back
    /// to [`SharedFontPool`] whenever `font-display` dictates `UseFallback` or no WebFont
    /// rule matches. Returns `None` during `BlockInvisible` or when neither source has a face.
    pub fn resolve_with_pool<'a>(
        &'a mut self,
        origin: &str,
        family: &str,
        weight: u16,
        italic: bool,
        codepoint: u32,
        now_ms: u64,
        pool: Option<&'a SharedFontPool<'a>>,
    ) -> Option<&'a [u8]> {
        if let Some(m) = self.resolve(origin, family, weight, italic, codepoint, now_ms) {
            match m.action {
                FontDisplayAction::UseWebFont => return m.payload,
                FontDisplayAction::BlockInvisible => return None,
                FontDisplayAction::UseFallback => {}
            }
        }
        let pool = pool?;
        pool.find_best(family_hash(family), weight, italic)
            .map(|(_, bytes)| bytes)
    }

    /// Returns the current [`FontLoadState`] for `id`.
    pub fn state(&self, id: WebFontId) -> Option<FontLoadState> {
        self.entries.iter().find(|e| e.id == id).map(|e| e.state)
    }

    /// Evicts all cached payloads belonging to `origin` and returns the number of freed bytes.
    pub fn evict_origin(&mut self, origin: &str) -> usize {
        let origin_hash = origin_key(origin);
        let mut freed = 0usize;
        for idx in 0..self.entries.len() {
            if self.entries[idx].origin_hash == origin_hash && self.entries[idx].byte_size > 0 {
                freed += self.entries[idx].byte_size;
                self.drop_payload_at(idx);
                self.entries[idx].state = FontLoadState::Unloaded;
                self.evictions += 1;
                self.origin_evictions += 1;
            }
        }
        freed
    }

    /// Returns the number of cached payload bytes currently attributed to `origin`.
    pub fn origin_bytes(&self, origin: &str) -> usize {
        self.origin_bytes_by_hash(origin_key(origin))
    }

    /// Returns the total cached payload bytes across all origins.
    pub const fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Returns a snapshot of registry memory and eviction statistics.
    pub fn stats(&self) -> RegistryStats {
        let loaded_faces = self
            .entries
            .iter()
            .filter(|e| e.state == FontLoadState::Loaded && e.payload.is_some())
            .count();
        RegistryStats {
            total_bytes: self.total_bytes,
            registered_rules: self.entries.len(),
            loaded_faces,
            evictions: self.evictions,
            origin_evictions: self.origin_evictions,
            global_evictions: self.global_evictions,
        }
    }

    fn origin_bytes_by_hash(&self, origin_hash: u64) -> usize {
        self.origin_usage.get(&origin_hash).copied().unwrap_or(0)
    }

    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn drop_payload_at(&mut self, idx: usize) {
        let size = self.entries[idx].byte_size;
        if size == 0 {
            return;
        }
        let origin_hash = self.entries[idx].origin_hash;
        self.entries[idx].payload = None;
        self.entries[idx].container = None;
        self.entries[idx].byte_size = 0;
        self.total_bytes = self.total_bytes.saturating_sub(size);
        if let Some(usage) = self.origin_usage.get_mut(&origin_hash) {
            *usage = usage.saturating_sub(size);
            if *usage == 0 {
                self.origin_usage.remove(&origin_hash);
            }
        }
    }

    /// Finds the deterministic LRU victim (oldest `last_used_tick`, tie-broken by lowest `id`).
    fn find_lru_victim(&self, origin_filter: Option<u64>, exclude_id: WebFontId) -> Option<usize> {
        let mut victim: Option<(usize, u64, WebFontId)> = None;
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.id == exclude_id || entry.byte_size == 0 {
                continue;
            }
            if let Some(target_origin) = origin_filter {
                if entry.origin_hash != target_origin {
                    continue;
                }
            }
            let cand = (entry.last_used_tick, entry.id);
            if victim.map_or(true, |(_, tick, vid)| cand < (tick, vid)) {
                victim = Some((idx, entry.last_used_tick, entry.id));
            }
        }
        victim.map(|(idx, _, _)| idx)
    }
}

fn origin_key(origin: &str) -> u64 {
    fnv1a_64(origin.trim().as_bytes())
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// Encodes a `u32` as WOFF2 `UIntBase128`.
    fn encode_uint_base128(mut val: u32) -> Vec<u8> {
        let mut chunks = Vec::new();
        chunks.push((val & 0x7F) as u8);
        val >>= 7;
        while val > 0 {
            chunks.push(((val & 0x7F) as u8) | 0x80);
            val >>= 7;
        }
        chunks.reverse();
        chunks
    }

    /// Builds a valid synthetic WOFF1 container with the given `(tag, comp_len, orig_len)` tables.
    fn build_woff1(flavor: u32, tables: &[([u8; 4], u32, u32)]) -> Vec<u8> {
        let dir_end = WOFF1_HEADER_SIZE + tables.len() * WOFF1_TABLE_ENTRY_SIZE;
        let mut body = Vec::new();
        let mut entries = Vec::new();
        let mut total_sfnt_size: u32 = 12 + (tables.len() as u32) * 16;

        for &(tag, comp_len, orig_len) in tables {
            let offset = (dir_end + body.len()) as u32;
            body.resize(body.len() + comp_len as usize, 0xAB);
            while body.len() % 4 != 0 {
                body.push(0);
            }
            total_sfnt_size += align4_u32(orig_len).unwrap();
            entries.push((tag, offset, comp_len, orig_len, 0x1234_5678u32));
        }

        let total_len = (dir_end + body.len()) as u32;
        let mut out = Vec::with_capacity(total_len as usize);
        out.extend_from_slice(&WOFF1_MAGIC.to_be_bytes());
        out.extend_from_slice(&flavor.to_be_bytes());
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // reserved
        out.extend_from_slice(&total_sfnt_size.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // major
        out.extend_from_slice(&0u16.to_be_bytes()); // minor
        out.extend_from_slice(&0u32.to_be_bytes()); // metaOffset
        out.extend_from_slice(&0u32.to_be_bytes()); // metaLength
        out.extend_from_slice(&0u32.to_be_bytes()); // metaOrigLength
        out.extend_from_slice(&0u32.to_be_bytes()); // privOffset
        out.extend_from_slice(&0u32.to_be_bytes()); // privLength

        for (tag, offset, comp_len, orig_len, checksum) in entries {
            out.extend_from_slice(&tag);
            out.extend_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&comp_len.to_be_bytes());
            out.extend_from_slice(&orig_len.to_be_bytes());
            out.extend_from_slice(&checksum.to_be_bytes());
        }
        out.extend_from_slice(&body);
        out
    }

    /// Builds a valid synthetic WOFF2 container with `(known_idx, transform_ver, custom_tag, orig_len, xform_len)` entries.
    fn build_woff2(
        flavor: u32,
        total_sfnt_size: u32,
        compressed_payload: &[u8],
        tables: &[(u8, u8, Option<[u8; 4]>, u32, Option<u32>)],
    ) -> Vec<u8> {
        let mut dir = Vec::new();
        for &(known_idx, xform_ver, custom_tag, orig_len, xform_len) in tables {
            let flags = (known_idx & 0x3F) | ((xform_ver & 0x03) << 6);
            dir.push(flags);
            if known_idx == 63 {
                dir.extend_from_slice(&custom_tag.expect("custom tag"));
            }
            dir.extend_from_slice(&encode_uint_base128(orig_len));
            if let Some(xl) = xform_len {
                dir.extend_from_slice(&encode_uint_base128(xl));
            }
        }

        let total_len = (WOFF2_HEADER_SIZE + dir.len() + compressed_payload.len()) as u32;
        let mut out = Vec::with_capacity(total_len as usize);
        out.extend_from_slice(&WOFF2_MAGIC.to_be_bytes());
        out.extend_from_slice(&flavor.to_be_bytes());
        out.extend_from_slice(&total_len.to_be_bytes());
        out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes()); // reserved
        out.extend_from_slice(&total_sfnt_size.to_be_bytes());
        out.extend_from_slice(&(compressed_payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes()); // major
        out.extend_from_slice(&0u16.to_be_bytes()); // minor
        out.extend_from_slice(&0u32.to_be_bytes()); // metaOffset
        out.extend_from_slice(&0u32.to_be_bytes()); // metaLength
        out.extend_from_slice(&0u32.to_be_bytes()); // metaOrigLength
        out.extend_from_slice(&0u32.to_be_bytes()); // privOffset
        out.extend_from_slice(&0u32.to_be_bytes()); // privLength
        out.extend_from_slice(&dir);
        out.extend_from_slice(compressed_payload);
        out
    }

    #[test]
    fn parse_font_face_multiple_src_and_variable_weight_range() {
        let css = r#"
            /* Inter Variable */
            @font-face {
                font-family: 'Inter Variable';
                src: local('Inter'),
                     url("https://cdn.example.com/inter.woff") format('woff'),
                     url('https://cdn.example.com/inter.woff2') format("woff2"),
                     url(/fonts/inter.ttf) format('truetype');
                font-weight: 100 900;
                font-style: oblique 12deg;
                font-display: swap;
            }
        "#;
        let rule = FontFaceRule::parse_css(css).expect("valid @font-face");
        assert_eq!(rule.family, "Inter Variable");
        assert_eq!(rule.family_hash, family_hash("inter variable"));
        assert_eq!(rule.weight, FontWeightRange { min: 100, max: 900 });
        assert!(rule.weight.contains(400));
        assert!(rule.weight.contains(700));
        assert_eq!(rule.style, FontStyle::Oblique(12));
        assert_eq!(rule.display, FontDisplay::Swap);
        assert_eq!(rule.sources.len(), 4);
        assert_eq!(rule.sources[0], FontSrc::Local("Inter".to_string()));
        assert_eq!(
            rule.preferred_url_src(),
            Some(&FontSrc::Url {
                url: "https://cdn.example.com/inter.woff2".to_string(),
                format: Some(FontFormatHint::Woff2),
            })
        );
    }

    #[test]
    fn parse_unicode_range_wildcards_ranges_and_single_codepoints() {
        let css = r#"
            @font-face {
                font-family: "Subset Sans";
                src: url('https://cdn.example.com/subset.woff2') format('woff2');
                unicode-range: U+26, U+0025-00FF, U+4??, u+1f6??;
                font-display: fallback;
            }
        "#;
        let rule = FontFaceRule::parse_css(css).expect("valid subset rule");
        assert_eq!(rule.unicode_ranges.len(), 4);
        assert_eq!(rule.unicode_ranges[0], UnicodeRange { start: 0x26, end: 0x26 });
        assert_eq!(rule.unicode_ranges[1], UnicodeRange { start: 0x25, end: 0xFF });
        assert_eq!(rule.unicode_ranges[2], UnicodeRange { start: 0x400, end: 0x4FF });
        assert_eq!(
            rule.unicode_ranges[3],
            UnicodeRange {
                start: 0x1F600,
                end: 0x1F6FF
            }
        );
        assert!(rule.covers_codepoint(0x410)); // Cyrillic 'А' in U+4??
        assert!(rule.covers_codepoint(0x1F600)); // Emoji in U+1F6??
        assert!(!rule.covers_codepoint(0x0391)); // Greek 'Α' outside ranges

        // Reject malformed wildcards (hex digit after '?') and inverted ranges.
        assert_eq!(UnicodeRange::parse_single("U+4?1"), None);
        assert_eq!(UnicodeRange::parse_single("U+00FF-0025"), None);
    }

    #[test]
    fn parse_font_face_data_uri_with_semicolon_and_stylesheet_extraction() {
        let stylesheet = r#"
            body { color: #fff; }
            @font-face {
                font-family: "InlineMono";
                src: url("data:font/woff2;base64,d09GMgABAAAA") format('woff2');
                font-weight: bold;
                font-style: italic;
                font-display: optional;
            }
            @font-face {
                font-family: "InlineMono";
                src: url('/mono-reg.otf') format('opentype');
                font-weight: normal;
                font-style: normal;
                font-display: block;
            }
        "#;
        let rules = FontFaceRule::parse_stylesheet(stylesheet);
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].weight, FontWeightRange { min: 700, max: 700 });
        assert_eq!(rules[0].style, FontStyle::Italic);
        assert_eq!(rules[0].display, FontDisplay::Optional);
        assert_eq!(
            rules[0].sources[0],
            FontSrc::Url {
                url: "data:font/woff2;base64,d09GMgABAAAA".to_string(),
                format: Some(FontFormatHint::Woff2),
            }
        );
        assert_eq!(rules[1].weight, FontWeightRange { min: 400, max: 400 });
        assert_eq!(rules[1].display, FontDisplay::Block);
    }

    #[test]
    fn woff1_valid_header_and_table_directory_parsing() {
        let bytes = build_woff1(
            SFNT_FLAVOR_TRUETYPE,
            &[
                (*b"OS/2", 48, 96),
                (*b"cmap", 64, 128),
                (*b"glyf", 200, 512),
                (*b"head", 40, 54),
                (*b"hhea", 24, 36),
                (*b"hmtx", 60, 120),
                (*b"loca", 32, 64),
                (*b"maxp", 20, 32),
                (*b"name", 80, 160),
                (*b"post", 28, 32),
            ],
        );
        let parsed = WoffContainer::parse(&bytes).expect("valid WOFF1");
        assert_eq!(parsed.format, WoffFormat::Woff1);
        assert_eq!(parsed.flavor, SfntFlavor::TrueType);
        assert_eq!(parsed.num_tables, 10);
        assert!(parsed.has_required_sfnt_tables());
        let cmap = parsed.find_table(b"cmap").expect("cmap table");
        assert_eq!(cmap.comp_length, 64);
        assert_eq!(cmap.orig_length, 128);
        assert_eq!(cmap.orig_checksum, 0x1234_5678);
    }

    #[test]
    fn woff2_valid_header_known_tags_and_custom_tag_parsing() {
        // Indices: 0=cmap, 1=head, 2=hhea, 3=hmtx, 4=maxp, 5=name, 6=OS/2, 7=post,
        //          10=glyf (transformed at v0), 11=loca (transformed at v0),
        //          27=GPOS, 28=GSUB, 63=custom "TEST".
        let payload = vec![0x5Au8; 128];
        let bytes = build_woff2(
            SFNT_FLAVOR_TRUETYPE,
            4096,
            &payload,
            &[
                (0, 0, None, 320, None),
                (1, 0, None, 54, None),
                (2, 0, None, 36, None),
                (3, 0, None, 200, None),
                (4, 0, None, 32, None),
                (5, 0, None, 180, None),
                (6, 0, None, 96, None),
                (7, 0, None, 32, None),
                (10, 0, None, 1200, Some(740)),
                (11, 0, None, 160, Some(0)),
                (27, 0, None, 256, None),
                (28, 0, None, 300, None),
                (63, 0, Some(*b"TEST"), 48, None),
            ],
        );
        let parsed = WoffContainer::parse(&bytes).expect("valid WOFF2");
        assert_eq!(parsed.format, WoffFormat::Woff2);
        assert_eq!(parsed.flavor, SfntFlavor::TrueType);
        assert_eq!(parsed.num_tables, 13);
        assert_eq!(parsed.total_compressed_size, 128);
        assert!(parsed.has_required_sfnt_tables());

        let glyf = parsed.find_table(b"glyf").expect("glyf");
        assert!(glyf.transformed);
        assert_eq!(glyf.orig_length, 1200);
        assert_eq!(glyf.comp_length, 740);

        let gsub = parsed.find_table(b"GSUB").expect("GSUB");
        assert!(!gsub.transformed);
        assert_eq!(gsub.orig_length, 300);

        let custom = parsed.find_table(b"TEST").expect("custom TEST");
        assert_eq!(custom.orig_length, 48);
    }

    #[test]
    fn woff2_uint_base128_and_255_uint16_decoding_and_rejection() {
        // UIntBase128 roundtrip
        for &val in &[0u32, 127, 128, 16_383, 16_384, 1_048_576, u32::MAX] {
            let enc = encode_uint_base128(val);
            let (dec, used) = decode_uint_base128(&enc).expect("decode UIntBase128");
            assert_eq!(dec, val);
            assert_eq!(used, enc.len());
        }
        // Reject leading zero (0x80) and overflow (> u32::MAX)
        assert_eq!(decode_uint_base128(&[0x80, 0x01]), Err(WoffError::InvalidVarInt));
        assert_eq!(
            decode_uint_base128(&[0x90, 0x80, 0x80, 0x80, 0x00]),
            Err(WoffError::InvalidVarInt)
        );

        // 255UInt16 spec encodings
        assert_eq!(decode_255_uint16(&[42]), Ok((42, 1)));
        assert_eq!(decode_255_uint16(&[255, 10]), Ok((263, 2)));
        assert_eq!(decode_255_uint16(&[254, 10]), Ok((516, 2)));
        assert_eq!(decode_255_uint16(&[253, 0x12, 0x34]), Ok((0x1234, 3)));
        assert_eq!(decode_255_uint16(&[253, 0x12]), Err(WoffError::InvalidVarInt));
    }

    #[test]
    fn rejects_malformed_magic_length_and_sfnt_decompression_bombs() {
        // 1. Bad magic
        let mut bad_magic = build_woff1(SFNT_FLAVOR_CFF, &[(*b"CFF ", 32, 64)]);
        bad_magic[0..4].copy_from_slice(b"NOPE");
        assert_eq!(
            WoffContainer::parse(&bad_magic),
            Err(WoffError::InvalidMagic(u32::from_be_bytes(*b"NOPE")))
        );

        // 2. Declared length mismatch
        let mut bad_len = build_woff1(SFNT_FLAVOR_CFF, &[(*b"CFF ", 32, 64)]);
        let wrong_len = (bad_len.len() as u32) + 16;
        bad_len[8..12].copy_from_slice(&wrong_len.to_be_bytes());
        assert_eq!(
            WoffContainer::parse(&bad_len),
            Err(WoffError::InvalidLength {
                declared: wrong_len,
                actual: bad_len.len()
            })
        );

        // 3. WOFF2 SFNT decompression bomb (> 16 MiB)
        let bomb_size = MAX_SFNT_BYTES + 1;
        let woff2_bomb = build_woff2(
            SFNT_FLAVOR_CFF,
            bomb_size,
            &[1, 2, 3, 4],
            &[(13, 0, None, 1024, None)],
        );
        assert_eq!(
            WoffContainer::parse(&woff2_bomb),
            Err(WoffError::SfntBombDetected {
                total_sfnt_size: bomb_size,
                max_allowed: MAX_SFNT_BYTES
            })
        );

        // 4. WOFF1 compressed length larger than original length
        let mut bad_comp = build_woff1(SFNT_FLAVOR_CFF, &[(*b"CFF ", 32, 64)]);
        // Patch table 0 compLength (offset 44 + 8) to 128 > origLength(64)
        bad_comp[WOFF1_HEADER_SIZE + 8..WOFF1_HEADER_SIZE + 12]
            .copy_from_slice(&128u32.to_be_bytes());
        assert_eq!(
            WoffContainer::parse(&bad_comp),
            Err(WoffError::CompressedLargerThanOriginal { tag: *b"CFF " })
        );
    }

    #[test]
    fn registry_unicode_range_subset_matching_and_origin_isolation() {
        let mut reg = WebFontRegistry::default();
        let origin_a = "https://alpha.example";
        let origin_b = "https://beta.example";

        let latin_rule = FontFaceRule::parse_css(
            r#"@font-face {
                font-family: "News Sans";
                src: url('/latin.woff2') format('woff2');
                font-weight: 400 700;
                unicode-range: U+0000-00FF;
                font-display: swap;
            }"#,
        )
        .unwrap();
        let cyrillic_rule = FontFaceRule::parse_css(
            r#"@font-face {
                font-family: "News Sans";
                src: url('/cyrillic.woff2') format('woff2');
                font-weight: 400 700;
                unicode-range: U+0400-04FF;
                font-display: swap;
            }"#,
        )
        .unwrap();

        let id_latin = reg.register_rule(origin_a, latin_rule);
        let id_cyrillic = reg.register_rule(origin_a, cyrillic_rule);

        let woff_latin = build_woff2(SFNT_FLAVOR_CFF, 512, &[1u8; 32], &[(13, 0, None, 256, None)]);
        let woff_cyr = build_woff2(SFNT_FLAVOR_CFF, 512, &[2u8; 40], &[(13, 0, None, 256, None)]);
        reg.commit_woff_payload(id_latin, woff_latin.clone(), 10)
            .unwrap();
        reg.commit_woff_payload(id_cyrillic, woff_cyr.clone(), 12)
            .unwrap();

        // Latin 'A' selects the Latin subset
        let m_latin = reg
            .resolve(origin_a, "news sans", 600, false, 'A' as u32, 20)
            .expect("latin match");
        assert_eq!(m_latin.id, id_latin);
        assert_eq!(m_latin.action, FontDisplayAction::UseWebFont);
        assert_eq!(m_latin.payload, Some(woff_latin.as_slice()));

        // Cyrillic 'Д' (U+0414) selects the Cyrillic subset
        let m_cyr = reg
            .resolve(origin_a, "News Sans", 500, false, 0x0414, 20)
            .expect("cyrillic match");
        assert_eq!(m_cyr.id, id_cyrillic);
        assert_eq!(m_cyr.payload, Some(woff_cyr.as_slice()));

        // Codepoint outside both subsets does not match
        assert!(reg
            .resolve(origin_a, "News Sans", 400, false, 0x4E2D, 20)
            .is_none());

        // Different origin cannot see origin_a's WebFonts
        assert!(reg
            .resolve(origin_b, "News Sans", 400, false, 'A' as u32, 20)
            .is_none());
    }

    #[test]
    fn registry_font_display_block_swap_fallback_and_optional_timelines() {
        let mut reg = WebFontRegistry::default();
        let origin = "https://display.example";

        let block_id = reg.register_rule(
            origin,
            FontFaceRule::parse_css(
                r#"@font-face {
                    font-family: "BlockFont";
                    src: url('/b.woff2') format('woff2');
                    font-display: block;
                }"#,
            )
            .unwrap(),
        );
        let swap_id = reg.register_rule(
            origin,
            FontFaceRule::parse_css(
                r#"@font-face {
                    font-family: "SwapFont";
                    src: url('/s.woff2') format('woff2');
                    font-display: swap;
                }"#,
            )
            .unwrap(),
        );
        let opt_id = reg.register_rule(
            origin,
            FontFaceRule::parse_css(
                r#"@font-face {
                    font-family: "OptFont";
                    src: url('/o.woff2') format('woff2');
                    font-display: optional;
                }"#,
            )
            .unwrap(),
        );

        reg.begin_load(block_id, 1000).unwrap();
        reg.begin_load(swap_id, 1000).unwrap();
        reg.begin_load(opt_id, 1000).unwrap();

        // At t = 1500 (500ms elapsed): BlockFont is still in 3000ms block period -> invisible.
        assert_eq!(
            reg.resolve(origin, "BlockFont", 400, false, 'A' as u32, 1500)
                .unwrap()
                .action,
            FontDisplayAction::BlockInvisible
        );
        // At t = 4100 (3100ms elapsed): BlockFont block period expired -> fallback.
        assert_eq!(
            reg.resolve(origin, "BlockFont", 400, false, 'A' as u32, 4100)
                .unwrap()
                .action,
            FontDisplayAction::UseFallback
        );
        // SwapFont has 0ms block period -> immediately uses fallback while loading.
        assert_eq!(
            reg.resolve(origin, "SwapFont", 400, false, 'A' as u32, 1005)
                .unwrap()
                .action,
            FontDisplayAction::UseFallback
        );
        // OptFont finishes after its 100ms block + 0ms swap window (at t=1250) -> stays on fallback.
        reg.commit_sfnt_payload(opt_id, vec![0u8; 64], 1250).unwrap();
        assert_eq!(
            reg.resolve(origin, "OptFont", 400, false, 'A' as u32, 1300)
                .unwrap()
                .action,
            FontDisplayAction::UseFallback
        );
    }

    #[test]
    fn registry_enforces_per_origin_and_global_lru_eviction_under_memory_pressure() {
        let mut reg = WebFontRegistry::new(RegistryConfig {
            max_total_bytes: 500,
            max_origin_bytes: 300,
            max_single_font_bytes: 300,
        });

        let origin_a = "https://a.example";
        let origin_b = "https://b.example";

        let make_rule = |fam: &str| {
            FontFaceRule::parse_css(&alloc::format!(
                "@font-face {{ font-family: '{}'; src: url('/{}.woff2') format('woff2'); }}",
                fam,
                fam
            ))
            .unwrap()
        };

        let a1 = reg.register_rule(origin_a, make_rule("A1"));
        let a2 = reg.register_rule(origin_a, make_rule("A2"));
        let a3 = reg.register_rule(origin_a, make_rule("A3"));
        let b1 = reg.register_rule(origin_b, make_rule("B1"));
        let b2 = reg.register_rule(origin_b, make_rule("B2"));

        // Load A1 (150B) and A2 (150B) -> origin_a = 300B (at cap).
        reg.commit_sfnt_payload(a1, vec![1u8; 150], 10).unwrap();
        reg.commit_sfnt_payload(a2, vec![2u8; 150], 20).unwrap();
        assert_eq!(reg.origin_bytes(origin_a), 300);

        // Touch A1 so A2 becomes the LRU face inside origin_a.
        let _ = reg.resolve(origin_a, "A1", 400, false, 'A' as u32, 30);

        // Loading A3 (150B) exceeds origin_a's 300B cap -> must evict A2 (LRU), keeping A1.
        reg.commit_sfnt_payload(a3, vec![3u8; 150], 40).unwrap();
        assert_eq!(reg.origin_bytes(origin_a), 300);
        assert_eq!(reg.state(a1), Some(FontLoadState::Loaded));
        assert_eq!(reg.state(a2), Some(FontLoadState::Unloaded));
        assert_eq!(reg.state(a3), Some(FontLoadState::Loaded));
        assert_eq!(reg.stats().origin_evictions, 1);

        // Now load B1 (200B) -> total = 500B (at global cap).
        reg.commit_sfnt_payload(b1, vec![4u8; 200], 50).unwrap();
        assert_eq!(reg.total_bytes(), 500);

        // Loading B2 (100B) fits in origin_b (200 + 100 <= 300) but exceeds global 500B cap:
        // must evict global LRU (A1, touched at tick 3 < A3 at tick 4 < B1 at tick 5).
        reg.commit_sfnt_payload(b2, vec![5u8; 100], 60).unwrap();
        assert_eq!(reg.state(a1), Some(FontLoadState::Unloaded));
        assert_eq!(reg.state(a3), Some(FontLoadState::Loaded));
        assert_eq!(reg.state(b1), Some(FontLoadState::Loaded));
        assert_eq!(reg.state(b2), Some(FontLoadState::Loaded));
        assert_eq!(reg.total_bytes(), 450);
        assert_eq!(reg.stats().global_evictions, 1);

        // Oversized single font is rejected without evicting existing entries.
        let too_big = reg.register_rule(origin_b, make_rule("Bomb"));
        assert_eq!(
            reg.commit_sfnt_payload(too_big, vec![9u8; 301], 70),
            Err(WebFontError::PayloadTooLarge {
                size: 301,
                limit: 300
            })
        );
        assert_eq!(reg.total_bytes(), 450);
    }

    #[test]
    fn registry_falls_back_to_shared_font_pool_when_unloaded_or_failed() {
        use crate::shared_pool::{pack_pool, required_pool_size, FontSpec, SharedFontPool};
        use crate::Weight;

        let fallback_ttf = b"OTTO-system-shared-pool-face-bytes";
        let specs = [FontSpec::new("Brand Sans", Weight::Regular, false, fallback_ttf)];
        let size = required_pool_size(&specs).unwrap();
        let mut pool_buf = vec![0u8; size];
        pack_pool(&specs, &mut pool_buf).unwrap();
        let pool = SharedFontPool::from_bytes_verified(&pool_buf).unwrap();

        let mut reg = WebFontRegistry::default();
        let origin = "https://pool.example";
        let id = reg.register_rule(
            origin,
            FontFaceRule::parse_css(
                r#"@font-face {
                    font-family: "Brand Sans";
                    src: url('/brand.woff2') format('woff2');
                    font-display: swap;
                }"#,
            )
            .unwrap(),
        );
        reg.begin_load(id, 0).unwrap();

        // While loading under font-display: swap, resolve_with_pool returns SharedFontPool fallback.
        let bytes = reg
            .resolve_with_pool(origin, "Brand Sans", 400, false, 'A' as u32, 10, Some(&pool))
            .expect("pool fallback");
        assert_eq!(bytes, fallback_ttf);

        // Once WebFont commits, resolve_with_pool returns the WebFont payload.
        let web_bytes = b"wOF2-mock-sfnt-payload".to_vec();
        reg.commit_sfnt_payload(id, web_bytes.clone(), 20).unwrap();
        let resolved = reg
            .resolve_with_pool(origin, "Brand Sans", 400, false, 'A' as u32, 30, Some(&pool))
            .expect("webfont");
        assert_eq!(resolved, web_bytes.as_slice());

        // If load fails, falls back to SharedFontPool again.
        reg.fail_load(id).unwrap();
        let after_fail = reg
            .resolve_with_pool(origin, "Brand Sans", 400, false, 'A' as u32, 40, Some(&pool))
            .expect("pool fallback after fail");
        assert_eq!(after_fail, fallback_ttf);
    }

    #[test]
    fn woff2_rejects_invalid_known_tag_and_bad_glyf_transform_version() {
        // Reserved known tag index 61 -> InvalidKnownTagIndex(61)
        let bad_idx = build_woff2(
            SFNT_FLAVOR_TRUETYPE,
            256,
            &[0u8; 16],
            &[(61, 0, None, 64, None)],
        );
        assert_eq!(
            WoffContainer::parse(&bad_idx),
            Err(WoffError::InvalidKnownTagIndex(61))
        );

        // glyf (index 10) with transform version 2 is invalid per WOFF2 spec
        let bad_xform = build_woff2(
            SFNT_FLAVOR_TRUETYPE,
            256,
            &[0u8; 16],
            &[(10, 2, None, 64, None)],
        );
        assert_eq!(
            WoffContainer::parse(&bad_xform),
            Err(WoffError::InvalidTransformVersion {
                tag: *b"glyf",
                version: 2
            })
        );
    }

    #[test]
    fn registry_evict_origin_clears_only_target_origin_memory() {
        let mut reg = WebFontRegistry::default();
        let a = reg.register_rule(
            "https://tab1.example",
            FontFaceRule::parse_css(
                "@font-face { font-family: 'F1'; src: url('/1.woff2') format('woff2'); }",
            )
            .unwrap(),
        );
        let b = reg.register_rule(
            "https://tab2.example",
            FontFaceRule::parse_css(
                "@font-face { font-family: 'F2'; src: url('/2.woff2') format('woff2'); }",
            )
            .unwrap(),
        );
        reg.commit_sfnt_payload(a, vec![1u8; 128], 1).unwrap();
        reg.commit_sfnt_payload(b, vec![2u8; 256], 2).unwrap();

        let freed = reg.evict_origin("https://tab1.example");
        assert_eq!(freed, 128);
        assert_eq!(reg.origin_bytes("https://tab1.example"), 0);
        assert_eq!(reg.origin_bytes("https://tab2.example"), 256);
        assert_eq!(reg.total_bytes(), 256);
        assert_eq!(reg.state(a), Some(FontLoadState::Unloaded));
        assert_eq!(reg.state(b), Some(FontLoadState::Loaded));
    }
}
