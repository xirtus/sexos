// SPDX-License-Identifier: GPL-3.0-only
//! Reusable Brand Styles for Splicy × Scarlet.
//!
//! Designed for `no_std` + `alloc` + `#![forbid(unsafe_code)]`:
//! - [`BrandStyle`] bundles graphics [`BrandPalette`], [`FontSpec`], [`TransitionSpec`],
//!   [`CaptionStyle`] (`Position`, `font_size_px`, `highlight_active_word`), [`SfxStingerRef`]s,
//!   and a [`ColorGrade`] preset.
//! - Deterministic text codec ([`BrandStyle::serialize`] / [`BrandStyle::deserialize`]) with
//!   zero external serialization dependencies and exact float bit-preservation option.
//! - One-click project application via [`BrandStyle::apply_to_project`].

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::color_grade::ColorGrade;

const BRAND_STYLE_HEADER: &str = "SPLICY_BRAND_STYLE v1";

/// 8-bit RGBA color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }
}

/// Brand graphics color palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrandPalette {
    pub primary: RgbaColor,
    pub secondary: RgbaColor,
    pub accent: RgbaColor,
    pub background: RgbaColor,
    pub text: RgbaColor,
}

impl Default for BrandPalette {
    fn default() -> Self {
        Self {
            primary: RgbaColor::rgb(235, 45, 78),
            secondary: RgbaColor::rgb(24, 28, 38),
            accent: RgbaColor::rgb(255, 204, 51),
            background: RgbaColor::rgba(14, 16, 22, 220),
            text: RgbaColor::rgb(248, 249, 252),
        }
    }
}

/// Font family and weight specification for titles and captions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontSpec {
    pub family: String,
    pub weight: u16,
    pub italic: bool,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: "Inter".to_string(),
            weight: 700,
            italic: false,
        }
    }
}

/// Standard editorial transition styles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionKind {
    Cut,
    CrossDissolve,
    DipToBlack,
    SlideLeft,
    WipeRight,
    WhipPan,
}

impl TransitionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cut => "cut",
            Self::CrossDissolve => "cross_dissolve",
            Self::DipToBlack => "dip_to_black",
            Self::SlideLeft => "slide_left",
            Self::WipeRight => "wipe_right",
            Self::WhipPan => "whip_pan",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cut" => Some(Self::Cut),
            "cross_dissolve" => Some(Self::CrossDissolve),
            "dip_to_black" => Some(Self::DipToBlack),
            "slide_left" => Some(Self::SlideLeft),
            "wipe_right" => Some(Self::WipeRight),
            "whip_pan" => Some(Self::WhipPan),
            _ => None,
        }
    }
}

/// Default transition preset bundled in a brand style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionSpec {
    pub kind: TransitionKind,
    pub duration_ms: u32,
}

impl Default for TransitionSpec {
    fn default() -> Self {
        Self {
            kind: TransitionKind::CrossDissolve,
            duration_ms: 250,
        }
    }
}

/// Vertical anchor position for burned-in captions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionPosition {
    Top,
    Center,
    Bottom,
    LowerThird,
}

impl CaptionPosition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Center => "center",
            Self::Bottom => "bottom",
            Self::LowerThird => "lower_third",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "top" => Some(Self::Top),
            "center" => Some(Self::Center),
            "bottom" => Some(Self::Bottom),
            "lower_third" => Some(Self::LowerThird),
            _ => None,
        }
    }
}

/// Caption styling preset (`Position`, `FontSize`, `HighlightActiveWord`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptionStyle {
    pub position: CaptionPosition,
    pub font_size_px: u16,
    pub highlight_active_word: bool,
    pub highlight_color: RgbaColor,
    pub box_opacity_pct: u8,
    pub max_chars_per_line: u8,
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            position: CaptionPosition::Bottom,
            font_size_px: 48,
            highlight_active_word: true,
            highlight_color: RgbaColor::rgb(255, 204, 51),
            box_opacity_pct: 75,
            max_chars_per_line: 36,
        }
    }
}

/// Reference to a reusable SFX stinger asset (whoosh, riser, pop, sting).
#[derive(Clone, Debug, PartialEq)]
pub struct SfxStingerRef {
    pub id: String,
    pub trigger: String,
    pub gain_db: f32,
}

/// Reusable Brand Style preset combining graphics, typography, transitions, captions,
/// SFX stingers, and a 3-way [`ColorGrade`].
#[derive(Clone, Debug, PartialEq)]
pub struct BrandStyle {
    pub name: String,
    pub version: u32,
    pub palette: BrandPalette,
    pub font: FontSpec,
    pub transition: TransitionSpec,
    pub captions: CaptionStyle,
    pub stingers: Vec<SfxStingerRef>,
    pub color_grade: ColorGrade,
}

impl Default for BrandStyle {
    fn default() -> Self {
        Self {
            name: "Scarlet Default".to_string(),
            version: 1,
            palette: BrandPalette::default(),
            font: FontSpec::default(),
            transition: TransitionSpec::default(),
            captions: CaptionStyle::default(),
            stingers: Vec::new(),
            color_grade: ColorGrade::default(),
        }
    }
}

/// Errors produced when deserializing a [`BrandStyle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrandStyleError {
    InvalidHeader,
    MalformedLine(usize),
    InvalidValue(&'static str),
    MissingField(&'static str),
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '|' => out.push_str("\\p"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('p') => out.push('|'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn fmt_f32_hex(v: f32) -> String {
    format!("{:08X}", v.to_bits())
}

fn parse_f32_hex(s: &str) -> Option<f32> {
    let t = s.trim();
    if t.len() == 8 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        let bits = u32::from_str_radix(t, 16).ok()?;
        Some(f32::from_bits(bits))
    } else {
        t.parse::<f32>().ok()
    }
}

fn fmt_rgb3_hex(v: [f32; 3]) -> String {
    format!(
        "{},{},{}",
        fmt_f32_hex(v[0]),
        fmt_f32_hex(v[1]),
        fmt_f32_hex(v[2])
    )
}

fn parse_rgb3_hex(s: &str) -> Option<[f32; 3]> {
    let mut parts = s.split(',');
    let a = parse_f32_hex(parts.next()?)?;
    let b = parse_f32_hex(parts.next()?)?;
    let c = parse_f32_hex(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([a, b, c])
}

/// Active project styling state updated atomically by [`BrandStyle::apply_to_project`].
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectStyleState {
    pub active_brand: Option<String>,
    pub palette: BrandPalette,
    pub font: FontSpec,
    pub transition: TransitionSpec,
    pub captions: CaptionStyle,
    pub stingers: Vec<SfxStingerRef>,
    pub color_grade: ColorGrade,
    pub apply_count: u32,
}

impl Default for ProjectStyleState {
    fn default() -> Self {
        Self {
            active_brand: None,
            palette: BrandPalette::default(),
            font: FontSpec::default(),
            transition: TransitionSpec::default(),
            captions: CaptionStyle::default(),
            stingers: Vec::new(),
            color_grade: ColorGrade::default(),
            apply_count: 0,
        }
    }
}

/// Summary returned by a 1-click [`BrandStyle::apply_to_project`] operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrandApplicationReport {
    pub brand_name: String,
    pub stingers_attached: usize,
    pub grade_applied: bool,
    pub active_word_captions: bool,
}

impl BrandStyle {
    /// Deterministic canonical serialization (IEEE-754 hex floats for exact round-trips).
    pub fn serialize(&self) -> String {
        let mut lines = Vec::new();
        lines.push(BRAND_STYLE_HEADER.to_string());
        lines.push(format!("name={}", escape_field(&self.name)));
        lines.push(format!("version={}", self.version));
        lines.push(format!("palette.primary={}", self.palette.primary.to_hex()));
        lines.push(format!(
            "palette.secondary={}",
            self.palette.secondary.to_hex()
        ));
        lines.push(format!("palette.accent={}", self.palette.accent.to_hex()));
        lines.push(format!(
            "palette.background={}",
            self.palette.background.to_hex()
        ));
        lines.push(format!("palette.text={}", self.palette.text.to_hex()));
        lines.push(format!("font.family={}", escape_field(&self.font.family)));
        lines.push(format!("font.weight={}", self.font.weight));
        lines.push(format!("font.italic={}", self.font.italic));
        lines.push(format!("transition.kind={}", self.transition.kind.as_str()));
        lines.push(format!(
            "transition.duration_ms={}",
            self.transition.duration_ms
        ));
        lines.push(format!(
            "captions.position={}",
            self.captions.position.as_str()
        ));
        lines.push(format!(
            "captions.font_size_px={}",
            self.captions.font_size_px
        ));
        lines.push(format!(
            "captions.highlight_active_word={}",
            self.captions.highlight_active_word
        ));
        lines.push(format!(
            "captions.highlight_color={}",
            self.captions.highlight_color.to_hex()
        ));
        lines.push(format!(
            "captions.box_opacity_pct={}",
            self.captions.box_opacity_pct
        ));
        lines.push(format!(
            "captions.max_chars_per_line={}",
            self.captions.max_chars_per_line
        ));
        lines.push(format!(
            "grade.exposure_ev={}",
            fmt_f32_hex(self.color_grade.exposure_ev)
        ));
        lines.push(format!(
            "grade.contrast={}",
            fmt_f32_hex(self.color_grade.contrast)
        ));
        lines.push(format!(
            "grade.saturation={}",
            fmt_f32_hex(self.color_grade.saturation)
        ));
        lines.push(format!(
            "grade.temperature={}",
            fmt_f32_hex(self.color_grade.temperature)
        ));
        lines.push(format!(
            "grade.lift={}",
            fmt_rgb3_hex(self.color_grade.lift)
        ));
        lines.push(format!(
            "grade.gamma={}",
            fmt_rgb3_hex(self.color_grade.gamma)
        ));
        lines.push(format!(
            "grade.gain={}",
            fmt_rgb3_hex(self.color_grade.gain)
        ));
        for s in &self.stingers {
            lines.push(format!(
                "stinger={}|{}|{}",
                escape_field(&s.id),
                escape_field(&s.trigger),
                fmt_f32_hex(s.gain_db)
            ));
        }
        lines.join("\n")
    }

    /// Deterministic deserialization from [`BrandStyle::serialize`] output.
    pub fn deserialize(input: &str) -> Result<Self, BrandStyleError> {
        let mut lines = input.lines();
        let header = lines.next().map(|l| l.trim()).unwrap_or("");
        if header != BRAND_STYLE_HEADER {
            return Err(BrandStyleError::InvalidHeader);
        }

        let mut style = BrandStyle::default();
        let mut has_name = false;

        for (idx, raw) in lines.enumerate() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let Some((key, val)) = line.split_once('=') else {
                return Err(BrandStyleError::MalformedLine(idx + 2));
            };
            match key {
                "name" => {
                    style.name = unescape_field(val);
                    has_name = true;
                }
                "version" => {
                    style.version = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("version"))?;
                }
                "palette.primary" => {
                    style.palette.primary = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("palette.primary"))?;
                }
                "palette.secondary" => {
                    style.palette.secondary = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("palette.secondary"))?;
                }
                "palette.accent" => {
                    style.palette.accent = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("palette.accent"))?;
                }
                "palette.background" => {
                    style.palette.background = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("palette.background"))?;
                }
                "palette.text" => {
                    style.palette.text = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("palette.text"))?;
                }
                "font.family" => style.font.family = unescape_field(val),
                "font.weight" => {
                    style.font.weight = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("font.weight"))?;
                }
                "font.italic" => {
                    style.font.italic = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("font.italic"))?;
                }
                "transition.kind" => {
                    style.transition.kind = TransitionKind::parse(val)
                        .ok_or(BrandStyleError::InvalidValue("transition.kind"))?;
                }
                "transition.duration_ms" => {
                    style.transition.duration_ms = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("transition.duration_ms"))?;
                }
                "captions.position" => {
                    style.captions.position = CaptionPosition::parse(val)
                        .ok_or(BrandStyleError::InvalidValue("captions.position"))?;
                }
                "captions.font_size_px" => {
                    style.captions.font_size_px = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("captions.font_size_px"))?;
                }
                "captions.highlight_active_word" => {
                    style.captions.highlight_active_word = val.parse().map_err(|_| {
                        BrandStyleError::InvalidValue("captions.highlight_active_word")
                    })?;
                }
                "captions.highlight_color" => {
                    style.captions.highlight_color = RgbaColor::from_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("captions.highlight_color"))?;
                }
                "captions.box_opacity_pct" => {
                    style.captions.box_opacity_pct = val
                        .parse()
                        .map_err(|_| BrandStyleError::InvalidValue("captions.box_opacity_pct"))?;
                }
                "captions.max_chars_per_line" => {
                    style.captions.max_chars_per_line = val.parse().map_err(|_| {
                        BrandStyleError::InvalidValue("captions.max_chars_per_line")
                    })?;
                }
                "grade.exposure_ev" => {
                    style.color_grade.exposure_ev = parse_f32_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.exposure_ev"))?;
                }
                "grade.contrast" => {
                    style.color_grade.contrast = parse_f32_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.contrast"))?;
                }
                "grade.saturation" => {
                    style.color_grade.saturation = parse_f32_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.saturation"))?;
                }
                "grade.temperature" => {
                    style.color_grade.temperature = parse_f32_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.temperature"))?;
                }
                "grade.lift" => {
                    style.color_grade.lift = parse_rgb3_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.lift"))?;
                }
                "grade.gamma" => {
                    style.color_grade.gamma = parse_rgb3_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.gamma"))?;
                }
                "grade.gain" => {
                    style.color_grade.gain = parse_rgb3_hex(val)
                        .ok_or(BrandStyleError::InvalidValue("grade.gain"))?;
                }
                "stinger" => {
                    let mut parts = val.split('|');
                    let id = parts
                        .next()
                        .ok_or(BrandStyleError::InvalidValue("stinger.id"))?;
                    let trigger = parts
                        .next()
                        .ok_or(BrandStyleError::InvalidValue("stinger.trigger"))?;
                    let gain_str = parts
                        .next()
                        .ok_or(BrandStyleError::InvalidValue("stinger.gain_db"))?;
                    let gain_db = parse_f32_hex(gain_str)
                        .ok_or(BrandStyleError::InvalidValue("stinger.gain_db"))?;
                    style.stingers.push(SfxStingerRef {
                        id: unescape_field(id),
                        trigger: unescape_field(trigger),
                        gain_db,
                    });
                }
                _ => {}
            }
        }

        if !has_name {
            return Err(BrandStyleError::MissingField("name"));
        }
        Ok(style)
    }

    /// 1-click project application: atomically applies palette, font, transitions,
    /// caption style, SFX stingers, and color grade to a [`ProjectStyleState`].
    pub fn apply_to_project(&self, project: &mut ProjectStyleState) -> BrandApplicationReport {
        project.active_brand = Some(self.name.clone());
        project.palette = self.palette;
        project.font = self.font.clone();
        project.transition = self.transition;
        project.captions = self.captions;
        project.stingers = self.stingers.clone();
        project.color_grade = self.color_grade;
        project.apply_count = project.apply_count.saturating_add(1);

        BrandApplicationReport {
            brand_name: self.name.clone(),
            stingers_attached: self.stingers.len(),
            grade_applied: !self.color_grade.is_identity(),
            active_word_captions: self.captions.highlight_active_word,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn brand_style_round_trips_deterministically_with_exact_color_grade_and_stingers() {
        let style = BrandStyle {
            name: "Neon Tech | 2026".to_string(),
            version: 3,
            palette: BrandPalette {
                primary: RgbaColor::rgb(0, 224, 255),
                secondary: RgbaColor::rgb(18, 22, 32),
                accent: RgbaColor::rgb(255, 72, 136),
                background: RgbaColor::rgba(10, 12, 18, 230),
                text: RgbaColor::rgb(255, 255, 255),
            },
            font: FontSpec {
                family: "Space Grotesk".to_string(),
                weight: 800,
                italic: false,
            },
            transition: TransitionSpec {
                kind: TransitionKind::WhipPan,
                duration_ms: 180,
            },
            captions: CaptionStyle {
                position: CaptionPosition::LowerThird,
                font_size_px: 54,
                highlight_active_word: true,
                highlight_color: RgbaColor::rgb(0, 224, 255),
                box_opacity_pct: 80,
                max_chars_per_line: 32,
            },
            stingers: vec![
                SfxStingerRef {
                    id: "sfx/whoosh_fast.wav".to_string(),
                    trigger: "transition".to_string(),
                    gain_db: -6.5,
                },
                SfxStingerRef {
                    id: "sfx/pop_soft.wav".to_string(),
                    trigger: "lower_third".to_string(),
                    gain_db: -9.0,
                },
            ],
            color_grade: ColorGrade {
                exposure_ev: 0.25,
                contrast: 1.12,
                saturation: 1.08,
                temperature: -0.15,
                lift: [-0.02, 0.0, 0.03],
                gamma: [1.0, 1.02, 1.05],
                gain: [1.04, 1.0, 0.98],
            },
        };

        let s1 = style.serialize();
        let s2 = style.serialize();
        assert_eq!(s1, s2, "serialization must be byte-for-byte deterministic");

        let decoded = BrandStyle::deserialize(&s1).expect("valid brand style");
        assert_eq!(decoded, style);
        assert_eq!(
            BrandStyle::deserialize("WRONG_HEADER\nname=x"),
            Err(BrandStyleError::InvalidHeader)
        );
    }

    #[test]
    fn brand_style_one_click_project_application_updates_all_channels() {
        let mut style = BrandStyle::default();
        style.name = "Documentary Warm".to_string();
        style.color_grade.temperature = 0.22;
        style.stingers.push(SfxStingerRef {
            id: "sfx/chapter_chime.wav".to_string(),
            trigger: "chapter".to_string(),
            gain_db: -12.0,
        });

        let mut project = ProjectStyleState::default();
        let report = style.apply_to_project(&mut project);

        assert_eq!(project.active_brand.as_deref(), Some("Documentary Warm"));
        assert_eq!(project.apply_count, 1);
        assert_eq!(project.color_grade.temperature, 0.22);
        assert_eq!(project.stingers.len(), 1);
        assert!(report.grade_applied);
        assert!(report.active_word_captions);
        assert_eq!(report.stingers_attached, 1);
    }
}
